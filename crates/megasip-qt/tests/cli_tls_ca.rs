//! End-to-end integration tests for `megasip --cli` custom TLS CA support (`--tls-ca`,
//! `--tls-ca-only`, `settings.json` `tlsCa` / `tlsCaOnly`, and `sips:` proxy URIs).

use megasip_core::engine::msg::{frame_len, SipMsg};
use megasip_qt as _;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "megasip-cli-tls-{name}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct TestCa {
    ca_pem: String,
    leaf_cert: CertificateDer<'static>,
    leaf_key: PrivateKeyDer<'static>,
}

fn gen_ca(ca_cn: &str, sans: &[&str]) -> TestCa {
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.distinguished_name.push(DnType::CommonName, ca_cn);
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();

    let leaf_params =
        CertificateParams::new(sans.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
    let leaf_key = KeyPair::generate().unwrap();
    let leaf_cert = leaf_params.signed_by(&leaf_key, &ca_cert, &ca_key).unwrap();
    TestCa {
        ca_pem: ca_cert.pem(),
        leaf_cert: CertificateDer::from(leaf_cert.der().to_vec()),
        leaf_key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
    }
}

struct MockTlsSipServer {
    addr: SocketAddr,
    received: Arc<Mutex<Vec<SipMsg>>>,
    task: tokio::task::JoinHandle<()>,
}

impl MockTlsSipServer {
    async fn start(leaf_cert: CertificateDer<'static>, leaf_key: PrivateKeyDer<'static>) -> Self {
        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        let server_cfg = tokio_rustls::rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![leaf_cert], leaf_key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let rec = received.clone();

        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                let rec = rec.clone();
                tokio::spawn(async move {
                    let Ok(mut stream) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut buf = Vec::with_capacity(8192);
                    let mut chunk = [0u8; 4096];
                    loop {
                        while buf.first().is_some_and(|b| *b == b'\r' || *b == b'\n') {
                            buf.remove(0);
                        }
                        if let Some(n) = frame_len(&buf) {
                            let raw: Vec<u8> = buf.drain(..n).collect();
                            if let Some(req) = SipMsg::parse(&raw) {
                                rec.lock().unwrap().push(req.clone());
                                if req.method() == "REGISTER" {
                                    let mut resp = req.make_response(200, "OK", Some("mocktag"));
                                    if let Some(contact) = req.header("Contact") {
                                        resp.add("Contact", contact);
                                    }
                                    if let Some(exp) = req.header("Expires") {
                                        resp.add("Expires", exp);
                                    }
                                    if stream.write_all(&resp.to_bytes()).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            continue;
                        }
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                });
            }
        });

        Self {
            addr,
            received,
            task,
        }
    }

    fn received(&self) -> Vec<SipMsg> {
        self.received.lock().unwrap().clone()
    }
}

impl Drop for MockTlsSipServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct CliPhone {
    child: Child,
    rx: mpsc::Receiver<Value>,
}

impl CliPhone {
    fn spawn(cfg_dir: &Path, account: &str, extra_args: &[&str]) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_megasip"));
        cmd.args(["--cli", "-a", account])
            .args(extra_args)
            .env("MEGASIP_CONFIG_DIR", cfg_dir)
            .env("MEGASIP_DATA_DIR", cfg_dir)
            .env("MEGASIP_NO_KEYRING", "1")
            .env("MEGASIP_NULL_AUDIO", "1")
            .env("MEGASIP_LOG", "debug")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().expect("spawn megasip --cli");
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if tx.send(v).is_err() {
                        break;
                    }
                }
            }
        });
        Self { child, rx }
    }

    fn wait_account_state(&self, want: &str, timeout: Duration) -> Value {
        let deadline = Instant::now() + timeout;
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(rem.min(Duration::from_millis(100))) {
                Ok(ev) => {
                    if ev.get("event").and_then(Value::as_str) == Some("accounts") {
                        if let Some(accs) = ev.get("accounts").and_then(Value::as_array) {
                            if accs
                                .iter()
                                .any(|a| a.get("state").and_then(Value::as_str) == Some(want))
                            {
                                return ev;
                            }
                        }
                    }
                    seen.push(ev);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        panic!("timed out waiting for account state '{want}'; events seen: {seen:?}");
    }

    fn quit(mut self) {
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = stdin.write_all(b"quit\n");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for CliPhone {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn write_settings(cfg_dir: &Path, settings: Value) {
    std::fs::write(
        cfg_dir.join("settings.json"),
        serde_json::to_string_pretty(&settings).unwrap(),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_tls_ca_default_append_ca_only_settings_and_errors() {
    let ca1 = gen_ca("MegaSIP CLI CA 1", &["localhost", "127.0.0.1"]);
    let ca2 = gen_ca("MegaSIP CLI CA 2", &["localhost", "127.0.0.1"]);

    let server1 = MockTlsSipServer::start(ca1.leaf_cert, ca1.leaf_key).await;
    let server2 = MockTlsSipServer::start(ca2.leaf_cert, ca2.leaf_key).await;

    let work = TempDir::new("all");
    let ca1_path = work.path().join("ca1.pem");
    let ca2_path = work.path().join("ca2.pem");
    std::fs::write(&ca1_path, &ca1.ca_pem).unwrap();
    std::fs::write(&ca2_path, &ca2.ca_pem).unwrap();

    // Case A: default without --tls-ca rejects private-CA server.
    {
        let dir = TempDir::new("case-a");
        write_settings(
            dir.path(),
            serde_json::json!({
                "dnsSrv": false,
                "accounts": [{
                    "id": "a1",
                    "shortName": "tls-test",
                    "server": format!("127.0.0.1:{}", server1.addr.port()),
                    "username": "1001",
                    "transport": "tls"
                }]
            }),
        );
        let phone = CliPhone::spawn(dir.path(), "tls-test", &[]);
        let ev = phone.wait_account_state("error", Duration::from_secs(10));
        let text = ev["accounts"][0]["text"].as_str().unwrap_or("");
        assert!(!text.is_empty(), "expected TLS error text, got {ev}");
        phone.quit();
    }

    // Case B: --tls-ca with sips: proxy URI registers cleanly and unregisters on quit.
    {
        let dir = TempDir::new("case-b");
        let proxy_uri = format!("sips:127.0.0.1:{}", server1.addr.port());
        write_settings(
            dir.path(),
            serde_json::json!({
                "dnsSrv": false,
                "accounts": [{
                    "id": "a1",
                    "shortName": "tls-test",
                    "server": "example.test",
                    "proxy": proxy_uri,
                    "username": "1001",
                    "transport": "auto"
                }]
            }),
        );
        let ca1_str = ca1_path.to_str().unwrap();
        let phone = CliPhone::spawn(dir.path(), "tls-test", &["--tls-ca", ca1_str]);
        phone.wait_account_state("registered", Duration::from_secs(10));
        phone.quit();

        let msgs = server1.received();
        let reg = msgs
            .iter()
            .find(|m| m.method() == "REGISTER" && m.header("Expires") != Some("0"))
            .expect("expected initial REGISTER over TLS");
        assert_eq!(
            reg.header("Route"),
            Some(format!("<sips:127.0.0.1:{};lr>", server1.addr.port()).as_str())
        );
        assert!(
            msgs.iter()
                .any(|m| m.method() == "REGISTER" && m.header("Expires") == Some("0")),
            "expected Expires: 0 un-REGISTER on quit"
        );
    }

    // Case C: --tls-ca <ca1> --tls-ca-only registers against CA1 and fails against CA2.
    {
        let dir_ok = TempDir::new("case-c-ok");
        write_settings(
            dir_ok.path(),
            serde_json::json!({
                "dnsSrv": false,
                "accounts": [{
                    "id": "a1",
                    "shortName": "tls-test",
                    "server": format!("127.0.0.1:{}", server1.addr.port()),
                    "username": "1001",
                    "transport": "tls"
                }]
            }),
        );
        let ca1_arg = format!("--tls-ca={}", ca1_path.to_str().unwrap());
        let phone = CliPhone::spawn(dir_ok.path(), "tls-test", &[&ca1_arg, "--tls-ca-only"]);
        phone.wait_account_state("registered", Duration::from_secs(10));
        phone.quit();

        let dir_fail = TempDir::new("case-c-fail");
        write_settings(
            dir_fail.path(),
            serde_json::json!({
                "dnsSrv": false,
                "accounts": [{
                    "id": "a1",
                    "shortName": "tls-test",
                    "server": format!("127.0.0.1:{}", server2.addr.port()),
                    "username": "1001",
                    "transport": "tls"
                }]
            }),
        );
        let phone = CliPhone::spawn(dir_fail.path(), "tls-test", &[&ca1_arg, "--tls-ca-only"]);
        phone.wait_account_state("error", Duration::from_secs(10));
        phone.quit();
    }

    // Case D: settings.json tlsCa + tlsCaOnly (global and per-account) without CLI flags.
    {
        let dir_global = TempDir::new("case-d-global");
        write_settings(
            dir_global.path(),
            serde_json::json!({
                "dnsSrv": false,
                "tlsCa": ca1_path.to_str().unwrap(),
                "tlsCaOnly": true,
                "accounts": [{
                    "id": "a1",
                    "shortName": "tls-test",
                    "server": format!("127.0.0.1:{}", server1.addr.port()),
                    "username": "1001",
                    "transport": "tls"
                }]
            }),
        );
        let phone = CliPhone::spawn(dir_global.path(), "tls-test", &[]);
        phone.wait_account_state("registered", Duration::from_secs(10));
        phone.quit();

        let dir_acc = TempDir::new("case-d-acc");
        write_settings(
            dir_acc.path(),
            serde_json::json!({
                "dnsSrv": false,
                "tlsCa": ca2_path.to_str().unwrap(),
                "accounts": [{
                    "id": "a1",
                    "shortName": "tls-test",
                    "server": format!("127.0.0.1:{}", server1.addr.port()),
                    "username": "1001",
                    "transport": "tls",
                    "tlsCa": ca1_path.to_str().unwrap(),
                    "tlsCaOnly": true
                }]
            }),
        );
        let phone = CliPhone::spawn(dir_acc.path(), "tls-test", &[]);
        phone.wait_account_state("registered", Duration::from_secs(10));
        phone.quit();
    }

    // Case E: invalid --tls-ca and --tls-ca-only without CA exit with code 2 and stderr message.
    {
        let dir = TempDir::new("case-e");
        write_settings(
            dir.path(),
            serde_json::json!({
                "dnsSrv": false,
                "accounts": [{
                    "id": "a1",
                    "shortName": "tls-test",
                    "server": format!("127.0.0.1:{}", server1.addr.port()),
                    "username": "1001",
                    "transport": "tls"
                }]
            }),
        );

        let missing = work.path().join("missing.pem");
        let empty = work.path().join("empty.pem");
        let corrupt = work.path().join("corrupt.pem");
        std::fs::write(&empty, b"").unwrap();
        std::fs::write(
            &corrupt,
            "-----BEGIN CERTIFICATE-----\n!!!\n-----END CERTIFICATE-----\n",
        )
        .unwrap();

        let run_fail = |args: &[&str]| {
            let out = Command::new(env!("CARGO_BIN_EXE_megasip"))
                .args(args)
                .env("MEGASIP_CONFIG_DIR", dir.path())
                .env("MEGASIP_DATA_DIR", dir.path())
                .env("MEGASIP_NO_KEYRING", "1")
                .env("MEGASIP_NULL_AUDIO", "1")
                .output()
                .expect("run megasip");
            assert_eq!(
                out.status.code(),
                Some(2),
                "args {args:?} expected exit 2, got {:?}, stderr={}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr)
            );
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !stderr.trim().is_empty(),
                "args {args:?} expected diagnostic on stderr"
            );
        };

        run_fail(&[
            "--cli",
            "-a",
            "tls-test",
            "--tls-ca",
            missing.to_str().unwrap(),
        ]);
        run_fail(&[
            "--cli",
            "-a",
            "tls-test",
            "--tls-ca",
            empty.to_str().unwrap(),
        ]);
        run_fail(&[
            "--cli",
            "-a",
            "tls-test",
            "--tls-ca",
            corrupt.to_str().unwrap(),
        ]);
        run_fail(&["--cli", "-a", "tls-test", "--tls-ca-only"]);
    }
}
