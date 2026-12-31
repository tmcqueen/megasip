//! The SIP user agent. Runs on its own tokio runtime thread; the UI talks to it with
//! [`Command`]s and hears back through [`Event`]s.

pub mod call;
pub mod msg;
pub mod sdp;
pub mod stun;
pub mod transport;

use crate::config::{Account, Settings};
use crate::media::hub::{AudioConfig, AudioHub};
use crate::media::StreamEvent;
use msg::{new_branch, param, random_token, SipMsg};
use rsiprtp::sip::{DigestChallenge, DigestCredentials, DigestResponse};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use transport::{Flow, Proto, TransportEvent, Transports};

pub type CallId = u64;

pub const ALLOW: &str = "INVITE, ACK, CANCEL, BYE, OPTIONS, INFO, NOTIFY, REFER, UPDATE";
pub const T1: Duration = Duration::from_millis(500);
pub const T2: Duration = Duration::from_secs(4);
const TXN_TIMEOUT: Duration = Duration::from_secs(32);

pub enum Command {
    Configure(Box<Settings>),
    Dial {
        account: String,
        number: String,
    },
    Answer(CallId),
    Reject(CallId),
    Hangup(CallId),
    HangupAll,
    Hold(CallId, bool),
    Dtmf(CallId, char),
    Transfer(CallId, String),
    AttendedTransfer(CallId, CallId),
    Conference(bool),
    Mute(bool),
    /// Emit an immediate `Event::Accounts` snapshot (even if unchanged).
    Status,
    /// Force an immediate REGISTER refresh on all active flows.
    ReRegister,
    Shutdown,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FlowStatus {
    pub reg_id: u32,
    pub proxy: String,
    /// "off" | "registering" | "registered" | "error"
    pub state: String,
    pub text: String,
    pub outbound: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow_timer: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    pub id: String,
    pub title: String,
    /// "off" | "registering" | "registered" | "error"
    pub state: String,
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub flows: Vec<FlowStatus>,
}

#[derive(Clone, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CallInfo {
    pub id: CallId,
    pub account_id: String,
    /// "in" | "out"
    pub direction: String,
    pub number: String,
    pub name: String,
    pub uri: String,
    /// "calling" | "ringing" | "early" | "incoming" | "connected" | "ended"
    pub state: String,
    pub held: bool,
    pub remote_held: bool,
    pub codec: String,
    pub secure: bool,
    pub started: i64,
    pub connected_at: Option<i64>,
    pub reason: String,
    pub transfer: String,
    /// The SIP Call-ID of the dialog, for matching the SIP trace.
    pub sip_call_id: String,
}

pub enum Event {
    Accounts(Vec<AccountStatus>),
    Call(CallInfo),
    /// The call is over; `missed` for unanswered incoming calls.
    Ended {
        info: CallInfo,
        missed: bool,
    },
    Incoming(CallInfo),
    Dtmf(CallId, char),
    Error(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum RegState {
    Off,
    Resolving,
    Registering,
    Registered,
    /// A spare flow holding no binding, because the server lacks RFC 5626 support.
    Standby,
    Error(String),
}

pub(crate) struct RegFlow {
    pub reg_id: u32,
    pub proxy: String,
    pub proto: Proto,
    pub dest: Option<SocketAddr>,
    pub flow: Flow,
    /// Our address as the server should reach us (Contact/Via).
    pub contact_addr: Option<SocketAddr>,
    pub call_id: String,
    pub cseq: u32,
    pub from_tag: String,
    pub state: RegState,
    /// True when the registrar confirmed RFC 5626 via `Require: outbound` in 200 OK.
    pub outbound_confirmed: bool,
    /// Negotiated `Flow-Timer` (seconds) from `REGISTER` 200 OK (RFC 5626 §4.2.2).
    pub flow_timer: Option<u32>,
    /// Echoed `Path` headers preserved from `REGISTER` 200 OK (RFC 3327).
    pub path_headers: Vec<String>,
    pub refresh_at: Option<Instant>,
    pub retry_at: Option<Instant>,
    /// Consecutive failures of this flow, for the RFC 5626 §4.5 back-off.
    pub failures: u32,
    /// Whether the last `200 OK` on this flow confirmed Outbound; `None` before any.
    pub server_outbound: Option<bool>,
    pub register_txn: Option<String>,
    pub auth_tries: u32,
    pub challenge: Option<(DigestChallenge, bool)>,
    pub nc: u32,
    pub keepalive_at: Instant,
    pub pong_deadline: Option<Instant>,
    pub generation: u64,
    pub unregistering: bool,
}

impl RegFlow {
    fn new(reg_id: u32, proxy: String, default_proto: Proto, keep_alive: u32) -> Self {
        let (_, implied) = strip_sip_host(&proxy);
        let proto = implied.unwrap_or(default_proto);
        RegFlow {
            reg_id,
            proxy,
            proto,
            dest: None,
            flow: Flow::Udp,
            contact_addr: None,
            call_id: format!("{}@megasip", random_token(20)),
            cseq: 1,
            from_tag: random_token(12),
            state: RegState::Resolving,
            outbound_confirmed: false,
            flow_timer: None,
            path_headers: Vec::new(),
            refresh_at: None,
            retry_at: None,
            failures: 0,
            server_outbound: None,
            register_txn: None,
            auth_tries: 0,
            challenge: None,
            nc: 0,
            keepalive_at: Instant::now() + Duration::from_secs(keep_alive.max(5) as u64),
            pong_deadline: None,
            generation: rand::random(),
            unregistering: false,
        }
    }

    pub fn via_host(&self) -> String {
        self.contact_addr
            .map(|a| a.to_string())
            .unwrap_or_else(|| "0.0.0.0:5060".into())
    }

    pub fn ready(&self) -> bool {
        self.dest.is_some() && self.contact_addr.is_some()
    }
}

pub(crate) struct Acc {
    pub cfg: Account,
    pub outbound: bool,
    pub path: bool,
    pub instance_id: String,
    pub flows: Vec<RegFlow>,
    pub local_only: bool,
}

impl Acc {
    pub fn aor(&self) -> String {
        format!("sip:{}@{}", self.cfg.username, self.cfg.sip_domain())
    }

    fn contact_user(&self) -> &str {
        if self.cfg.username.is_empty() {
            "megasip"
        } else {
            self.cfg.username.as_str()
        }
    }

    /// `Contact` header for `REGISTER` (RFC 5626 §4.2.1: includes `+sip.instance` and
    /// `reg-id` when outbound is enabled; `;ob` is placed on the outbound proxy `Route` URI).
    pub fn register_contact(&self, f: &RegFlow) -> String {
        let a = f
            .contact_addr
            .map(|a| a.to_string())
            .unwrap_or_else(|| "0.0.0.0:5060".into());
        let base = format!("<sip:{}@{}{}>", self.contact_user(), a, f.proto.uri_param());
        if self.outbound {
            format!(
                "{base};+sip.instance=\"<{}>\";reg-id={}",
                self.instance_id, f.reg_id
            )
        } else {
            base
        }
    }

    /// `Contact` header for dialog-forming requests/responses (`INVITE`, `180`, `200`,
    /// `REFER`, `UPDATE`). Per RFC 5626 §4.3, includes `;ob` on the URI when outbound is
    /// enabled and never includes `reg-id`.
    pub fn dialog_contact(&self, f: &RegFlow) -> String {
        let a = f
            .contact_addr
            .map(|a| a.to_string())
            .unwrap_or_else(|| "0.0.0.0:5060".into());
        let ob = if self.outbound { ";ob" } else { "" };
        format!(
            "<sip:{}@{}{}{}>",
            self.contact_user(),
            a,
            f.proto.uri_param(),
            ob
        )
    }

    pub fn auth_user(&self) -> String {
        if self.cfg.auth_id.trim().is_empty() {
            self.cfg.username.clone()
        } else {
            self.cfg.auth_id.trim().to_string()
        }
    }

    pub fn flow(&self, reg_id: u32) -> Option<&RegFlow> {
        self.flows.iter().find(|f| f.reg_id == reg_id)
    }

    pub fn flow_mut(&mut self, reg_id: u32) -> Option<&mut RegFlow> {
        self.flows.iter_mut().find(|f| f.reg_id == reg_id)
    }

    /// Best flow for new outgoing requests: first `Registered` flow, else first `ready()` flow.
    pub fn active_flow(&self) -> Option<&RegFlow> {
        self.flows
            .iter()
            .find(|f| f.state == RegState::Registered && f.ready())
            .or_else(|| self.flows.iter().find(|f| f.ready()))
    }

    /// Specific flow by `reg_id`, falling back to `active_flow()` or the first flow.
    pub fn flow_for(&self, reg_id: Option<u32>) -> Option<&RegFlow> {
        reg_id
            .and_then(|id| self.flow(id))
            .or_else(|| self.active_flow())
            .or_else(|| self.flows.first())
    }

    pub fn active_proto(&self) -> Proto {
        self.active_flow()
            .or_else(|| self.flows.first())
            .map(|f| f.proto)
            .unwrap_or(Proto::Udp)
    }

    pub fn ready(&self) -> bool {
        self.active_flow().is_some()
    }
}

#[derive(Debug, Clone)]
pub(crate) enum TxnOwner {
    Register { acc: String, reg_id: u32 },
    Call(CallId),
}

pub(crate) struct ClientTxn {
    pub req: SipMsg,
    pub bytes: Vec<u8>,
    pub flow: Flow,
    pub dest: SocketAddr,
    pub reliable: bool,
    pub started: Instant,
    pub next_retx: Instant,
    pub interval: Duration,
    pub provisional: bool,
    pub owner: TxnOwner,
    pub auth_tries: u32,
}

pub(crate) struct ServerTxn {
    pub last: Option<Vec<u8>>,
    pub flow: Flow,
    pub dest: SocketAddr,
    pub expires: Instant,
    /// For INVITE final responses over UDP: retransmit until ACK.
    pub retx: Option<(Instant, Duration)>,
    pub call_id: String,
    pub cseq: u32,
}

enum Internal {
    Resolved {
        acc: String,
        reg_id: u32,
        generation: u64,
        result: Option<(SocketAddr, Proto)>,
    },
    Connected {
        acc: String,
        reg_id: u32,
        generation: u64,
        result: Result<(transport::BoxStream, SocketAddr), String>,
        peer: SocketAddr,
        proto: Proto,
    },
    SipStun(Option<SocketAddr>),
}

type AccountStatusKey = (String, String, String, Vec<FlowStatus>);

pub struct Engine {
    pub(crate) settings: Settings,
    pub(crate) tr: Transports,
    pub(crate) hub: Arc<AudioHub>,
    pub(crate) accs: BTreeMap<String, Acc>,
    pub(crate) calls: BTreeMap<CallId, call::Call>,
    pub(crate) next_call: CallId,
    pub(crate) ctx: HashMap<String, ClientTxn>,
    pub(crate) stx: HashMap<(String, String), ServerTxn>,
    pub(crate) events: mpsc::UnboundedSender<Event>,
    pub(crate) stream_tx: mpsc::UnboundedSender<StreamEvent>,
    internal_tx: mpsc::UnboundedSender<Internal>,
    pub(crate) conference: bool,
    pub(crate) muted: bool,
    pub(crate) public_ip: Option<IpAddr>,
    stun_server: Option<SocketAddr>,
    stun_txid: [u8; 12],
    stun_at: Instant,
    pub(crate) user_agent: String,
    pub(crate) timing: Timing,
    last_acc_status: Vec<AccountStatusKey>,
}

/// Protocol timers, adjustable so tests don't have to wait in real time.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// How long to wait for a CRLF keep-alive pong (RFC 5626 §4.4.1).
    pub pong_timeout: Duration,
    /// How long a request may go unanswered.
    pub txn_timeout: Duration,
    /// One "second" of the RFC 5626 §4.5 reconnect back-off.
    pub backoff_unit: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            pong_timeout: Duration::from_secs(10),
            txn_timeout: TXN_TIMEOUT,
            backoff_unit: Duration::from_secs(1),
        }
    }
}

/// Start the engine on its own thread. Returns the command sender.
pub fn spawn(
    settings: Settings,
    hub: Arc<AudioHub>,
    events: mpsc::UnboundedSender<Event>,
) -> mpsc::UnboundedSender<Command> {
    spawn_with_timing(settings, hub, events, Timing::default())
}

#[doc(hidden)]
pub fn spawn_with_timing(
    settings: Settings,
    hub: Arc<AudioHub>,
    events: mpsc::UnboundedSender<Event>,
    timing: Timing,
) -> mpsc::UnboundedSender<Command> {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("megasip-sip".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime");
            rt.block_on(run(settings, hub, events, cmd_rx, timing));
        })
        .expect("sip thread");
    cmd_tx
}

async fn run(
    settings: Settings,
    hub: Arc<AudioHub>,
    events: mpsc::UnboundedSender<Event>,
    mut cmd_rx: mpsc::UnboundedReceiver<Command>,
    timing: Timing,
) {
    let (tev_tx, mut tev_rx) = mpsc::unbounded_channel();
    let tr = loop {
        match Transports::new(settings.source_port, tev_tx.clone()).await {
            Ok(t) => break t,
            Err(e) => {
                let _ = events.send(Event::Error(format!("Cannot open SIP socket: {e}")));
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    };
    tracing::info!("SIP UDP on {}", tr.udp_local);
    let (stream_tx, mut stream_rx) = mpsc::unbounded_channel();
    let (internal_tx, mut internal_rx) = mpsc::unbounded_channel();
    let mut eng = Engine {
        settings: Settings::default(),
        tr,
        hub,
        accs: BTreeMap::new(),
        calls: BTreeMap::new(),
        next_call: 1,
        ctx: HashMap::new(),
        stx: HashMap::new(),
        events,
        stream_tx,
        internal_tx,
        conference: false,
        muted: false,
        public_ip: None,
        stun_server: None,
        stun_txid: [0; 12],
        stun_at: Instant::now(),
        user_agent: format!("MegaSIP/{}", env!("CARGO_PKG_VERSION")),
        timing,
        last_acc_status: Vec::new(),
    };
    eng.configure(settings);
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // A bug triggered by one odd packet must not take the whole phone down: contain
    // panics to the message that caused them and keep serving.
    fn guarded(what: &str, f: impl FnOnce()) {
        if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
            let msg = e
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()));
            tracing::error!(
                "internal error while handling {what}: {}",
                msg.unwrap_or_default()
            );
        }
    }
    loop {
        tokio::select! {
            c = cmd_rx.recv() => match c {
                Some(Command::Shutdown) | None => { eng.shutdown().await; break; }
                Some(c) => guarded("a command", || eng.command(c)),
            },
            Some(ev) = tev_rx.recv() => guarded("a SIP message", || eng.transport_event(ev)),
            Some(ev) = stream_rx.recv() => match ev {
                StreamEvent::Dtmf(id, d) => { let _ = eng.events.send(Event::Dtmf(id, d)); }
            },
            Some(i) = internal_rx.recv() => guarded("a network event", || eng.internal(i)),
            _ = tick.tick() => guarded("timers", || eng.tick()),
        }
    }
}

impl Engine {
    pub(crate) fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    fn command(&mut self, c: Command) {
        match c {
            Command::Configure(s) => self.configure(*s),
            Command::Dial { account, number } => self.dial(&account, &number),
            Command::Answer(id) => self.answer(id),
            Command::Reject(id) => self.reject(id, 603, "Decline"),
            Command::Hangup(id) => self.hangup(id),
            Command::HangupAll => {
                let ids: Vec<_> = self.calls.keys().copied().collect();
                for id in ids {
                    self.hangup(id);
                }
            }
            Command::Hold(id, on) => self.set_hold(id, on),
            Command::Dtmf(id, d) => self.send_dtmf(id, d),
            Command::Transfer(id, to) => self.blind_transfer(id, &to),
            Command::AttendedTransfer(a, b) => self.attended_transfer(a, b),
            Command::Conference(on) => self.set_conference(on),
            Command::Mute(on) => {
                self.muted = on;
                self.hub.set_mute(on);
            }
            Command::Status => {
                self.last_acc_status.clear();
                self.publish_accounts();
            }
            Command::ReRegister => {
                let targets: Vec<(String, u32)> = self
                    .accs
                    .iter()
                    .filter(|(_, a)| !a.local_only)
                    .flat_map(|(id, a)| {
                        a.flows
                            .iter()
                            .filter(|f| f.ready() && f.state != RegState::Standby)
                            .map(|f| (id.clone(), f.reg_id))
                    })
                    .collect();
                for (id, reg_id) in targets {
                    self.register_flow(&id, reg_id);
                }
            }
            Command::Shutdown => {}
        }
    }

    fn configure(&mut self, s: Settings) {
        let old = std::mem::replace(&mut self.settings, s);
        self.hub.configure(AudioConfig {
            speaker: self.settings.speaker_device.clone(),
            microphone: self.settings.microphone_device.clone(),
            ring_device: self.settings.ring_device.clone(),
            ringtone: self.settings.ringtone.clone(),
            speaker_volume: self.settings.speaker_volume,
            mic_volume: self.settings.mic_volume,
            ring_volume: self.settings.ring_volume,
            echo_cancellation: self.settings.echo_cancellation,
        });
        self.user_agent = if self.settings.user_agent.trim().is_empty() {
            format!("MegaSIP/{}", env!("CARGO_PKG_VERSION"))
        } else {
            self.settings.user_agent.trim().to_string()
        };
        if old.stun != self.settings.stun || self.stun_server.is_none() {
            self.public_ip = None;
            self.stun_server = None;
            let stun = self.settings.stun.trim().to_string();
            if !stun.is_empty() {
                let tx = self.internal_tx.clone();
                tokio::spawn(async move {
                    let (h, p) = transport::split_host_port(&stun);
                    let r = tokio::net::lookup_host((h, p.unwrap_or(3478)))
                        .await
                        .ok()
                        .and_then(|mut it| it.find(|a| a.is_ipv4()));
                    let _ = tx.send(Internal::SipStun(r));
                });
            }
        }
        // Accounts: unregister removed/changed ones, (re)register the rest.
        let mut wanted: BTreeMap<String, Account> = BTreeMap::new();
        for a in &self.settings.accounts {
            if a.enabled && !a.server.trim().is_empty() {
                wanted.insert(a.id.clone(), a.clone());
            }
        }
        let tls_changed =
            old.tls_ca != self.settings.tls_ca || old.tls_ca_only != self.settings.tls_ca_only;
        let existing: Vec<String> = self.accs.keys().cloned().collect();
        for id in existing {
            if id == "local" {
                continue;
            }
            let acc_uses_tls = self.accs[&id].flows.iter().any(|f| f.proto == Proto::Tls)
                || matches!(self.accs[&id].cfg.transport.as_str(), "tls" | "auto");
            let changed = wanted.get(&id).is_none_or(|a| *a != self.accs[&id].cfg)
                || (tls_changed && acc_uses_tls);
            if changed {
                self.unregister(&id);
                self.accs.remove(&id);
            }
        }
        for (id, a) in wanted {
            if !self.accs.contains_key(&id) {
                self.add_account(a);
            }
        }
        if !self.accs.contains_key("local") {
            let local = Account {
                id: "local".into(),
                label: "Local".into(),
                ..Default::default()
            };
            let mut acc = self.new_acc(local);
            acc.local_only = true;
            acc.outbound = false;
            acc.path = false;
            for f in &mut acc.flows {
                f.proto = Proto::Udp;
                f.state = RegState::Off;
            }
            self.accs.insert("local".into(), acc);
        }
        self.publish_accounts();
    }

    fn new_acc(&self, cfg: Account) -> Acc {
        let default_proto = match cfg.transport.as_str() {
            "tcp" => Proto::Tcp,
            "tls" => Proto::Tls,
            _ => Proto::Udp,
        };
        let outbound = cfg.effective_outbound();
        let path = cfg.effective_path();
        let mut instance_id = cfg.effective_instance_id();
        if outbound && instance_id.is_empty() {
            instance_id = msg::new_instance_urn();
        }
        let proxies = cfg.effective_proxies();
        let flows = proxies
            .into_iter()
            .enumerate()
            .map(|(i, proxy)| RegFlow::new((i + 1) as u32, proxy, default_proto, cfg.keep_alive))
            .collect();
        Acc {
            cfg,
            outbound,
            path,
            instance_id,
            flows,
            local_only: false,
        }
    }

    /// An account by id, falling back to the built-in local account (an account can be
    /// removed in Settings while one of its calls is still up).
    pub(crate) fn acc(&self, id: &str) -> &Acc {
        self.accs
            .get(id)
            .or_else(|| self.accs.get("local"))
            .expect("local account always exists")
    }

    /// A copy of an account's settings-relevant fields (for borrow-free use).
    pub(crate) fn new_acc_snapshot(&self, id: &str) -> Acc {
        let a = self.acc(id);
        let mut c = self.new_acc(a.cfg.clone());
        let p = a.active_proto();
        if let Some(f) = c.flows.first_mut() {
            f.proto = p;
        }
        c
    }

    fn add_account(&mut self, a: Account) {
        let acc = self.new_acc(a);
        let id = acc.cfg.id.clone();
        let starts: Vec<(u32, u64)> = acc.flows.iter().map(|f| (f.reg_id, f.generation)).collect();
        self.accs.insert(id.clone(), acc);
        for (reg_id, generation) in starts {
            self.start_resolve(&id, reg_id, generation);
        }
    }

    fn start_resolve(&mut self, id: &str, reg_id: u32, generation: u64) {
        let Some(acc) = self.accs.get_mut(id) else {
            return;
        };
        let transport = acc.cfg.transport.clone();
        let server = acc.cfg.server.clone();
        let Some(f) = acc.flow_mut(reg_id) else {
            return;
        };
        f.state = RegState::Resolving;
        let raw_target = if f.proxy.trim().is_empty() {
            server.as_str()
        } else {
            f.proxy.as_str()
        };
        let (target, implied_proto) = strip_sip_host(raw_target);
        let target = target.to_string();
        let want = match transport.as_str() {
            "udp" => Some(Proto::Udp),
            "tcp" => Some(Proto::Tcp),
            "tls" => Some(Proto::Tls),
            _ => implied_proto,
        };
        let srv = self.settings.dns_srv;
        let tx = self.internal_tx.clone();
        let acc_id = id.to_string();
        tokio::spawn(async move {
            let result = transport::resolve(&target, want, srv).await;
            let _ = tx.send(Internal::Resolved {
                acc: acc_id,
                reg_id,
                generation,
                result,
            });
        });
    }

    fn internal(&mut self, i: Internal) {
        match i {
            Internal::Resolved {
                acc,
                reg_id,
                generation,
                result,
            } => {
                let valid = self
                    .accs
                    .get(&acc)
                    .and_then(|a| a.flow(reg_id))
                    .is_some_and(|f| f.generation == generation);
                if !valid {
                    return;
                }
                match result {
                    None => {
                        self.fail_flow(&acc, reg_id, "Server not found", 30);
                        return;
                    }
                    Some((dest, Proto::Udp)) => {
                        let ip =
                            transport::local_ip_for(dest).unwrap_or(IpAddr::from([127, 0, 0, 1]));
                        let local = SocketAddr::new(ip, self.tr.udp_local.port());
                        let public = self.public_addr_for(&acc, local);
                        let f = self.accs.get_mut(&acc).unwrap().flow_mut(reg_id).unwrap();
                        f.dest = Some(dest);
                        f.proto = Proto::Udp;
                        f.flow = Flow::Udp;
                        f.contact_addr = Some(public);
                        self.register_flow(&acc, reg_id);
                    }
                    Some((dest, proto)) => {
                        let a = self.accs.get(&acc).unwrap();
                        let f = a.flow(reg_id).unwrap();
                        let host = if f.proxy.trim().is_empty() {
                            a.cfg.server.as_str()
                        } else {
                            f.proxy.as_str()
                        };
                        let (hp, _) = strip_sip_host(host);
                        let name = transport::split_host_port(hp).0.to_string();
                        let ca_path = a
                            .cfg
                            .effective_tls_ca(&self.settings)
                            .map(std::path::PathBuf::from);
                        let ca_only = a.cfg.effective_tls_ca_only(&self.settings);
                        let tls = if proto == Proto::Tls {
                            match self.tr.tls_config_for(ca_path.as_deref(), ca_only) {
                                Ok(cfg) => cfg,
                                Err(e) => {
                                    let msg = format!("TLS CA error: {e}");
                                    let f =
                                        self.accs.get_mut(&acc).unwrap().flow_mut(reg_id).unwrap();
                                    f.dest = Some(dest);
                                    f.proto = proto;
                                    f.state = RegState::Error(msg.clone());
                                    f.retry_at = None;
                                    self.emit(Event::Error(msg));
                                    self.publish_accounts();
                                    return;
                                }
                            }
                        } else {
                            self.tr.tls_config()
                        };
                        let tx = self.internal_tx.clone();
                        let f = self.accs.get_mut(&acc).unwrap().flow_mut(reg_id).unwrap();
                        f.dest = Some(dest);
                        f.proto = proto;
                        f.state = RegState::Registering;
                        tokio::spawn(async move {
                            let result = transport::dial(proto, dest, name, tls)
                                .await
                                .map_err(|e| e.to_string());
                            let _ = tx.send(Internal::Connected {
                                acc,
                                reg_id,
                                generation,
                                result,
                                peer: dest,
                                proto,
                            });
                        });
                    }
                }
                self.publish_accounts();
            }
            Internal::Connected {
                acc,
                reg_id,
                generation,
                result,
                peer,
                proto,
            } => {
                let ok = self
                    .accs
                    .get(&acc)
                    .and_then(|a| a.flow(reg_id))
                    .is_some_and(|f| f.generation == generation);
                if !ok {
                    return;
                }
                match result {
                    Ok((stream, local)) => {
                        let sid = self.tr.attach(stream, peer, local, proto);
                        let public = self.public_addr_for(&acc, local);
                        let f = self.accs.get_mut(&acc).unwrap().flow_mut(reg_id).unwrap();
                        f.flow = Flow::Stream(sid);
                        f.contact_addr = Some(public);
                        self.move_calls_to_flow(&acc, reg_id, Flow::Stream(sid), peer);
                        self.register_flow(&acc, reg_id);
                    }
                    Err(e) => {
                        self.fail_flow(&acc, reg_id, &e, 30);
                        return;
                    }
                }
                self.publish_accounts();
            }
            Internal::SipStun(server) => {
                self.stun_server = server;
                self.stun_at = Instant::now();
                self.send_stun();
            }
        }
    }

    /// Mark flow `(id, reg_id)` as failed, tear down any dead stream, and schedule a
    /// reconnect: after `plain_secs`, or with the RFC 5626 §4.5 back-off for Outbound.
    fn fail_flow(&mut self, id: &str, reg_id: u32, reason: &str, plain_secs: u64) {
        // A REGISTER still in flight belongs to the dead flow; its timeout means nothing.
        self.ctx.retain(|_, t| {
            !matches!(&t.owner, TxnOwner::Register { acc, reg_id: r } if acc == id && *r == reg_id)
        });
        let Some(a) = self.accs.get_mut(id) else {
            return;
        };
        let has_other_registered = a
            .flows
            .iter()
            .any(|f| f.reg_id != reg_id && f.state == RegState::Registered);
        let outbound = a.outbound;
        let unit = self.timing.backoff_unit;
        // Spare flows take over.
        for f in &mut a.flows {
            if f.reg_id != reg_id && f.state == RegState::Standby {
                f.retry_at = Some(Instant::now());
            }
        }
        let Some(f) = a.flow_mut(reg_id) else {
            return;
        };
        if let Flow::Stream(sid) = f.flow {
            self.tr.close(sid);
        }
        f.flow = Flow::Udp;
        f.contact_addr = None;
        f.dest = None;
        f.register_txn = None;
        f.refresh_at = None;
        f.pong_deadline = None;
        f.outbound_confirmed = false;
        f.generation = rand::random();
        f.state = RegState::Error(reason.to_string());
        let delay = if outbound && f.server_outbound != Some(false) {
            let window = backoff_window_secs(f.failures, has_other_registered);
            f.failures = f.failures.saturating_add(1);
            // Randomised so clients don't reconnect in lockstep after a proxy restart.
            use rand::Rng;
            unit.mul_f64(window as f64 * rand::thread_rng().gen_range(0.5..=1.0))
        } else {
            Duration::from_secs(plain_secs)
        };
        f.retry_at = Some(Instant::now() + delay);
        self.publish_accounts();
    }

    fn send_stun(&mut self) {
        if let Some(s) = self.stun_server {
            use rand::RngCore;
            rand::thread_rng().fill_bytes(&mut self.stun_txid);
            self.tr.send(Flow::Udp, s, &stun::request(&self.stun_txid));
            self.stun_at = Instant::now();
        }
    }

    /// Apply a configured public address to a local socket address.
    fn public_addr_for(&self, acc: &str, local: SocketAddr) -> SocketAddr {
        let a = self.acc(acc);
        let pa = a.cfg.public_addr.trim();
        if !pa.is_empty() {
            let (h, p) = transport::split_host_port(pa);
            if let Ok(ip) = h.parse::<IpAddr>() {
                return SocketAddr::new(ip, p.unwrap_or(local.port()));
            }
        }
        local
    }

    /// The IP to put in SDP for an account.
    pub(crate) fn media_ip(&self, acc: &str) -> IpAddr {
        let a = self.acc(acc);
        let pa = a.cfg.public_addr.trim();
        if !pa.is_empty() {
            if let Ok(ip) = transport::split_host_port(pa).0.parse::<IpAddr>() {
                return ip;
            }
        }
        if let Some(ip) = self.public_ip {
            return ip;
        }
        if let Some(c) = a.active_flow().and_then(|f| f.contact_addr) {
            if !c.ip().is_unspecified() {
                return c.ip();
            }
        }
        a.active_flow()
            .and_then(|f| f.dest)
            .and_then(transport::local_ip_for)
            .or_else(|| transport::local_ip_for("8.8.8.8:53".parse().unwrap()))
            .unwrap_or(IpAddr::from([127, 0, 0, 1]))
    }

    pub(crate) fn stun_for_rtp(&self) -> Option<SocketAddr> {
        self.stun_server
    }

    pub(crate) fn publish_accounts(&mut self) {
        let mut list = Vec::new();
        for a in self.settings.accounts.iter() {
            let (state, text, flows) = match self.accs.get(&a.id) {
                None => (
                    "off".to_string(),
                    if a.enabled {
                        "No server".to_string()
                    } else {
                        "Disabled".to_string()
                    },
                    Vec::new(),
                ),
                Some(x) => {
                    let flow_statuses: Vec<FlowStatus> = x
                        .flows
                        .iter()
                        .map(|f| {
                            let (fs, ft) = reg_state_label(&f.state);
                            FlowStatus {
                                reg_id: f.reg_id,
                                proxy: f.proxy.clone(),
                                state: fs,
                                text: ft,
                                outbound: f.outbound_confirmed,
                                flow_timer: f.flow_timer,
                                path: f.path_headers.clone(),
                            }
                        })
                        .collect();
                    let reg_count = x
                        .flows
                        .iter()
                        .filter(|f| f.state == RegState::Registered)
                        .count();
                    let (st, tx) =
                        if reg_count > 0 {
                            let txt = if x.flows.len() > 1 {
                                format!("Online ({reg_count}/{} flows)", x.flows.len())
                            } else {
                                "Online".into()
                            };
                            ("registered".into(), txt)
                        } else if let Some(f) = x.flows.iter().find(|f| {
                            matches!(f.state, RegState::Resolving | RegState::Registering)
                        }) {
                            reg_state_label(&f.state)
                        } else if let Some(f) = x
                            .flows
                            .iter()
                            .find(|f| matches!(f.state, RegState::Error(_)))
                        {
                            reg_state_label(&f.state)
                        } else {
                            ("off".into(), "Not registered".into())
                        };
                    let expose_flows = x.outbound || x.path || x.flows.len() > 1;
                    (
                        st,
                        tx,
                        if expose_flows {
                            flow_statuses
                        } else {
                            Vec::new()
                        },
                    )
                }
            };
            list.push(AccountStatus {
                id: a.id.clone(),
                title: a.title(),
                state,
                text,
                flows,
            });
        }
        let key: Vec<AccountStatusKey> = list
            .iter()
            .map(|s| {
                (
                    s.id.clone(),
                    s.state.clone(),
                    s.text.clone(),
                    s.flows.clone(),
                )
            })
            .collect();
        if key != self.last_acc_status {
            self.last_acc_status = key;
            self.emit(Event::Accounts(list));
        }
    }

    // ---------------------------------------------------------------- registration

    fn register_flow(&mut self, id: &str, reg_id: u32) {
        self.send_register(id, reg_id, None);
    }

    fn send_register(&mut self, id: &str, reg_id: u32, expires_override: Option<u32>) {
        let rport = self.settings.rport;
        let ua = self.user_agent.clone();
        let Some(a) = self.accs.get_mut(id) else {
            return;
        };
        if a.local_only {
            return;
        }
        let domain = a.cfg.sip_domain();
        let aor = a.aor();
        let display_name = a.cfg.display_name.trim().to_string();
        let auth_user = a.auth_user();
        let password = a.cfg.password.clone();
        let default_expires = a.cfg.register_refresh.max(30);
        let outbound = a.outbound;
        let path = a.path;
        let Some(f_ro) = a.flow(reg_id) else {
            return;
        };
        if !f_ro.ready() {
            return;
        }
        let contact = a.register_contact(f_ro);
        let f = a.flow_mut(reg_id).unwrap();
        let expires = expires_override.unwrap_or(default_expires);
        let uri = format!(
            "sip:{}{}",
            domain,
            if f.proto == Proto::Udp {
                ""
            } else {
                f.proto.uri_param()
            }
        );
        let mut req = SipMsg::request("REGISTER", &uri);
        let branch = new_branch();
        req.add(
            "Via",
            format!(
                "SIP/2.0/{} {};branch={}{}",
                f.proto.via_name(),
                f.via_host(),
                branch,
                if rport { ";rport" } else { "" }
            ),
        );
        req.add("Max-Forwards", "70");
        let from = if display_name.is_empty() {
            format!("<{aor}>;tag={}", f.from_tag)
        } else {
            format!(
                "{} <{aor}>;tag={}",
                msg::quote_display(&display_name),
                f.from_tag
            )
        };
        req.add("From", from);
        req.add("To", format!("<{aor}>"));
        req.add("Call-ID", f.call_id.clone());
        req.add("CSeq", format!("{} REGISTER", f.cseq));
        f.cseq += 1;
        if !f.proxy.trim().is_empty() {
            req.add("Route", route_for_proxy(&f.proxy, f.proto, outbound));
        }
        req.add("Contact", contact);
        req.add("Expires", expires.to_string());
        let mut supported: Vec<&'static str> = Vec::new();
        if path {
            supported.push("path");
        }
        if outbound {
            supported.push("outbound");
        }
        if !supported.is_empty() {
            req.add("Supported", supported.join(", "));
        }
        req.add("Allow", ALLOW);
        req.add("User-Agent", ua);
        if let Some((ch, proxy)) = f.challenge.clone() {
            f.nc += 1;
            if let Some(h) = digest(&ch, &auth_user, &password, "REGISTER", &uri, f.nc) {
                req.add(
                    if proxy {
                        "Proxy-Authorization"
                    } else {
                        "Authorization"
                    },
                    h,
                );
            }
        }
        if expires_override == Some(0) {
            f.unregistering = true;
        } else if f.state != RegState::Registered {
            f.state = RegState::Registering;
        }
        let (flow, dest) = (f.flow, f.dest.unwrap());
        f.register_txn = Some(branch.clone());
        f.retry_at = None;
        f.refresh_at = None;
        self.send_request(
            req,
            branch,
            flow,
            dest,
            TxnOwner::Register {
                acc: id.to_string(),
                reg_id,
            },
        );
        self.publish_accounts();
    }

    fn unregister(&mut self, id: &str) {
        let reg_ids: Vec<u32> = self
            .accs
            .get(id)
            .map(|a| {
                a.flows
                    .iter()
                    .filter(|f| f.state == RegState::Registered)
                    .map(|f| f.reg_id)
                    .collect()
            })
            .unwrap_or_default();
        for reg_id in reg_ids {
            self.send_register(id, reg_id, Some(0));
        }
    }

    fn on_register_response(&mut self, id: &str, reg_id: u32, req: &SipMsg, resp: &SipMsg) {
        let code = resp.code();
        if code < 200 {
            return;
        }
        let Some(a) = self.accs.get_mut(id) else {
            return;
        };
        let outbound = a.outbound;
        let instance_id = a.instance_id.clone();
        let allow_rewrite = a.cfg.allow_rewrite;
        let public_addr_empty = a.cfg.public_addr.trim().is_empty();
        let cfg_keep_alive = a.cfg.keep_alive;
        let default_refresh = a.cfg.register_refresh.max(30);
        let acc_title = a.cfg.title();
        let Some(f_ro) = a.flow(reg_id) else {
            return;
        };
        // Only the flow's current REGISTER may change its state.
        if f_ro.register_txn != req.branch() {
            return;
        }
        let ours_uri = msg::parse_name_addr(&a.register_contact(f_ro)).uri;
        let f = a.flow_mut(reg_id).unwrap();
        f.register_txn = None;
        let unreg = req.header("Expires") == Some("0");
        match code {
            200..=299 => {
                f.auth_tries = 0;
                if unreg {
                    if f.state != RegState::Standby {
                        f.state = RegState::Off;
                    }
                    self.publish_accounts();
                    return;
                }
                // Granted expiry: match our Contact by (reg-id, +sip.instance) when outbound
                // is enabled, else by URI; fall back to Expires header.
                let mut granted: Option<u32> = None;
                let reg_id_s = reg_id.to_string();
                if outbound {
                    for c in resp.headers_all("Contact") {
                        let cid_match = param(c, "reg-id").as_deref() == Some(reg_id_s.as_str());
                        let inst_match = param(c, "+sip.instance").is_none_or(|v| {
                            crate::config::normalize_instance_id(&v)
                                .eq_ignore_ascii_case(&instance_id)
                        });
                        if cid_match && inst_match {
                            granted = param(c, "expires").and_then(|v| v.parse().ok());
                            if granted.is_some() {
                                break;
                            }
                        }
                    }
                }
                if granted.is_none() {
                    for c in resp.headers_all("Contact") {
                        let na = msg::parse_name_addr(c);
                        if na.uri.eq_ignore_ascii_case(&ours_uri) {
                            granted = param(c, "expires").and_then(|v| v.parse().ok());
                        }
                    }
                }
                let granted = granted
                    .or_else(|| resp.header("Expires").and_then(|v| v.trim().parse().ok()))
                    .unwrap_or(default_refresh);

                // RFC 5626 §4.2.2 & RFC 3327: capture Require: outbound, Flow-Timer, and Path.
                f.outbound_confirmed = outbound && resp.has_option_tag("Require", "outbound");
                f.server_outbound = outbound.then_some(f.outbound_confirmed);
                f.flow_timer = resp
                    .header("Flow-Timer")
                    .and_then(|v| v.trim().parse::<u32>().ok())
                    .filter(|&t| t > 0);
                f.path_headers = resp
                    .headers_all("Path")
                    .into_iter()
                    .map(str::to_string)
                    .collect();

                // NAT: unless the server does Outbound, rewrite the UDP Contact from
                // rport/received.
                if !f.outbound_confirmed
                    && allow_rewrite
                    && f.proto == Proto::Udp
                    && public_addr_empty
                {
                    if let Some(via) = resp.header("Via") {
                        let recv = param(via, "received").and_then(|v| v.parse::<IpAddr>().ok());
                        let rport = param(via, "rport").and_then(|v| v.parse::<u16>().ok());
                        if let (Some(cur), Some(ip)) =
                            (f.contact_addr, recv.or(Some(f.contact_addr.unwrap().ip())))
                        {
                            let port = rport.unwrap_or(cur.port());
                            let seen = SocketAddr::new(ip, port);
                            if seen != cur && recv.is_some() {
                                tracing::info!(
                                    "account {}: NAT detected, contact {} -> {}",
                                    acc_title,
                                    cur,
                                    seen
                                );
                                f.contact_addr = Some(seen);
                                let id2 = id.to_string();
                                self.send_register(&id2, reg_id, None);
                                return;
                            }
                        }
                    }
                }
                f.state = RegState::Registered;
                // With keep-alives, a flow has only succeeded once one is answered.
                if !(f.outbound_confirmed && f.flow != Flow::Udp) {
                    f.failures = 0;
                }
                f.pong_deadline = None;
                let now = Instant::now();
                let secs = if granted > 60 {
                    granted as u64 * 85 / 100
                } else {
                    (granted as u64).saturating_sub(5).max(5)
                };
                f.refresh_at = Some(now + Duration::from_secs(secs));
                if let Some(ka) = next_keepalive_delay(f, cfg_keep_alive) {
                    f.keepalive_at = now + ka;
                }
                if outbound && !f.outbound_confirmed {
                    self.release_redundant_flows(id);
                }
            }
            401 | 407 => {
                let hdr = if code == 401 {
                    resp.header("WWW-Authenticate")
                } else {
                    resp.header("Proxy-Authenticate")
                };
                let ch = hdr.and_then(|h| DigestChallenge::parse(h).ok());
                let stale = hdr.is_some_and(|h| h.to_ascii_lowercase().contains("stale=true"));
                if let Some(ch) = ch {
                    if f.auth_tries < 2 || stale {
                        f.auth_tries += 1;
                        f.challenge = Some((ch, code == 407));
                        f.nc = 0;
                        let id2 = id.to_string();
                        let exp = if unreg { Some(0) } else { None };
                        self.send_register(&id2, reg_id, exp);
                        return;
                    }
                }
                f.state = RegState::Error("Wrong username or password".into());
                f.retry_at = Some(Instant::now() + Duration::from_secs(60));
                f.auth_tries = 0;
            }
            423 => {
                let min = resp
                    .header("Min-Expires")
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(3600);
                a.cfg.register_refresh = min;
                let id2 = id.to_string();
                self.send_register(&id2, reg_id, None);
                return;
            }
            _ => {
                if unreg {
                    if f.state != RegState::Standby {
                        f.state = RegState::Off;
                    }
                } else {
                    f.state = RegState::Error(format!("{} {}", code, resp.reason()));
                    f.retry_at = Some(
                        Instant::now() + Duration::from_secs(if code == 408 { 20 } else { 60 }),
                    );
                }
            }
        }
        self.publish_accounts();
    }

    /// RFC 5626 §4.2.1: a server without Outbound keeps every Contact as a separate
    /// binding and would fork calls to all of them, so hold only the first flow's.
    fn release_redundant_flows(&mut self, id: &str) {
        let Some(a) = self.accs.get_mut(id) else {
            return;
        };
        let mut plain = a
            .flows
            .iter_mut()
            .filter(|f| f.state == RegState::Registered && !f.outbound_confirmed);
        let Some(keep) = plain.next() else {
            return;
        };
        let kept = (keep.contact_addr, keep.proto);
        let mut remove = Vec::new();
        for f in plain {
            f.state = RegState::Standby;
            f.refresh_at = None;
            // An identical Contact is one binding; removing it would remove the keeper's.
            if (f.contact_addr, f.proto) != kept {
                remove.push(f.reg_id);
            }
        }
        for reg_id in remove {
            self.send_register(id, reg_id, Some(0));
        }
    }

    // ---------------------------------------------------------------- transactions

    /// Send a request in a new client transaction.
    pub(crate) fn send_request(
        &mut self,
        req: SipMsg,
        branch: String,
        flow: Flow,
        dest: SocketAddr,
        owner: TxnOwner,
    ) {
        let bytes = req.to_bytes();
        self.tr.send(flow, dest, &bytes);
        if req.method() == "ACK" {
            return;
        }
        let now = Instant::now();
        self.ctx.insert(
            branch,
            ClientTxn {
                req,
                bytes,
                flow,
                dest,
                reliable: flow != Flow::Udp,
                started: now,
                next_retx: now + T1,
                interval: T1,
                provisional: false,
                owner,
                auth_tries: 0,
            },
        );
    }

    /// Send a response and remember it for retransmitted requests.
    pub(crate) fn respond(&mut self, req: &SipMsg, resp: SipMsg, flow: Flow, from: SocketAddr) {
        let bytes = resp.to_bytes();
        let dest = response_dest(req, flow, from);
        self.tr.send(flow, dest, &bytes);
        let key = (req.branch().unwrap_or_default(), req.method().to_string());
        let is_invite_final = req.method() == "INVITE" && resp.code() >= 200;
        let reliable = flow != Flow::Udp;
        let e = self.stx.entry(key).or_insert(ServerTxn {
            last: None,
            flow,
            dest,
            expires: Instant::now() + TXN_TIMEOUT,
            retx: None,
            call_id: req.call_id().to_string(),
            cseq: req.cseq().0,
        });
        e.last = Some(bytes);
        e.expires = Instant::now() + TXN_TIMEOUT;
        if is_invite_final && !reliable {
            e.retx = Some((Instant::now() + T1, T1));
        }
    }

    fn transport_event(&mut self, ev: TransportEvent) {
        match ev {
            TransportEvent::Pong(id) => {
                for a in self.accs.values_mut() {
                    for f in &mut a.flows {
                        if f.flow == Flow::Stream(id) {
                            f.pong_deadline = None;
                            f.failures = 0;
                        }
                    }
                }
            }
            TransportEvent::Closed(id) => {
                self.tr.closed(id);
                let affected: Vec<(String, u32)> = self
                    .accs
                    .iter()
                    .flat_map(|(k, a)| {
                        a.flows
                            .iter()
                            .filter(|f| f.flow == Flow::Stream(id))
                            .map(|f| (k.clone(), f.reg_id))
                    })
                    .collect();
                for (k, reg_id) in affected {
                    self.fail_flow(&k, reg_id, "Connection lost", 5);
                }
            }
            TransportEvent::Message { data, from, flow } => {
                if let Flow::Stream(id) = flow {
                    for a in self.accs.values_mut() {
                        for f in &mut a.flows {
                            if f.flow == Flow::Stream(id) {
                                f.pong_deadline = None;
                            }
                        }
                    }
                }
                if stun::is_stun(&data) {
                    if let Some((txid, mapped)) = stun::parse_response(&data) {
                        if txid == self.stun_txid {
                            if self.public_ip != Some(mapped.ip()) {
                                tracing::info!("STUN: public address {mapped}");
                            }
                            self.public_ip = Some(mapped.ip());
                        }
                    }
                    return;
                }
                crate::debug::sip("in", self.tr.flow_name(flow), from, &data);
                let Some(m) = SipMsg::parse(&data) else {
                    tracing::debug!("unparseable datagram from {from}");
                    return;
                };
                if tracing::enabled!(tracing::Level::DEBUG) {
                    tracing::debug!(
                        "RECV {:?} <- {from}\n{}",
                        flow,
                        String::from_utf8_lossy(&data)
                    );
                }
                if m.is_request() {
                    self.on_request(m, flow, from);
                } else {
                    self.on_response(m);
                }
            }
        }
    }

    fn on_response(&mut self, resp: SipMsg) {
        let Some(branch) = resp.branch() else { return };
        let (_, method) = resp.cseq();
        let code = resp.code();
        let Some(txn) = self.ctx.get_mut(&branch) else {
            // Retransmitted 2xx to INVITE after the transaction ended: re-ACK.
            if method == "INVITE" && (200..300).contains(&code) {
                self.on_stray_invite_2xx(&resp);
            }
            return;
        };
        if txn.req.method() != method && !(method == "INVITE" && txn.req.method() == "INVITE") {
            return;
        }
        if code < 200 {
            txn.provisional = true;
            if txn.req.method() == "INVITE" {
                // Stop retransmitting INVITE; keep the timeout long (ringing can take a while).
                txn.next_retx = Instant::now() + Duration::from_secs(3600);
                txn.started = Instant::now() + Duration::from_secs(150);
            } else {
                txn.interval = T2;
            }
            let owner = txn.owner.clone();
            let req = txn.req.clone();
            if let TxnOwner::Call(id) = owner {
                self.call_response(id, &req, &resp);
            }
            return;
        }
        let txn = self.ctx.remove(&branch).unwrap();
        // Digest challenge for anything but REGISTER (handled with account state).
        if (code == 401 || code == 407)
            && !matches!(txn.owner, TxnOwner::Register { .. })
            && txn.auth_tries < 2
            && self.retry_with_auth(&txn, &resp)
        {
            return;
        }
        match txn.owner.clone() {
            TxnOwner::Register { acc, reg_id } => {
                self.on_register_response(&acc, reg_id, &txn.req, &resp)
            }
            TxnOwner::Call(id) => self.call_response(id, &txn.req, &resp),
        }
    }

    /// Re-send a request with credentials after 401/407. Returns false if we cannot.
    fn retry_with_auth(&mut self, txn: &ClientTxn, resp: &SipMsg) -> bool {
        let (acc_id, call_reg_id) = match &txn.owner {
            TxnOwner::Call(id) => match self.calls.get(id) {
                Some(c) => (c.acc.clone(), c.flow_reg_id),
                None => return false,
            },
            _ => return false,
        };
        let Some(acc) = self.accs.get_mut(&acc_id) else {
            return false;
        };
        let proxy = resp.code() == 407;
        let hdr = if proxy {
            resp.header("Proxy-Authenticate")
        } else {
            resp.header("WWW-Authenticate")
        };
        let Some(ch) = hdr.and_then(|h| DigestChallenge::parse(h).ok()) else {
            return false;
        };
        let user = acc.auth_user();
        let pass = acc.cfg.password.clone();
        let target_idx = call_reg_id
            .and_then(|rid| acc.flows.iter().position(|f| f.reg_id == rid))
            .unwrap_or(0);
        if let Some(f) = acc.flows.get_mut(target_idx) {
            f.challenge = Some((ch.clone(), proxy));
            f.nc = 1;
        }
        let mut req = txn.req.clone();
        let method = req.method().to_string();
        let uri = req.uri().to_string();
        let Some(h) = digest(&ch, &user, &pass, &method, &uri, 1) else {
            return false;
        };
        // ACK the challenge first for INVITE.
        if method == "INVITE" {
            let ack = call::ack_for_failure(&txn.req, resp);
            self.tr.send(txn.flow, txn.dest, &ack.to_bytes());
        }
        req.remove("Authorization");
        req.remove("Proxy-Authorization");
        req.add(
            if proxy {
                "Proxy-Authorization"
            } else {
                "Authorization"
            },
            h,
        );
        let branch = new_branch();
        // New Via branch and CSeq.
        let via = req.header("Via").unwrap_or("").to_string();
        let new_via = replace_branch(&via, &branch);
        let mut hs = Vec::new();
        let mut first_via = true;
        for (n, v) in req.headers.drain(..) {
            if n.eq_ignore_ascii_case("Via") && first_via {
                first_via = false;
                hs.push((n, new_via.clone()));
            } else {
                hs.push((n, v));
            }
        }
        req.headers = hs;
        let next_cseq = if let TxnOwner::Call(id) = &txn.owner {
            let c = self.calls.get_mut(id).unwrap();
            c.local_cseq += 1;
            if method == "INVITE" {
                c.invite_branch = branch.clone();
                c.invite_cseq = c.local_cseq;
            }
            c.local_cseq
        } else {
            req.cseq().0 + 1
        };
        req.set("CSeq", format!("{next_cseq} {method}"));
        let mut t = ClientTxn {
            bytes: Vec::new(),
            req: req.clone(),
            flow: txn.flow,
            dest: txn.dest,
            reliable: txn.reliable,
            started: Instant::now(),
            next_retx: Instant::now() + T1,
            interval: T1,
            provisional: false,
            owner: txn.owner.clone(),
            auth_tries: txn.auth_tries + 1,
        };
        t.bytes = req.to_bytes();
        if let TxnOwner::Call(id) = &txn.owner {
            if method == "INVITE" {
                if let Some(c) = self.calls.get_mut(id) {
                    c.invite = Some(req.clone());
                }
            }
        }
        self.tr.send(t.flow, t.dest, &t.bytes);
        self.ctx.insert(branch, t);
        true
    }

    fn on_request(&mut self, req: SipMsg, flow: Flow, from: SocketAddr) {
        let method = req.method().to_string();
        // Retransmission of a request we already answered.
        if method != "ACK" {
            let key = (req.branch().unwrap_or_default(), method.clone());
            if let Some(t) = self.stx.get(&key) {
                if let Some(last) = &t.last {
                    self.tr.send(t.flow, t.dest, last);
                }
                return;
            }
        }
        match method.as_str() {
            "ACK" => {
                let cid = req.call_id().to_string();
                let cseq = req.cseq().0;
                for t in self.stx.values_mut() {
                    if t.call_id == cid && t.cseq == cseq {
                        t.retx = None;
                    }
                }
                self.call_ack(&req);
            }
            "INVITE" => self.on_invite(req, flow, from),
            "CANCEL" => self.on_cancel(req, flow, from),
            "BYE" | "INFO" | "NOTIFY" | "REFER" | "UPDATE" | "PRACK" => {
                self.in_dialog_request(req, flow, from)
            }
            "OPTIONS" => {
                if req.to_tag().is_some() {
                    self.in_dialog_request(req, flow, from);
                } else {
                    let mut r = req.make_response(200, "OK", Some(&random_token(8)));
                    r.add("Allow", ALLOW);
                    r.add("Accept", "application/sdp");
                    r.add("Supported", "replaces");
                    r.add("User-Agent", self.user_agent.clone());
                    self.respond(&req, r, flow, from);
                }
            }
            "MESSAGE" | "SUBSCRIBE" | "PUBLISH" => {
                let mut r = req.make_response(405, "Method Not Allowed", Some(&random_token(8)));
                r.add("Allow", ALLOW);
                self.respond(&req, r, flow, from);
            }
            _ => {
                let mut r = req.make_response(501, "Not Implemented", Some(&random_token(8)));
                r.add("Allow", ALLOW);
                self.respond(&req, r, flow, from);
            }
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        // Client transactions: retransmit / time out.
        let mut timed_out = Vec::new();
        for (b, t) in self.ctx.iter_mut() {
            if now.saturating_duration_since(t.started) > self.timing.txn_timeout {
                timed_out.push(b.clone());
                continue;
            }
            if !t.reliable && now >= t.next_retx {
                self.tr.send(t.flow, t.dest, &t.bytes);
                let cap = if t.req.method() == "INVITE" {
                    Duration::from_secs(3600)
                } else {
                    T2
                };
                t.interval = (t.interval * 2).min(cap);
                t.next_retx = now + t.interval;
            }
        }
        for b in timed_out {
            let t = self.ctx.remove(&b).unwrap();
            let fake = t.req.make_response(408, "Request Timeout", None);
            match t.owner.clone() {
                TxnOwner::Register { acc, reg_id } => {
                    self.on_register_response(&acc, reg_id, &t.req, &fake)
                }
                TxnOwner::Call(id) => self.call_response(id, &t.req, &fake),
            }
        }
        // Server transactions: retransmit INVITE finals until ACK; expire.
        self.stx.retain(|_, t| t.expires > now);
        for t in self.stx.values_mut() {
            if let Some((at, iv)) = t.retx {
                if now >= at {
                    if let Some(b) = &t.last {
                        self.tr.send(t.flow, t.dest, b);
                    }
                    let iv2 = (iv * 2).min(T2);
                    t.retx = Some((now + iv2, iv2));
                }
            }
        }
        // Per-flow registration refresh / retries / keep-alive / CRLF pong timeout.
        let flow_keys: Vec<(String, u32)> = self
            .accs
            .iter()
            .filter(|(_, a)| !a.local_only)
            .flat_map(|(id, a)| a.flows.iter().map(|f| (id.clone(), f.reg_id)))
            .collect();
        for (id, reg_id) in flow_keys {
            let Some(a) = self.accs.get(&id) else {
                continue;
            };
            let cfg_keep_alive = a.cfg.keep_alive;
            let Some(f) = a.flow(reg_id) else {
                continue;
            };
            if f.pong_deadline.is_some_and(|d| now >= d) {
                self.fail_flow(&id, reg_id, "Keep-alive timeout", 5);
                continue;
            }
            if f.refresh_at.is_some_and(|t| now >= t) && f.register_txn.is_none() {
                self.register_flow(&id, reg_id);
                continue;
            }
            if f.retry_at.is_some_and(|t| now >= t) {
                let open_ready = f.ready()
                    && (f.flow == Flow::Udp
                        || matches!(f.flow, Flow::Stream(s) if self.tr.is_open(s)));
                let f = self.accs.get_mut(&id).unwrap().flow_mut(reg_id).unwrap();
                f.retry_at = None;
                f.challenge = None;
                if open_ready {
                    self.register_flow(&id, reg_id);
                } else {
                    let g: u64 = rand::random();
                    f.generation = g;
                    self.start_resolve(&id, reg_id, g);
                }
                continue;
            }
            let pong_timeout = self.timing.pong_timeout;
            let f = self.accs.get_mut(&id).unwrap().flow_mut(reg_id).unwrap();
            if f.state == RegState::Registered && now >= f.keepalive_at {
                if let Some(delay) = next_keepalive_delay(f, cfg_keep_alive) {
                    f.keepalive_at = now + delay;
                    if let Some(d) = f.dest {
                        let flow = f.flow;
                        let expect_pong = f.outbound_confirmed && flow != Flow::Udp;
                        if expect_pong && f.pong_deadline.is_none() {
                            f.pong_deadline = Some(now + pong_timeout);
                        }
                        self.tr.send(flow, d, b"\r\n\r\n");
                    }
                }
            }
        }
        if self.stun_server.is_some()
            && now - self.stun_at
                > Duration::from_secs(if self.public_ip.is_some() { 300 } else { 10 })
        {
            self.send_stun();
        }
        self.call_tick(now);
        self.publish_accounts();
    }

    async fn shutdown(&mut self) {
        let ids: Vec<_> = self.calls.keys().copied().collect();
        for id in ids {
            self.hangup(id);
        }
        let accs: Vec<String> = self.accs.keys().cloned().collect();
        for id in accs {
            self.unregister(&id);
        }
        // Give BYE/un-REGISTER a moment to leave (and be retransmitted once).
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if self.ctx.is_empty() {
                break;
            }
            self.tick();
        }
    }
}

pub(crate) fn digest(
    ch: &DigestChallenge,
    user: &str,
    pass: &str,
    method: &str,
    uri: &str,
    nc: u32,
) -> Option<String> {
    let creds = DigestCredentials::new(user, pass);
    DigestResponse::from_challenge(ch, &creds, method, uri, None, Some(nc.max(1)))
        .ok()
        .map(|r| r.to_header_value())
}

/// Extract `host[:port]` from a SIP server/proxy setting (stripping `<...>`, `sip:` /
/// `sips:`, and `;...` / `?` URI tails). Returns `Some(Proto::Tls)` when the scheme is
/// `sips:`.
pub(crate) fn strip_sip_host(raw: &str) -> (&str, Option<Proto>) {
    let s = raw.trim();
    let s = s.strip_prefix('<').unwrap_or(s);
    let s = s.split('>').next().unwrap_or(s).trim();
    let (rest, implied) = if s.len() >= 5 && s[..5].eq_ignore_ascii_case("sips:") {
        (&s[5..], Some(Proto::Tls))
    } else if s.len() >= 4 && s[..4].eq_ignore_ascii_case("sip:") {
        (&s[4..], None)
    } else {
        (s, None)
    };
    let host_port = rest.split([';', '?']).next().unwrap_or("").trim();
    (host_port, implied)
}

fn reg_state_label(state: &RegState) -> (String, String) {
    match state {
        RegState::Off => ("off".into(), "Not registered".into()),
        RegState::Resolving => ("registering".into(), "Looking up server…".into()),
        RegState::Registering => ("registering".into(), "Registering…".into()),
        RegState::Registered => ("registered".into(), "Online".into()),
        RegState::Standby => ("off".into(), "Standby: server lacks Outbound".into()),
        RegState::Error(e) => ("error".into(), e.clone()),
    }
}

/// Upper bound (seconds) of the wait before reconnecting a flow (RFC 5626 §4.5); the
/// actual wait is 50–100% of it. The base is longer while another flow still works.
fn backoff_window_secs(failures: u32, has_other_registered: bool) -> u64 {
    let base: u64 = if has_other_registered { 90 } else { 30 };
    base.saturating_mul(1 << failures.min(16)).min(1800)
}

/// Next keep-alive delay for `f`. When RFC 5626 outbound is confirmed, randomizes between
/// 80% and 100% of `Flow-Timer` (defaulting to 120s on TCP/TLS per RFC 5626 §4.4.1 and 29s
/// on UDP per §4.4.2). Otherwise falls back to `cfg_keep_alive`.
pub(crate) fn next_keepalive_delay(f: &RegFlow, cfg_keep_alive: u32) -> Option<Duration> {
    if f.outbound_confirmed {
        let base_secs = f
            .flow_timer
            .unwrap_or(if f.proto == Proto::Udp { 29 } else { 120 }) as u64;
        let base_ms = base_secs.max(1) * 1000;
        let min_ms = (base_ms * 80 / 100).max(100);
        use rand::Rng;
        let ms = if min_ms < base_ms {
            rand::thread_rng().gen_range(min_ms..=base_ms)
        } else {
            base_ms
        };
        return Some(Duration::from_millis(ms));
    }
    if cfg_keep_alive > 0 {
        Some(Duration::from_secs(cfg_keep_alive as u64))
    } else {
        None
    }
}

pub(crate) fn route_for_proxy(proxy: &str, proto: Proto, outbound: bool) -> String {
    let (host, implied) = strip_sip_host(proxy);
    let ob = if outbound { ";ob" } else { "" };
    if implied == Some(Proto::Tls) && proto == Proto::Tls {
        format!("<sips:{host};lr{ob}>")
    } else {
        format!("<sip:{}{};lr{ob}>", host, proto.uri_param())
    }
}

pub(crate) fn replace_branch(via: &str, branch: &str) -> String {
    let mut parts: Vec<String> = via.split(';').map(|s| s.to_string()).collect();
    for p in parts.iter_mut().skip(1) {
        if p.trim().to_ascii_lowercase().starts_with("branch=") {
            *p = format!("branch={branch}");
        }
    }
    parts.join(";")
}

/// Where to send a response (RFC 3261 18.2.2 + RFC 3581 rport).
fn response_dest(req: &SipMsg, flow: Flow, from: SocketAddr) -> SocketAddr {
    if flow != Flow::Udp {
        return from;
    }
    let Some(via) = req.header("Via") else {
        return from;
    };
    if param(via, "rport").is_some() || via.contains(";rport") {
        return from;
    }
    // Otherwise sent-by host:port, falling back to the source.
    let sent_by = via
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("");
    let (h, p) = transport::split_host_port(sent_by);
    match h.parse::<IpAddr>() {
        Ok(ip) => SocketAddr::new(
            param(via, "received")
                .and_then(|r| r.parse().ok())
                .unwrap_or(ip),
            p.unwrap_or(5060),
        ),
        Err(_) => from,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_sip_host_and_route_for_proxy() {
        assert_eq!(
            strip_sip_host("sips:proxy.example.com:5061"),
            ("proxy.example.com:5061", Some(Proto::Tls))
        );
        assert_eq!(
            strip_sip_host("<sips:proxy.example.com:5061;lr>"),
            ("proxy.example.com:5061", Some(Proto::Tls))
        );
        assert_eq!(
            strip_sip_host("SIPS:[::1]:5061;transport=tls"),
            ("[::1]:5061", Some(Proto::Tls))
        );
        assert_eq!(
            strip_sip_host("<sip:pbx.local:5060;lr>"),
            ("pbx.local:5060", None)
        );
        assert_eq!(strip_sip_host("127.0.0.1:5061"), ("127.0.0.1:5061", None));

        assert_eq!(
            route_for_proxy("sips:proxy.example.com:5061", Proto::Tls, false),
            "<sips:proxy.example.com:5061;lr>"
        );
        assert_eq!(
            route_for_proxy("<sips:proxy.example.com:5061;lr>", Proto::Tls, true),
            "<sips:proxy.example.com:5061;lr;ob>"
        );
        assert_eq!(
            route_for_proxy("sip:proxy.example.com:5061", Proto::Tls, false),
            "<sip:proxy.example.com:5061;transport=tls;lr>"
        );
        assert_eq!(
            route_for_proxy("sip:proxy.example.com:5061", Proto::Tls, true),
            "<sip:proxy.example.com:5061;transport=tls;lr;ob>"
        );
        assert_eq!(
            route_for_proxy("proxy.example.com:5060", Proto::Udp, false),
            "<sip:proxy.example.com:5060;lr>"
        );
        assert_eq!(
            route_for_proxy("proxy.example.com:5060", Proto::Udp, true),
            "<sip:proxy.example.com:5060;lr;ob>"
        );
    }

    #[test]
    fn register_vs_dialog_contact_strict_rfc5626() {
        let mut flow = RegFlow::new(1, "sips:edge1.ex.test:5061".into(), Proto::Tls, 15);
        flow.contact_addr = Some("127.0.0.1:41234".parse().unwrap());
        flow.proto = Proto::Tls;
        let acc = Acc {
            cfg: Account {
                username: "1001".into(),
                server: "ex.test".into(),
                ..Account::default()
            },
            outbound: true,
            path: true,
            instance_id: "urn:uuid:11111111-2222-4333-8444-555555555555".into(),
            flows: vec![flow],
            local_only: false,
        };
        let f = &acc.flows[0];
        let reg_c = acc.register_contact(f);
        assert_eq!(
            reg_c,
            "<sip:1001@127.0.0.1:41234;transport=tls>;+sip.instance=\"<urn:uuid:11111111-2222-4333-8444-555555555555>\";reg-id=1"
        );
        assert!(!msg::has_uri_param(&msg::parse_name_addr(&reg_c).uri, "ob"));

        let dlg_c = acc.dialog_contact(f);
        assert_eq!(dlg_c, "<sip:1001@127.0.0.1:41234;transport=tls;ob>");
        assert!(msg::has_uri_param(&msg::parse_name_addr(&dlg_c).uri, "ob"));
        assert_eq!(param(&dlg_c, "reg-id"), None);
    }

    #[test]
    fn keepalive_delay_and_backoff_bounds() {
        let mut f = RegFlow::new(1, String::new(), Proto::Tls, 15);
        assert_eq!(next_keepalive_delay(&f, 15), Some(Duration::from_secs(15)));
        assert_eq!(next_keepalive_delay(&f, 0), None);

        f.outbound_confirmed = true;
        f.flow_timer = Some(100);
        for _ in 0..20 {
            let d = next_keepalive_delay(&f, 0).unwrap();
            assert!(
                d >= Duration::from_secs(80) && d <= Duration::from_secs(100),
                "unexpected Flow-Timer delay {d:?}"
            );
        }

        // Default RFC 5626 §4.4.1 stream timer when Flow-Timer is omitted (96..=120s).
        f.flow_timer = None;
        let d = next_keepalive_delay(&f, 0).unwrap();
        assert!(d >= Duration::from_secs(96) && d <= Duration::from_secs(120));

        // Exponential backoff progression capped at 1800s.
        assert_eq!(backoff_window_secs(0, false), 30);
        assert_eq!(backoff_window_secs(0, true), 90);
        assert_eq!(backoff_window_secs(2, false), 120);
        assert_eq!(backoff_window_secs(1000, true), 1800);
    }
}
