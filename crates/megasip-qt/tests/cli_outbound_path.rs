//! End-to-end integration tests for `megasip --cli` RFC 5626 Outbound and RFC 3327 `Path`
//! flags (`--outbound`, `--outbound-proxy`, `--sip-instance`, `--path`, and `status`).

use megasip_core::engine::msg::{self, frame_len, param, SipMsg};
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
            "megasip-cli-ob-{name}-{}-{}",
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

fn gen_ca() -> (String, CertificateDer<'static>, PrivateKeyDer<'static>) {
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "MegaSIP Outbound CLI CA");
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();

    let leaf_params = CertificateParams::new(vec!["localhost".into(), "127.0.0.1".into()]).unwrap();
    let leaf_key = KeyPair::generate().unwrap();
    let leaf_cert = leaf_params.signed_by(&leaf_key, &ca_cert, &ca_key).unwrap();
    (
        ca_cert.pem(),
        CertificateDer::from(leaf_cert.der().to_vec()),
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
    )
}

struct MockTlsProxy {
    addr: SocketAddr,
    received: Arc<Mutex<Vec<SipMsg>>>,
    task: tokio::task::JoinHandle<()>,
}

impl MockTlsProxy {
    async fn start(
        leaf_cert: CertificateDer<'static>,
        leaf_key: PrivateKeyDer<'static>,
        require_outbound: bool,
        path_header: String,
    ) -> Self {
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
                let path_header = path_header.clone();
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
                                    let mut resp = req.make_response(200, "OK", Some("obtag"));
                                    if let Some(c) = req.header("Contact") {
                                        resp.add("Contact", format!("{c};expires=300"));
                                    }
                                    if let Some(e) = req.header("Expires") {
                                        resp.add("Expires", e);
                                    }
                                    if require_outbound {
                                        resp.add("Require", "outbound");
                                        resp.add("Flow-Timer", "60");
                                    }
                                    resp.add("Path", path_header.clone());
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

impl Drop for MockTlsProxy {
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

    fn wait_event<F>(&self, timeout: Duration, mut pred: F) -> Value
    where
        F: FnMut(&Value) -> bool,
    {
        let deadline = Instant::now() + timeout;
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(rem.min(Duration::from_millis(100))) {
                Ok(ev) => {
                    if pred(&ev) {
                        return ev;
                    }
                    seen.push(ev);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        panic!("timed out waiting for CLI event; seen: {seen:?}");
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_dual_flow_outbound_tls_and_standalone_path() {
    let (ca_pem, leaf_cert, leaf_key) = gen_ca();
    let p1 = MockTlsProxy::start(
        leaf_cert.clone(),
        leaf_key.clone_key(),
        true,
        "<sip:edge1.test;lr>".into(),
    )
    .await;
    let p2 = MockTlsProxy::start(
        leaf_cert.clone(),
        leaf_key.clone_key(),
        true,
        "<sip:edge2.test;lr>".into(),
    )
    .await;
    let p_path =
        MockTlsProxy::start(leaf_cert, leaf_key, false, "<sip:pathonly.test;lr>".into()).await;

    let work = TempDir::new("ca");
    let ca_path = work.path().join("ca.pem");
    std::fs::write(&ca_path, &ca_pem).unwrap();
    let ca_str = ca_path.to_str().unwrap();

    // 1. Dual-flow TLS Outbound via CLI flags (--outbound-proxy repeated + --sip-instance).
    {
        let dir = TempDir::new("dual-ob");
        std::fs::write(
            dir.path().join("settings.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "dnsSrv": false,
                "accounts": [{
                    "id": "a1",
                    "shortName": "alice",
                    "server": "example.test",
                    "username": "1001",
                    "transport": "auto"
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let u1 = format!("sips:127.0.0.1:{}", p1.addr.port());
        let u2 = format!("sips:127.0.0.1:{}", p2.addr.port());
        let inst = "urn:uuid:aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let phone = CliPhone::spawn(
            dir.path(),
            "alice",
            &[
                "--tls-ca",
                ca_str,
                "--tls-ca-only",
                "--outbound",
                "--outbound-proxy",
                &u1,
                "--outbound-proxy",
                &u2,
                "--sip-instance",
                inst,
            ],
        );
        let ev = phone.wait_event(Duration::from_secs(10), |v| {
            v.get("event").and_then(Value::as_str) == Some("accounts")
                && v["accounts"][0]["flows"].as_array().is_some_and(|fs| {
                    fs.len() == 2 && fs.iter().all(|f| f["state"] == "registered")
                })
        });
        let flows = ev["accounts"][0]["flows"].as_array().unwrap();
        assert_eq!(flows[0]["regId"], 1);
        assert_eq!(flows[0]["outbound"], true);
        assert_eq!(flows[0]["flowTimer"], 60);
        assert_eq!(flows[0]["path"][0], "<sip:edge1.test;lr>");
        assert_eq!(flows[1]["regId"], 2);
        assert_eq!(flows[1]["outbound"], true);
        assert_eq!(flows[1]["path"][0], "<sip:edge2.test;lr>");
        phone.quit();

        let r1 = p1
            .received()
            .into_iter()
            .find(|m| m.method() == "REGISTER")
            .unwrap();
        let r2 = p2
            .received()
            .into_iter()
            .find(|m| m.method() == "REGISTER")
            .unwrap();
        assert!(r1.has_option_tag("Supported", "outbound"));
        assert!(r1.has_option_tag("Supported", "path"));
        assert!(msg::has_uri_param(r1.header("Route").unwrap(), "ob"));
        assert!(msg::has_uri_param(r2.header("Route").unwrap(), "ob"));
        assert_eq!(
            param(r1.header("Contact").unwrap(), "+sip.instance").as_deref(),
            Some("<urn:uuid:aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee>")
        );
        assert_eq!(
            param(r1.header("Contact").unwrap(), "reg-id").as_deref(),
            Some("1")
        );
        assert_eq!(
            param(r2.header("Contact").unwrap(), "reg-id").as_deref(),
            Some("2")
        );
    }

    // 2. Standalone --path via CLI without --outbound.
    {
        let dir = TempDir::new("path-only");
        std::fs::write(
            dir.path().join("settings.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "dnsSrv": false,
                "accounts": [{
                    "id": "a1",
                    "shortName": "alice",
                    "server": "example.test",
                    "proxy": format!("sips:127.0.0.1:{}", p_path.addr.port()),
                    "username": "1001",
                    "transport": "auto"
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let phone = CliPhone::spawn(dir.path(), "alice", &["--tls-ca", ca_str, "--path"]);
        let ev = phone.wait_event(Duration::from_secs(10), |v| {
            v.get("event").and_then(Value::as_str) == Some("accounts")
                && v["accounts"][0]["state"] == "registered"
        });
        assert_eq!(ev["accounts"][0]["flows"][0]["outbound"], false);
        assert_eq!(
            ev["accounts"][0]["flows"][0]["path"][0],
            "<sip:pathonly.test;lr>"
        );
        phone.quit();

        let reg = p_path
            .received()
            .into_iter()
            .find(|m| m.method() == "REGISTER")
            .unwrap();
        assert!(reg.has_option_tag("Supported", "path"));
        assert!(!reg.has_option_tag("Supported", "outbound"));
        assert!(!msg::has_uri_param(reg.header("Route").unwrap(), "ob"));
    }
}

/// The SIP flags belong to one account, so they need `-a`.
#[test]
fn sip_flags_need_an_account() {
    let dir = TempDir::new("needs-a");
    for args in [
        &["--outbound-proxy", "sip:edge.test"][..],
        &["--outbound"],
        &["--path"],
        &["--sip-instance", "urn:uuid:1"],
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_megasip"))
            .args(args)
            .env("MEGASIP_CONFIG_DIR", dir.path())
            .env("MEGASIP_DATA_DIR", dir.path())
            .env("MEGASIP_NO_KEYRING", "1")
            .env("QT_QPA_PLATFORM", "offscreen")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let code = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status.code();
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("{args:?} without -a did not exit");
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(code, Some(2), "{args:?}");
    }
}

/// RFC 5626 §4.1: the instance ID survives restarts, even with `--outbound` only.
#[test]
fn command_line_outbound_keeps_one_instance_id() {
    let dir = TempDir::new("instance");
    let settings = dir.path().join("settings.json");
    std::fs::write(
        &settings,
        r#"{"dnsSrv":false,"accounts":[
            {"id":"a1","shortName":"alice","server":"127.0.0.1:9","username":"1001",
             "password":"secret","transport":"udp"},
            {"id":"a2","shortName":"bob","server":"127.0.0.1:9","username":"1002"}]}"#,
    )
    .unwrap();
    let run = || {
        CliPhone::spawn(dir.path(), "alice", &["--outbound"]).quit();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(v["accounts"][0]["password"], "secret");
        assert!(v["accounts"][1]["instanceId"]
            .as_str()
            .unwrap_or("")
            .is_empty());
        v["accounts"][0]["instanceId"].as_str().unwrap().to_string()
    };
    let first = run();
    assert!(first.starts_with("urn:uuid:"), "{first}");
    assert_eq!(run(), first);
}
