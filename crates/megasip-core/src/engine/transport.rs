//! SIP transports: one shared UDP socket, plus outbound TCP/TLS connections (one per
//! account) that also carry the requests the server sends back to us.

use super::msg::frame_len;
use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Proto {
    Udp,
    Tcp,
    Tls,
}

impl Proto {
    pub fn via_name(self) -> &'static str {
        match self {
            Proto::Udp => "UDP",
            Proto::Tcp => "TCP",
            Proto::Tls => "TLS",
        }
    }
    pub fn uri_param(self) -> &'static str {
        match self {
            Proto::Udp => "",
            Proto::Tcp => ";transport=tcp",
            Proto::Tls => ";transport=tls",
        }
    }
    pub fn default_port(self) -> u16 {
        if self == Proto::Tls {
            5061
        } else {
            5060
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Flow {
    Udp,
    Stream(u64),
}

#[derive(Debug)]
pub enum TransportEvent {
    Message {
        data: Vec<u8>,
        from: SocketAddr,
        flow: Flow,
    },
    /// Keep-alive CRLF pong received on stream `id` (RFC 5626 §4.4.1).
    Pong(u64),
    Closed(u64),
}

struct StreamConn {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
    local: SocketAddr,
    proto: Proto,
}

pub struct Transports {
    udp: Arc<UdpSocket>,
    pub udp_local: SocketAddr,
    streams: HashMap<u64, StreamConn>,
    next_id: u64,
    events: mpsc::UnboundedSender<TransportEvent>,
    tls: Arc<tokio_rustls::rustls::ClientConfig>,
}

#[derive(Debug)]
pub enum TlsCaError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Empty {
        path: PathBuf,
    },
    InvalidPem {
        path: PathBuf,
        detail: String,
    },
    InvalidCert {
        path: PathBuf,
        source: tokio_rustls::rustls::Error,
    },
    CaOnlyWithoutCa,
}

impl fmt::Display for TlsCaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TlsCaError::Io { path, source } => {
                write!(f, "cannot read {}: {source}", path.display())
            }
            TlsCaError::Empty { path } => {
                write!(f, "no PEM certificates found in {}", path.display())
            }
            TlsCaError::InvalidPem { path, detail } => {
                write!(f, "invalid PEM in {}: {detail}", path.display())
            }
            TlsCaError::InvalidCert { path, source } => {
                write!(
                    f,
                    "invalid X.509 certificate in {}: {source}",
                    path.display()
                )
            }
            TlsCaError::CaOnlyWithoutCa => {
                write!(
                    f,
                    "custom-CA-only mode requires a custom TLS CA certificate file"
                )
            }
        }
    }
}

impl std::error::Error for TlsCaError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TlsCaError::Io { source, .. } => Some(source),
            TlsCaError::InvalidCert { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Load one or more PEM-encoded X.509 certificates from `path`.
pub fn load_pem_certs(
    path: &Path,
) -> Result<Vec<tokio_rustls::rustls::pki_types::CertificateDer<'static>>, TlsCaError> {
    use tokio_rustls::rustls::pki_types::{
        pem::{Error as PemError, PemObject},
        CertificateDer,
    };
    let iter = CertificateDer::pem_file_iter(path).map_err(|e| match e {
        PemError::Io(source) => TlsCaError::Io {
            path: path.to_path_buf(),
            source,
        },
        other => TlsCaError::InvalidPem {
            path: path.to_path_buf(),
            detail: other.to_string(),
        },
    })?;
    let mut certs = Vec::new();
    for item in iter {
        match item {
            Ok(cert) => certs.push(cert),
            Err(PemError::Io(source)) => {
                return Err(TlsCaError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
            Err(other) => {
                return Err(TlsCaError::InvalidPem {
                    path: path.to_path_buf(),
                    detail: other.to_string(),
                });
            }
        }
    }
    if certs.is_empty() {
        return Err(TlsCaError::Empty {
            path: path.to_path_buf(),
        });
    }
    Ok(certs)
}

/// Parse `path` and verify that every certificate can be added to a rustls `RootCertStore`.
pub fn validate_tls_ca_file(path: &Path) -> Result<usize, TlsCaError> {
    use tokio_rustls::rustls;
    let certs = load_pem_certs(path)?;
    let mut roots = rustls::RootCertStore::empty();
    let count = certs.len();
    for cert in certs {
        roots.add(cert).map_err(|source| TlsCaError::InvalidCert {
            path: path.to_path_buf(),
            source,
        })?;
    }
    Ok(count)
}

/// Build a strict rustls `ClientConfig`.
///
/// Strict certificate chain and SNI/SAN hostname verification remain unconditionally enabled.
/// When `ca_only` is false, `webpki-roots` are included and any `extra_ca` certificates are
/// appended. When `ca_only` is true, `extra_ca` is required and built-in roots are excluded.
pub fn build_tls_config(
    extra_ca: Option<&Path>,
    ca_only: bool,
) -> Result<Arc<tokio_rustls::rustls::ClientConfig>, TlsCaError> {
    use tokio_rustls::rustls;
    if ca_only && extra_ca.is_none() {
        return Err(TlsCaError::CaOnlyWithoutCa);
    }
    let mut roots = rustls::RootCertStore::empty();
    if !ca_only {
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    }
    if let Some(path) = extra_ca {
        for cert in load_pem_certs(path)? {
            roots.add(cert).map_err(|source| TlsCaError::InvalidCert {
                path: path.to_path_buf(),
                source,
            })?;
        }
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("tls versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

fn tls_config() -> Arc<tokio_rustls::rustls::ClientConfig> {
    build_tls_config(None, false).expect("default tls config")
}

impl Transports {
    pub async fn new(
        source_port: u16,
        events: mpsc::UnboundedSender<TransportEvent>,
    ) -> std::io::Result<Transports> {
        let udp = match UdpSocket::bind(("0.0.0.0", source_port)).await {
            Ok(s) => s,
            Err(e) if source_port != 0 => {
                tracing::warn!("cannot bind SIP port {source_port}: {e}; using a random port");
                UdpSocket::bind(("0.0.0.0", 0)).await?
            }
            Err(e) => return Err(e),
        };
        let udp = Arc::new(udp);
        let udp_local = udp.local_addr()?;
        let rx_sock = udp.clone();
        let ev = events.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 65535];
            loop {
                match rx_sock.recv_from(&mut buf).await {
                    Ok((n, from)) => {
                        if n <= 4 && buf[..n].iter().all(|b| *b == b'\r' || *b == b'\n') {
                            continue; // keep-alive
                        }
                        if ev
                            .send(TransportEvent::Message {
                                data: buf[..n].to_vec(),
                                from,
                                flow: Flow::Udp,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(e) => {
                        // ICMP port unreachable shows up here on Linux; keep going.
                        tracing::debug!("udp recv: {e}");
                    }
                }
            }
        });
        Ok(Transports {
            udp,
            udp_local,
            streams: HashMap::new(),
            next_id: 1,
            events,
            tls: tls_config(),
        })
    }

    /// Take over a connected stream (from [`dial`]) and start reading SIP from it.
    pub fn attach(
        &mut self,
        stream: BoxStream,
        peer: SocketAddr,
        local: SocketAddr,
        proto: Proto,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let (tx, rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(run_stream(
            stream,
            id,
            peer,
            rx,
            cancel_rx,
            self.events.clone(),
        ));
        self.streams.insert(
            id,
            StreamConn {
                tx,
                cancel: Some(cancel_tx),
                local,
                proto,
            },
        );
        id
    }

    pub fn tls_config(&self) -> Arc<tokio_rustls::rustls::ClientConfig> {
        self.tls.clone()
    }

    pub fn tls_config_for(
        &mut self,
        extra_ca: Option<&Path>,
        ca_only: bool,
    ) -> Result<Arc<tokio_rustls::rustls::ClientConfig>, TlsCaError> {
        if extra_ca.is_none() && !ca_only {
            return Ok(self.tls.clone());
        }
        build_tls_config(extra_ca, ca_only)
    }

    pub fn is_open(&self, id: u64) -> bool {
        self.streams.get(&id).is_some_and(|s| !s.tx.is_closed())
    }

    pub fn stream_local(&self, id: u64) -> Option<(SocketAddr, Proto)> {
        self.streams.get(&id).map(|s| (s.local, s.proto))
    }

    pub fn closed(&mut self, id: u64) {
        self.streams.remove(&id);
    }

    /// Actively close an open stream connection (cancels its reader/writer immediately without
    /// emitting `TransportEvent::Closed`).
    pub fn close(&mut self, id: u64) {
        if let Some(mut s) = self.streams.remove(&id) {
            if let Some(cancel) = s.cancel.take() {
                let _ = cancel.send(());
            }
        }
    }

    /// "UDP" / "TCP" / "TLS" for a flow.
    pub fn flow_name(&self, flow: Flow) -> &'static str {
        match flow {
            Flow::Udp => "UDP",
            Flow::Stream(id) => self
                .streams
                .get(&id)
                .map(|s| s.proto.via_name())
                .unwrap_or("TCP"),
        }
    }

    pub fn send(&self, flow: Flow, dest: SocketAddr, data: &[u8]) {
        // Keep-alives (CRLF) and STUN are not SIP messages.
        if data.len() > 4 && !super::stun::is_stun(data) {
            crate::debug::sip("out", self.flow_name(flow), dest, data);
        }
        if tracing::enabled!(tracing::Level::DEBUG) {
            tracing::debug!(
                "SEND {:?} -> {dest}\n{}",
                flow,
                String::from_utf8_lossy(data)
            );
        }
        match flow {
            Flow::Udp => {
                let sock = self.udp.clone();
                let data = data.to_vec();
                // try_send_to avoids awaiting in the engine loop; fall back to a task.
                if sock.try_send_to(&data, dest).is_err() {
                    tokio::spawn(async move {
                        let _ = sock.send_to(&data, dest).await;
                    });
                }
            }
            Flow::Stream(id) => {
                if let Some(s) = self.streams.get(&id) {
                    let _ = s.tx.send(data.to_vec());
                }
            }
        }
    }
}

pub trait AsyncStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> AsyncStream for T {}
pub type BoxStream = Box<dyn AsyncStream>;

/// Connect TCP (and TLS on top). Runs off the engine loop.
pub async fn dial(
    proto: Proto,
    addr: SocketAddr,
    server_name: String,
    tls: Arc<tokio_rustls::rustls::ClientConfig>,
) -> std::io::Result<(BoxStream, SocketAddr)> {
    let tcp = tokio::time::timeout(std::time::Duration::from_secs(10), TcpStream::connect(addr))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timed out"))??;
    tcp.set_nodelay(true).ok();
    let local = tcp.local_addr()?;
    if proto != Proto::Tls {
        return Ok((Box::new(tcp), local));
    }
    let name = tokio_rustls::rustls::pki_types::ServerName::try_from(server_name)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let conn = tokio_rustls::TlsConnector::from(tls);
    let stream = tokio::time::timeout(std::time::Duration::from_secs(10), conn.connect(name, tcp))
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "TLS handshake timed out")
        })??;
    Ok((Box::new(stream), local))
}

async fn run_stream<S>(
    stream: S,
    id: u64,
    peer: SocketAddr,
    mut outgoing: mpsc::UnboundedReceiver<Vec<u8>>,
    mut cancel: tokio::sync::oneshot::Receiver<()>,
    ev: mpsc::UnboundedSender<TransportEvent>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut rd, mut wr) = tokio::io::split(stream);
    let writer = tokio::spawn(async move {
        while let Some(buf) = outgoing.recv().await {
            if wr.write_all(&buf).await.is_err() {
                break;
            }
        }
        let _ = wr.shutdown().await;
    });
    let mut buf: Vec<u8> = Vec::with_capacity(16384);
    let mut chunk = vec![0u8; 16384];
    let mut cancelled = false;
    loop {
        // Drop leading keep-alive CRLFs and report a pong when present (RFC 5626 §4.4.1).
        let mut saw_crlf = false;
        while buf.first().is_some_and(|b| *b == b'\r' || *b == b'\n') {
            buf.remove(0);
            saw_crlf = true;
        }
        if saw_crlf && ev.send(TransportEvent::Pong(id)).is_err() {
            break;
        }
        if let Some(n) = frame_len(&buf) {
            let msg: Vec<u8> = buf.drain(..n).collect();
            if ev
                .send(TransportEvent::Message {
                    data: msg,
                    from: peer,
                    flow: Flow::Stream(id),
                })
                .is_err()
            {
                break;
            }
            continue;
        }
        if buf.len() > 256 * 1024 {
            break; // garbage
        }
        tokio::select! {
            _ = &mut cancel => {
                cancelled = true;
                break;
            }
            res = rd.read(&mut chunk) => match res {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
    }
    writer.abort();
    if !cancelled {
        let _ = ev.send(TransportEvent::Closed(id));
    }
}

/// The local IP the OS would use to reach `dest` (no packets are sent).
pub fn local_ip_for(dest: SocketAddr) -> Option<std::net::IpAddr> {
    let s = std::net::UdpSocket::bind(if dest.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })
    .ok()?;
    s.connect(dest).ok()?;
    s.local_addr().ok().map(|a| a.ip())
}

/// Resolve a SIP server ("host", "host:port", or IP) to a socket address and transport.
/// Uses RFC 3263 SRV lookups (via rsiprtp's resolver) when no port is given.
pub async fn resolve(
    host_port: &str,
    proto: Option<Proto>,
    use_srv: bool,
) -> Option<(SocketAddr, Proto)> {
    let hp = host_port.trim();
    let (host, port) = split_host_port(hp);
    let proto_or = proto.unwrap_or(Proto::Udp);
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Some((
            SocketAddr::new(ip, port.unwrap_or(proto_or.default_port())),
            proto_or,
        ));
    }
    if port.is_none() && use_srv {
        // hickory's futures are not Send; resolve on a small private runtime.
        let host_s = host.to_string();
        let found = tokio::task::spawn_blocking(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            rt.block_on(async move {
                let res = rsiprtp::transport::SipResolver::new().await.ok()?;
                let want = proto.map(|p| match p {
                    Proto::Udp => rsiprtp::transport::TransportProtocol::Udp,
                    Proto::Tcp => rsiprtp::transport::TransportProtocol::Tcp,
                    Proto::Tls => rsiprtp::transport::TransportProtocol::Tls,
                });
                let targets = tokio::time::timeout(
                    std::time::Duration::from_secs(6),
                    res.resolve(&host_s, want),
                )
                .await
                .ok()?
                .ok()?;
                for t in targets {
                    let p = match t.transport {
                        rsiprtp::transport::TransportProtocol::Tcp => Proto::Tcp,
                        rsiprtp::transport::TransportProtocol::Tls => Proto::Tls,
                        rsiprtp::transport::TransportProtocol::Udp => Proto::Udp,
                        #[allow(unreachable_patterns)]
                        _ => continue,
                    };
                    if proto.is_some_and(|w| w != p) {
                        continue;
                    }
                    if let Some(a) = t.socket_addrs().into_iter().find(|a| a.is_ipv4()) {
                        return Some((a, p));
                    }
                }
                None
            })
        })
        .await
        .ok()
        .flatten();
        if found.is_some() {
            return found;
        }
    }
    let port = port.unwrap_or(proto_or.default_port());
    let addrs = tokio::net::lookup_host((host, port)).await.ok()?;
    let v: Vec<SocketAddr> = addrs.collect();
    v.iter()
        .find(|a| a.is_ipv4())
        .or(v.first())
        .map(|a| (*a, proto_or))
}

pub fn split_host_port(hp: &str) -> (&str, Option<u16>) {
    if let Some(rest) = hp.strip_prefix('[') {
        if let Some((h, tail)) = rest.split_once(']') {
            return (h, tail.strip_prefix(':').and_then(|p| p.parse().ok()));
        }
    }
    match hp.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => match p.parse() {
            Ok(port) => (h, Some(port)),
            Err(_) => (hp, None),
        },
        _ => (hp, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::net::TcpListener;
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

    fn test_dir(name: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "megasip-tls-test-{name}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn gen_ca_and_leaf(
        ca_cn: &str,
        sans: &[&str],
    ) -> (String, CertificateDer<'static>, PrivateKeyDer<'static>) {
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.distinguished_name.push(DnType::CommonName, ca_cn);
        let ca_key = KeyPair::generate().unwrap();
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();

        let leaf_params =
            CertificateParams::new(sans.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        let leaf_key = KeyPair::generate().unwrap();
        let leaf_cert = leaf_params.signed_by(&leaf_key, &ca_cert, &ca_key).unwrap();
        (
            ca_cert.pem(),
            CertificateDer::from(leaf_cert.der().to_vec()),
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
        )
    }

    #[test]
    fn load_pem_single_and_bundle_ca() {
        let dir = test_dir("bundle");
        let (ca1_pem, _, _) = gen_ca_and_leaf("Test CA 1", &["localhost"]);
        let (ca2_pem, _, _) = gen_ca_and_leaf("Test CA 2", &["localhost"]);

        let single = dir.join("single.pem");
        std::fs::write(&single, &ca1_pem).unwrap();
        assert_eq!(validate_tls_ca_file(&single).unwrap(), 1);
        assert!(build_tls_config(Some(&single), false).is_ok());
        assert!(build_tls_config(Some(&single), true).is_ok());

        let bundle = dir.join("bundle.pem");
        std::fs::write(&bundle, format!("{ca1_pem}\n{ca2_pem}")).unwrap();
        assert_eq!(validate_tls_ca_file(&bundle).unwrap(), 2);
        assert!(build_tls_config(Some(&bundle), false).is_ok());
        assert!(build_tls_config(Some(&bundle), true).is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tls_ca_error_variants() {
        let dir = test_dir("errors");

        // Missing file -> Io
        let missing = dir.join("does-not-exist.pem");
        assert!(matches!(
            validate_tls_ca_file(&missing),
            Err(TlsCaError::Io { .. })
        ));

        // Directory path -> Io
        assert!(matches!(
            validate_tls_ca_file(&dir),
            Err(TlsCaError::Io { .. })
        ));

        // Empty file -> Empty
        let empty = dir.join("empty.pem");
        std::fs::write(&empty, b"").unwrap();
        assert!(matches!(
            validate_tls_ca_file(&empty),
            Err(TlsCaError::Empty { .. })
        ));

        // Non-PEM garbage text -> Empty
        let garbage = dir.join("garbage.txt");
        std::fs::write(&garbage, b"not a pem certificate at all\n").unwrap();
        assert!(matches!(
            validate_tls_ca_file(&garbage),
            Err(TlsCaError::Empty { .. })
        ));

        // Private-key-only PEM -> Empty
        let key_only = dir.join("key.pem");
        let kp = KeyPair::generate().unwrap();
        std::fs::write(&key_only, kp.serialize_pem()).unwrap();
        assert!(matches!(
            validate_tls_ca_file(&key_only),
            Err(TlsCaError::Empty { .. })
        ));

        // Truncated PEM -> InvalidPem
        let truncated = dir.join("truncated.pem");
        std::fs::write(&truncated, "-----BEGIN CERTIFICATE-----\nMIIBIjAN\n").unwrap();
        assert!(matches!(
            validate_tls_ca_file(&truncated),
            Err(TlsCaError::InvalidPem { .. })
        ));

        // Corrupt base64 inside PEM -> InvalidPem
        let bad_b64 = dir.join("bad_b64.pem");
        std::fs::write(
            &bad_b64,
            "-----BEGIN CERTIFICATE-----\n!!!not-base64!!!\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        assert!(matches!(
            validate_tls_ca_file(&bad_b64),
            Err(TlsCaError::InvalidPem { .. })
        ));

        // Valid base64 but invalid X.509 DER -> InvalidCert
        let bad_der = dir.join("bad_der.pem");
        std::fs::write(
            &bad_der,
            "-----BEGIN CERTIFICATE-----\nAQIDBA==\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        assert!(matches!(
            validate_tls_ca_file(&bad_der),
            Err(TlsCaError::InvalidCert { .. })
        ));

        // ca_only without CA -> CaOnlyWithoutCa
        assert!(matches!(
            build_tls_config(None, true),
            Err(TlsCaError::CaOnlyWithoutCa)
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dial_tls_custom_ca_and_ca_only() {
        let dir = test_dir("dial");
        let (ca1_pem, leaf_cert, leaf_key) =
            gen_ca_and_leaf("MegaSIP Test CA 1", &["localhost", "127.0.0.1"]);
        let (ca2_pem, _, _) = gen_ca_and_leaf("MegaSIP Test CA 2", &["localhost", "127.0.0.1"]);

        let ca1_path = dir.join("ca1.pem");
        let ca2_path = dir.join("ca2.pem");
        std::fs::write(&ca1_path, &ca1_pem).unwrap();
        std::fs::write(&ca2_path, &ca2_pem).unwrap();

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

        let server_task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    if let Ok(mut tls) = acceptor.accept(tcp).await {
                        let _ = tls.shutdown().await;
                    }
                });
            }
        });

        // Default roots reject private CA.
        let default_cfg = build_tls_config(None, false).unwrap();
        assert!(dial(Proto::Tls, addr, "localhost".into(), default_cfg)
            .await
            .is_err());

        // Custom CA appended to webpki-roots succeeds for both DNS and IP SANs.
        let append_cfg = build_tls_config(Some(&ca1_path), false).unwrap();
        assert!(
            dial(Proto::Tls, addr, "localhost".into(), append_cfg.clone())
                .await
                .is_ok()
        );
        assert!(
            dial(Proto::Tls, addr, "127.0.0.1".into(), append_cfg.clone())
                .await
                .is_ok()
        );

        // Wrong SNI fails strict hostname verification even with matching CA.
        assert!(
            dial(Proto::Tls, addr, "wrong.example.test".into(), append_cfg)
                .await
                .is_err()
        );

        // Custom-CA-only succeeds with matching CA.
        let ca_only_cfg = build_tls_config(Some(&ca1_path), true).unwrap();
        assert!(
            dial(Proto::Tls, addr, "localhost".into(), ca_only_cfg.clone())
                .await
                .is_ok()
        );
        assert!(dial(Proto::Tls, addr, "127.0.0.1".into(), ca_only_cfg)
            .await
            .is_ok());

        // Wrong CA fails in both append and ca-only modes.
        let wrong_append = build_tls_config(Some(&ca2_path), false).unwrap();
        assert!(dial(Proto::Tls, addr, "localhost".into(), wrong_append)
            .await
            .is_err());
        let wrong_only = build_tls_config(Some(&ca2_path), true).unwrap();
        assert!(dial(Proto::Tls, addr, "localhost".into(), wrong_only)
            .await
            .is_err());

        server_task.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
