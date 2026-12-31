//! Loopback integration tests for RFC 5626 (SIP Outbound) and RFC 3327 (`Path`):
//! - Single-flow Outbound with `Supported: path, outbound`, `+sip.instance`, `reg-id`,
//!   strict `;ob` placement, `Require: outbound`, `Flow-Timer`, CRLF keep-alive/pong, and `Path`.
//! - Standalone RFC 3327 `Path` without Outbound.
//! - CRLF pong timeout detection and automatic reconnect/re-REGISTER.
//! - Dual-flow Outbound registration, incoming INVITE on secondary flow, stream drop failover,
//!   and `430 Flow Failed` INVITE failover.

use megasip_core::config::{Account, Settings};
use megasip_core::engine::msg::{self, frame_len, param, SipMsg};
use megasip_core::engine::{self, AccountStatus, Command, Event, Timing};
use megasip_core::media::hub::AudioHub;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

#[derive(Clone, Default)]
struct ProxyBehavior {
    require_outbound: bool,
    flow_timer: Option<u32>,
    path_headers: Vec<String>,
    reply_crlf_pong: bool,
    /// Swallow the next REGISTER without answering it.
    ignore_register: Arc<AtomicBool>,
}

struct MockTcpProxy {
    addr: SocketAddr,
    received: Arc<Mutex<Vec<SipMsg>>>,
    crlf_pings: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
    /// Channels to push a server-initiated SIP request or drop the latest connection.
    inject_tx: Arc<Mutex<Option<mpsc::UnboundedSender<ProxyAction>>>>,
    task: tokio::task::JoinHandle<()>,
}

enum ProxyAction {
    Send(Vec<u8>),
    DropConn,
}

impl MockTcpProxy {
    async fn start(behavior: ProxyBehavior) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let crlf_pings = Arc::new(AtomicUsize::new(0));
        let connections = Arc::new(AtomicUsize::new(0));
        let inject_tx: Arc<Mutex<Option<mpsc::UnboundedSender<ProxyAction>>>> =
            Arc::new(Mutex::new(None));

        let rec = received.clone();
        let pings = crlf_pings.clone();
        let conns = connections.clone();
        let inj = inject_tx.clone();
        let drop_first_pong = Arc::new(AtomicBool::new(!behavior.reply_crlf_pong));

        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let conn_idx = conns.fetch_add(1, Ordering::SeqCst);
                let (act_tx, mut act_rx) = mpsc::unbounded_channel::<ProxyAction>();
                *inj.lock().unwrap() = Some(act_tx);

                let rec = rec.clone();
                let pings = pings.clone();
                let beh = behavior.clone();
                let drop_pong = drop_first_pong.clone();

                tokio::spawn(async move {
                    let mut buf = Vec::with_capacity(8192);
                    let mut chunk = [0u8; 4096];
                    loop {
                        while buf.starts_with(b"\r\n\r\n") {
                            buf.drain(..4);
                            pings.fetch_add(1, Ordering::SeqCst);
                            // If configured to test pong timeout, ignore pings on the first
                            // connection and reply on subsequent reconnected ones.
                            let should_pong = beh.reply_crlf_pong
                                || (conn_idx > 0 && drop_pong.load(Ordering::SeqCst));
                            if should_pong && stream.write_all(b"\r\n").await.is_err() {
                                return;
                            }
                        }
                        if let Some(n) = frame_len(&buf) {
                            let raw: Vec<u8> = buf.drain(..n).collect();
                            if let Some(msg) = SipMsg::parse(&raw) {
                                rec.lock().unwrap().push(msg.clone());
                                if msg.is_request() {
                                    match msg.method() {
                                        "REGISTER"
                                            if beh
                                                .ignore_register
                                                .swap(false, Ordering::SeqCst) => {}
                                        "REGISTER" => {
                                            let mut r =
                                                msg.make_response(200, "OK", Some("regtag"));
                                            if let Some(c) = msg.header("Contact") {
                                                r.add("Contact", format!("{c};expires=300"));
                                            }
                                            if let Some(exp) = msg.header("Expires") {
                                                r.add("Expires", exp);
                                            }
                                            if beh.require_outbound {
                                                r.add("Require", "outbound");
                                            }
                                            if let Some(ft) = beh.flow_timer {
                                                r.add("Flow-Timer", ft.to_string());
                                            }
                                            for p in &beh.path_headers {
                                                r.add("Path", p.clone());
                                            }
                                            if stream.write_all(&r.to_bytes()).await.is_err() {
                                                return;
                                            }
                                        }
                                        "INVITE" => {
                                            if msg.uri().contains("4300") {
                                                let r = msg.make_response(
                                                    430,
                                                    "Flow Failed",
                                                    Some("err430"),
                                                );
                                                if stream.write_all(&r.to_bytes()).await.is_err() {
                                                    return;
                                                }
                                            } else {
                                                let mut r =
                                                    msg.make_response(200, "OK", Some("oktag"));
                                                r.add(
                                                    "Contact",
                                                    format!("<sip:2000@{addr};transport=tcp>"),
                                                );
                                                let sdp = "v=0\r\n\
                                                    o=- 1 1 IN IP4 127.0.0.1\r\n\
                                                    s=mock\r\n\
                                                    c=IN IP4 127.0.0.1\r\n\
                                                    t=0 0\r\n\
                                                    m=audio 40000 RTP/AVP 0\r\n\
                                                    a=rtpmap:0 PCMU/8000\r\n\
                                                    a=sendrecv\r\n";
                                                r.set_body(
                                                    "application/sdp",
                                                    sdp.as_bytes().to_vec(),
                                                );
                                                if stream.write_all(&r.to_bytes()).await.is_err() {
                                                    return;
                                                }
                                            }
                                        }
                                        "BYE" => {
                                            let r = msg.make_response(200, "OK", Some("byetag"));
                                            let _ = stream.write_all(&r.to_bytes()).await;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            continue;
                        }
                        tokio::select! {
                            act = act_rx.recv() => match act {
                                Some(ProxyAction::Send(bytes)) => {
                                    if stream.write_all(&bytes).await.is_err() {
                                        return;
                                    }
                                }
                                Some(ProxyAction::DropConn) | None => {
                                    let _ = stream.shutdown().await;
                                    return;
                                }
                            },
                            rd = stream.read(&mut chunk) => match rd {
                                Ok(0) | Err(_) => return,
                                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                            }
                        }
                    }
                });
            }
        });

        Self {
            addr,
            received,
            crlf_pings,
            connections,
            inject_tx,
            task,
        }
    }

    fn received(&self) -> Vec<SipMsg> {
        self.received.lock().unwrap().clone()
    }

    fn send_raw(&self, data: Vec<u8>) {
        if let Some(tx) = self.inject_tx.lock().unwrap().as_ref() {
            let _ = tx.send(ProxyAction::Send(data));
        }
    }

    fn drop_connection(&self) {
        if let Some(tx) = self.inject_tx.lock().unwrap().as_ref() {
            let _ = tx.send(ProxyAction::DropConn);
        }
    }
}

impl Drop for MockTcpProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn wait_event<F>(
    rx: &mut mpsc::UnboundedReceiver<Event>,
    timeout: Duration,
    mut pred: F,
) -> Event
where
    F: FnMut(&Event) -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(rem, rx.recv()).await {
            Ok(Some(ev)) if pred(&ev) => return ev,
            Ok(Some(_)) => continue,
            _ => break,
        }
    }
    panic!("timed out waiting for engine event");
}

fn null_audio_settings(acc: Account) -> Settings {
    std::env::set_var("MEGASIP_NULL_AUDIO", "1");
    Settings {
        accounts: vec![acc],
        default_account: "a1".into(),
        dns_srv: false,
        codecs: vec!["pcmu".into()],
        ..Settings::default()
    }
}

/// Real timers would make reconnect tests take minutes.
fn fast_timing() -> Timing {
    Timing {
        pong_timeout: Duration::from_millis(800),
        txn_timeout: Duration::from_secs(3),
        backoff_unit: Duration::from_millis(10),
    }
}

fn extract_acc(ev: &Event) -> Option<&AccountStatus> {
    match ev {
        Event::Accounts(list) => list.first(),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn single_flow_outbound_flow_timer_keepalive_and_path() {
    let proxy = MockTcpProxy::start(ProxyBehavior {
        require_outbound: true,
        flow_timer: Some(1),
        path_headers: vec!["<sip:edge1.test;lr>, <sip:edge2.test;lr>".into()],
        reply_crlf_pong: true,
        ..ProxyBehavior::default()
    })
    .await;

    let inst = "urn:uuid:11111111-2222-4333-8444-555555555555";
    let settings = null_audio_settings(Account {
        id: "a1".into(),
        short_name: "alice".into(),
        server: "example.test".into(),
        proxy: format!("sip:127.0.0.1:{}", proxy.addr.port()),
        outbound: true,
        instance_id: inst.into(),
        username: "1001".into(),
        transport: "tcp".into(),
        keep_alive: 60,
        ..Account::default()
    });

    let hub = AudioHub::start();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let cmd = engine::spawn(settings, hub, ev_tx);

    let ev = wait_event(&mut ev_rx, Duration::from_secs(5), |e| {
        extract_acc(e).is_some_and(|a| a.state == "registered")
    })
    .await;
    let st = extract_acc(&ev).unwrap();
    assert_eq!(st.flows.len(), 1);
    assert_eq!(st.flows[0].reg_id, 1);
    assert!(st.flows[0].outbound);
    assert_eq!(st.flows[0].flow_timer, Some(1));
    assert_eq!(
        st.flows[0].path,
        vec!["<sip:edge1.test;lr>", "<sip:edge2.test;lr>"]
    );

    // Inspect the sent REGISTER headers.
    let msgs = proxy.received();
    let reg = msgs.iter().find(|m| m.method() == "REGISTER").unwrap();
    assert!(reg.has_option_tag("Supported", "outbound"));
    assert!(reg.has_option_tag("Supported", "path"));
    let route = reg.header("Route").expect("Route header");
    assert!(
        msg::has_uri_param(route, "ob") && msg::has_uri_param(route, "lr"),
        "expected ;lr;ob on REGISTER Route, got {route}"
    );
    let contact = reg.header("Contact").expect("Contact header");
    assert_eq!(param(contact, "reg-id").as_deref(), Some("1"));
    assert_eq!(
        param(contact, "+sip.instance").as_deref(),
        Some("<urn:uuid:11111111-2222-4333-8444-555555555555>")
    );
    assert!(
        !msg::has_uri_param(&msg::parse_name_addr(contact).uri, "ob"),
        "strict RFC 5626 omits ;ob on REGISTER Contact URI: {contact}"
    );

    // Flow-Timer: 1 -> MegaSIP sends CRLF keepalive within ~0.8–1.0s and handles pong.
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert!(
        proxy.crlf_pings.load(Ordering::SeqCst) >= 1,
        "expected CRLF keepalive ping driven by Flow-Timer: 1"
    );
    // Still registered (no pong timeout drop).
    let _ = cmd.send(Command::Status);
    let ev2 = wait_event(&mut ev_rx, Duration::from_secs(2), |e| {
        extract_acc(e).is_some()
    })
    .await;
    assert_eq!(extract_acc(&ev2).unwrap().state, "registered");
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 1);

    let _ = cmd.send(Command::Shutdown);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standalone_path_without_outbound() {
    let proxy = MockTcpProxy::start(ProxyBehavior {
        require_outbound: false,
        flow_timer: None,
        path_headers: vec!["<sip:p1.test;lr>".into(), "<sip:p2.test;lr>".into()],
        reply_crlf_pong: true,
        ..ProxyBehavior::default()
    })
    .await;

    let settings = null_audio_settings(Account {
        id: "a1".into(),
        short_name: "alice".into(),
        server: "example.test".into(),
        proxy: format!("sip:127.0.0.1:{}", proxy.addr.port()),
        outbound: false,
        path: true,
        username: "1001".into(),
        transport: "tcp".into(),
        ..Account::default()
    });

    let hub = AudioHub::start();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let cmd = engine::spawn(settings, hub, ev_tx);

    let ev = wait_event(&mut ev_rx, Duration::from_secs(5), |e| {
        extract_acc(e).is_some_and(|a| a.state == "registered")
    })
    .await;
    let st = extract_acc(&ev).unwrap();
    assert_eq!(st.flows.len(), 1);
    assert!(!st.flows[0].outbound);
    assert_eq!(
        st.flows[0].path,
        vec!["<sip:p1.test;lr>", "<sip:p2.test;lr>"]
    );

    let msgs = proxy.received();
    let reg = msgs.iter().find(|m| m.method() == "REGISTER").unwrap();
    assert!(reg.has_option_tag("Supported", "path"));
    assert!(!reg.has_option_tag("Supported", "outbound"));
    let route = reg.header("Route").unwrap();
    assert!(!msg::has_uri_param(route, "ob"));
    let contact = reg.header("Contact").unwrap();
    assert_eq!(param(contact, "reg-id"), None);
    assert_eq!(param(contact, "+sip.instance"), None);

    let _ = cmd.send(Command::Shutdown);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crlf_pong_timeout_recovers_flow() {
    let proxy = MockTcpProxy::start(ProxyBehavior {
        require_outbound: true,
        flow_timer: Some(1),
        path_headers: Vec::new(),
        reply_crlf_pong: false,
        ..ProxyBehavior::default()
    })
    .await;

    let settings = null_audio_settings(Account {
        id: "a1".into(),
        short_name: "alice".into(),
        server: "example.test".into(),
        proxy: format!("sip:127.0.0.1:{}", proxy.addr.port()),
        outbound: true,
        instance_id: "urn:uuid:22222222-3333-4444-8555-666666666666".into(),
        username: "1001".into(),
        transport: "tcp".into(),
        ..Account::default()
    });

    let hub = AudioHub::start();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let cmd = engine::spawn_with_timing(settings, hub, ev_tx, fast_timing());

    // Initial registration succeeds.
    wait_event(&mut ev_rx, Duration::from_secs(5), |e| {
        extract_acc(e).is_some_and(|a| a.state == "registered")
    })
    .await;

    // Missing CRLF pong triggers timeout -> error -> reconnect & re-register.
    wait_event(&mut ev_rx, Duration::from_secs(5), |e| {
        extract_acc(e).is_some_and(|a| a.state == "error" && a.text.contains("Keep-alive"))
    })
    .await;
    wait_event(&mut ev_rx, Duration::from_secs(6), |e| {
        extract_acc(e).is_some_and(|a| a.state == "registered")
    })
    .await;
    assert!(
        proxy.connections.load(Ordering::SeqCst) >= 2,
        "expected reconnect after pong timeout"
    );

    let _ = cmd.send(Command::Shutdown);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dual_flow_drop_failover_and_incoming_secondary_flow() {
    let p1 = MockTcpProxy::start(ProxyBehavior {
        require_outbound: true,
        flow_timer: Some(60),
        path_headers: vec!["<sip:edge1.test;lr>".into()],
        reply_crlf_pong: true,
        ..ProxyBehavior::default()
    })
    .await;
    let p2 = MockTcpProxy::start(ProxyBehavior {
        require_outbound: true,
        flow_timer: Some(60),
        path_headers: vec!["<sip:edge2.test;lr>".into()],
        reply_crlf_pong: true,
        ..ProxyBehavior::default()
    })
    .await;

    let inst = "urn:uuid:33333333-4444-4555-8666-777777777777";
    let settings = null_audio_settings(Account {
        id: "a1".into(),
        short_name: "alice".into(),
        server: "example.test".into(),
        outbound: true,
        outbound_proxies: vec![
            format!("sip:127.0.0.1:{}", p1.addr.port()),
            format!("sip:127.0.0.1:{}", p2.addr.port()),
        ],
        instance_id: inst.into(),
        username: "1001".into(),
        transport: "tcp".into(),
        ..Account::default()
    });

    let hub = AudioHub::start();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let cmd = engine::spawn(settings, hub, ev_tx);

    // Wait for BOTH flows to register.
    wait_event(&mut ev_rx, Duration::from_secs(5), |e| {
        extract_acc(e).is_some_and(|a| {
            a.state == "registered"
                && a.flows.len() == 2
                && a.flows.iter().all(|f| f.state == "registered")
        })
    })
    .await;

    // Verify distinct reg-id (1 and 2), distinct Call-IDs, identical +sip.instance.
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
    assert_eq!(
        param(r1.header("Contact").unwrap(), "reg-id").as_deref(),
        Some("1")
    );
    assert_eq!(
        param(r2.header("Contact").unwrap(), "reg-id").as_deref(),
        Some("2")
    );
    assert_eq!(
        param(r1.header("Contact").unwrap(), "+sip.instance"),
        param(r2.header("Contact").unwrap(), "+sip.instance")
    );
    assert_ne!(r1.call_id(), r2.call_id());

    // Incoming INVITE delivered over secondary flow (p2): 180/200/BYE stay on p2 with ;ob Contact.
    let mut inv = SipMsg::request("INVITE", "sip:1001@127.0.0.1:5060;transport=tcp");
    inv.add("Via", format!("SIP/2.0/TCP {};branch=z9hG4bKinc2", p2.addr));
    inv.add("Max-Forwards", "70");
    inv.add("From", "\"Bob\" <sip:2002@example.test>;tag=bobtag");
    inv.add("To", "<sip:1001@example.test>");
    inv.add("Call-ID", "inc-on-p2@example.test");
    inv.add("CSeq", "1 INVITE");
    inv.add("Contact", format!("<sip:2002@{};transport=tcp>", p2.addr));
    let sdp = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=bob\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio 40002 RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n";
    inv.set_body("application/sdp", sdp.as_bytes().to_vec());
    p2.send_raw(inv.to_bytes());

    let inc_ev = wait_event(&mut ev_rx, Duration::from_secs(5), |e| {
        matches!(e, Event::Incoming(_))
    })
    .await;
    let call_id = match inc_ev {
        Event::Incoming(c) => c.id,
        _ => unreachable!(),
    };
    let _ = cmd.send(Command::Answer(call_id));
    wait_event(
        &mut ev_rx,
        Duration::from_secs(5),
        |e| matches!(e, Event::Call(c) if c.id == call_id && c.state == "connected"),
    )
    .await;
    let _ = cmd.send(Command::Hangup(call_id));
    wait_event(
        &mut ev_rx,
        Duration::from_secs(5),
        |e| matches!(e, Event::Ended { info, .. } if info.id == call_id),
    )
    .await;

    // `Ended` is emitted before the mock has necessarily read the BYE.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !p2.received().iter().any(|m| m.method() == "BYE")
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let p2_msgs = p2.received();
    let resp_200 = p2_msgs
        .iter()
        .find(|m| !m.is_request() && m.code() == 200)
        .expect("200 OK to incoming INVITE on proxy 2");
    let c200 = resp_200.header("Contact").unwrap();
    assert!(
        msg::has_uri_param(&msg::parse_name_addr(c200).uri, "ob"),
        "expected ;ob on dialog 200 OK Contact: {c200}"
    );
    assert_eq!(param(c200, "reg-id"), None);
    assert!(p2_msgs.iter().any(|m| m.method() == "BYE"));

    // Drop proxy 1: account stays registered via proxy 2, and outgoing INVITE routes to proxy 2!
    p1.drop_connection();
    wait_event(&mut ev_rx, Duration::from_secs(5), |e| {
        extract_acc(e).is_some_and(|a| {
            a.state == "registered"
                && a.flows.iter().any(|f| f.reg_id == 1 && f.state == "error")
                && a.flows
                    .iter()
                    .any(|f| f.reg_id == 2 && f.state == "registered")
        })
    })
    .await;

    let _ = cmd.send(Command::Dial {
        account: "a1".into(),
        number: "2000".into(),
    });
    wait_event(
        &mut ev_rx,
        Duration::from_secs(5),
        |e| matches!(e, Event::Call(c) if c.state == "connected" && c.number == "2000"),
    )
    .await;

    let inv_on_p2 = p2
        .received()
        .into_iter()
        .find(|m| m.method() == "INVITE")
        .expect("outgoing INVITE routed via backup proxy 2");
    let inv_c = inv_on_p2.header("Contact").unwrap();
    assert!(msg::has_uri_param(&msg::parse_name_addr(inv_c).uri, "ob"));
    assert_eq!(param(inv_c, "reg-id"), None);
    let inv_route = inv_on_p2.header("Route").unwrap();
    assert!(inv_route.contains(&p2.addr.port().to_string()));
    assert!(msg::has_uri_param(inv_route, "ob"));

    let _ = cmd.send(Command::Shutdown);
}

fn tcp_account(proxies: &[&MockTcpProxy], outbound: bool) -> Account {
    let uris: Vec<String> = proxies
        .iter()
        .map(|p| format!("sip:127.0.0.1:{}", p.addr.port()))
        .collect();
    Account {
        id: "a1".into(),
        short_name: "alice".into(),
        server: "example.test".into(),
        proxy: uris[0].clone(),
        outbound_proxies: if uris.len() > 1 { uris } else { Vec::new() },
        outbound,
        instance_id: "urn:uuid:55555555-6666-4777-8888-999999999999".into(),
        username: "1001".into(),
        transport: "tcp".into(),
        ..Account::default()
    }
}

fn start(
    acc: Account,
) -> (
    mpsc::UnboundedSender<Command>,
    mpsc::UnboundedReceiver<Event>,
) {
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let cmd = engine::spawn_with_timing(
        null_audio_settings(acc),
        AudioHub::start(),
        ev_tx,
        fast_timing(),
    );
    (cmd, ev_rx)
}

async fn wait_registered(rx: &mut mpsc::UnboundedReceiver<Event>) {
    wait_event(rx, Duration::from_secs(8), |e| {
        extract_acc(e).is_some_and(|a| a.state == "registered")
    })
    .await;
}

async fn dial_and_connect(
    cmd: &mpsc::UnboundedSender<Command>,
    rx: &mut mpsc::UnboundedReceiver<Event>,
    number: &str,
) -> u64 {
    let _ = cmd.send(Command::Dial {
        account: "a1".into(),
        number: number.into(),
    });
    let ev = wait_event(
        rx,
        Duration::from_secs(5),
        |e| matches!(e, Event::Call(c) if c.state == "connected" && c.number == number),
    )
    .await;
    match ev {
        Event::Call(c) => c.id,
        _ => unreachable!(),
    }
}

async fn eventually(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ok() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// RFC 5626 §11.5: an endpoint treats a 430 like any other failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invite_430_is_an_ordinary_failure() {
    let p = MockTcpProxy::start(ProxyBehavior::default()).await;
    let (cmd, mut rx) = start(tcp_account(&[&p], false));
    wait_registered(&mut rx).await;
    let first = dial_and_connect(&cmd, &mut rx, "2000").await;

    let _ = cmd.send(Command::Dial {
        account: "a1".into(),
        number: "4300".into(),
    });
    wait_event(
        &mut rx,
        Duration::from_secs(5),
        |e| matches!(e, Event::Ended { info, .. } if info.reason.contains("430")),
    )
    .await;

    let _ = cmd.send(Command::Hangup(first));
    eventually("BYE for the first call", || {
        p.received().iter().any(|m| m.method() == "BYE")
    })
    .await;
    assert_eq!(p.connections.load(Ordering::SeqCst), 1);
    let _ = cmd.send(Command::Shutdown);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unconfirmed_outbound_still_rewrites_the_nat_contact() {
    let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = sock.local_addr().unwrap().port();
    let contacts = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = contacts.clone();
    let task = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            let Ok((n, from)) = sock.recv_from(&mut buf).await else {
                break;
            };
            let Some(m) = SipMsg::parse(&buf[..n]) else {
                continue;
            };
            seen.lock()
                .unwrap()
                .push(m.header("Contact").unwrap_or("").to_string());
            // An ordinary registrar behind which the phone is NATed: no Require: outbound.
            let mut r = m.make_response(200, "OK", Some("t"));
            let via = m
                .header("Via")
                .unwrap()
                .replace(";rport", ";rport=40000;received=203.0.113.9");
            r.set("Via", via);
            r.add("Expires", "300");
            let _ = sock.send_to(&r.to_bytes(), from).await;
        }
    });
    let mut acc = tcp_account_udp(port);
    acc.outbound = true;
    let (cmd, mut rx) = start(acc);
    wait_registered(&mut rx).await;
    let last = contacts.lock().unwrap().last().cloned().unwrap();
    assert!(last.contains("@203.0.113.9:40000"), "{last}");
    let _ = cmd.send(Command::Shutdown);
    task.abort();
}

fn tcp_account_udp(port: u16) -> Account {
    Account {
        id: "a1".into(),
        short_name: "alice".into(),
        server: "example.test".into(),
        proxy: format!("sip:127.0.0.1:{port}"),
        instance_id: "urn:uuid:66666666-7777-4888-8999-aaaaaaaaaaaa".into(),
        username: "1001".into(),
        transport: "udp".into(),
        ..Account::default()
    }
}

/// RFC 5626 §4.2.1: without server support the phone must not keep several bindings.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_server_support_only_one_binding_is_kept() {
    let p1 = MockTcpProxy::start(ProxyBehavior::default()).await;
    let p2 = MockTcpProxy::start(ProxyBehavior::default()).await;
    let (cmd, mut rx) = start(tcp_account(&[&p1, &p2], true));
    wait_event(&mut rx, Duration::from_secs(5), |e| {
        extract_acc(e).is_some_and(|a| {
            a.flows.len() == 2 && a.flows[0].state == "registered" && a.flows[1].state == "off"
        })
    })
    .await;
    eventually("removal of the second binding", || {
        p2.received()
            .iter()
            .any(|m| m.header("Expires") == Some("0"))
    })
    .await;

    // The spare takes over when the first flow drops.
    p1.drop_connection();
    wait_event(&mut rx, Duration::from_secs(5), |e| {
        extract_acc(e).is_some_and(|a| a.flows[1].state == "registered")
    })
    .await;
    let _ = cmd.send(Command::Shutdown);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_follows_its_flow_to_the_new_connection() {
    let p = MockTcpProxy::start(ProxyBehavior {
        require_outbound: true,
        flow_timer: Some(60),
        reply_crlf_pong: true,
        ..ProxyBehavior::default()
    })
    .await;
    let (cmd, mut rx) = start(tcp_account(&[&p], true));
    wait_registered(&mut rx).await;
    let call = dial_and_connect(&cmd, &mut rx, "2000").await;

    p.drop_connection();
    wait_event(&mut rx, Duration::from_secs(5), |e| {
        extract_acc(e).is_some_and(|a| a.state == "error")
    })
    .await;
    wait_registered(&mut rx).await;
    let _ = cmd.send(Command::Hangup(call));
    eventually("BYE over the new connection", || {
        p.received().iter().any(|m| m.method() == "BYE")
    })
    .await;
    let _ = cmd.send(Command::Shutdown);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_register_timeout_does_not_fail_a_recovered_flow() {
    let ignore = Arc::new(AtomicBool::new(false));
    let p = MockTcpProxy::start(ProxyBehavior {
        require_outbound: true,
        flow_timer: Some(60),
        reply_crlf_pong: true,
        ignore_register: ignore.clone(),
        ..ProxyBehavior::default()
    })
    .await;
    let (cmd, mut rx) = start(tcp_account(&[&p], true));
    wait_registered(&mut rx).await;

    ignore.store(true, Ordering::SeqCst);
    let _ = cmd.send(Command::ReRegister);
    eventually("the unanswered REGISTER", || !ignore.load(Ordering::SeqCst)).await;
    p.drop_connection();
    wait_event(&mut rx, Duration::from_secs(5), |e| {
        extract_acc(e).is_some_and(|a| a.state == "error")
    })
    .await;
    wait_registered(&mut rx).await;

    // Past the old transaction's timeout (3 s here) nothing changes.
    tokio::time::sleep(Duration::from_millis(3500)).await;
    while let Ok(ev) = rx.try_recv() {
        if let Some(a) = extract_acc(&ev) {
            assert_eq!(a.state, "registered", "{}", a.text);
        }
    }
    let _ = cmd.send(Command::Shutdown);
}
