//! Settings and accounts, stored in `~/.config/megasip/settings.json`.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    /// What the UI shows ("Telnyx - Tim McQueen").
    pub label: String,
    /// What the command line uses (`megasip -a telnyx-tim`): letters, digits, - _ . @
    pub short_name: String,
    pub enabled: bool,
    pub server: String,
    pub proxy: String,
    /// Enable RFC 5626 SIP Outbound (`Supported: outbound`, `+sip.instance`, `reg-id`, `;ob`,
    /// `Flow-Timer` keepalives, and multi-flow failover). Also auto-enables RFC 3327 `Path`.
    pub outbound: bool,
    /// Ordered list of outbound proxy URIs for RFC 5626 multi-flow registration (one `reg-id`
    /// flow per entry). When empty, falls back to `proxy` (or direct to `server`).
    pub outbound_proxies: Vec<String>,
    /// Persistent UA instance URN for RFC 5626 `+sip.instance` (e.g. `urn:uuid:...`).
    /// Auto-generated and persisted when `outbound` is enabled and this field is empty.
    pub instance_id: String,
    /// Advertise RFC 3327 `Supported: path` on `REGISTER` (auto-enabled when `outbound` is true).
    pub path: bool,
    pub username: String,
    pub domain: String,
    pub auth_id: String,
    pub password: String,
    pub display_name: String,
    pub voicemail_number: String,
    pub dialing_prefix: String,
    /// "" | "privacy" (Privacy: id) — MicroSIP's "Hide Caller ID".
    pub hide_cid: bool,
    /// "auto" | "udp" | "tcp" | "tls"
    pub transport: String,
    /// "off" | "optional" | "mandatory"
    pub srtp: String,
    /// Optional PEM file of extra root CA certificate(s) for SIP over TLS (overrides
    /// `Settings.tls_ca` when non-empty).
    pub tls_ca: String,
    /// Trust only the custom TLS CA certificate(s) (exclude built-in `webpki-roots`).
    pub tls_ca_only: bool,
    pub public_addr: String,
    pub register_refresh: u32,
    pub keep_alive: u32,
    pub allow_rewrite: bool,
    pub disable_session_timer: bool,
    /// The taskbar and tray icon while this account is active: "" (MegaSIP's own) or a
    /// glyph from `accounticon::GLYPHS`.
    pub icon: String,
    /// The icon's colour, "#rrggbb" ("" for the default).
    pub icon_color: String,
}

impl Default for Account {
    fn default() -> Self {
        Account {
            id: String::new(),
            label: String::new(),
            short_name: String::new(),
            enabled: true,
            server: String::new(),
            proxy: String::new(),
            outbound: false,
            outbound_proxies: Vec::new(),
            instance_id: String::new(),
            path: false,
            username: String::new(),
            domain: String::new(),
            auth_id: String::new(),
            password: String::new(),
            display_name: String::new(),
            voicemail_number: String::new(),
            dialing_prefix: String::new(),
            hide_cid: false,
            transport: "auto".into(),
            srtp: "off".into(),
            tls_ca: String::new(),
            tls_ca_only: false,
            public_addr: String::new(),
            register_refresh: 300,
            keep_alive: 15,
            allow_rewrite: true,
            disable_session_timer: false,
            icon: String::new(),
            icon_color: String::new(),
        }
    }
}

impl Account {
    /// Domain used in our AOR / From: explicit domain, else the server host.
    pub fn sip_domain(&self) -> String {
        if !self.domain.trim().is_empty() {
            self.domain.trim().to_string()
        } else {
            self.server.trim().to_string()
        }
    }

    pub fn title(&self) -> String {
        if !self.label.trim().is_empty() {
            self.label.trim().to_string()
        } else if !self.username.is_empty() {
            format!("{}@{}", self.username, self.sip_domain())
        } else {
            "New account".to_string()
        }
    }

    /// Effective custom TLS CA PEM path for this account:
    /// CLI `--tls-ca` > account `tlsCa` > global `Settings.tlsCa`.
    pub fn effective_tls_ca<'a>(&'a self, settings: &'a Settings) -> Option<&'a str> {
        self.effective_tls_ca_with(settings, crate::TLS_CLI.get())
    }

    pub fn effective_tls_ca_with<'a>(
        &'a self,
        settings: &'a Settings,
        cli: Option<&'a crate::TlsCliOverrides>,
    ) -> Option<&'a str> {
        if let Some(p) = cli
            .and_then(|o| o.tls_ca.as_deref())
            .and_then(|p| p.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(p);
        }
        let acc_ca = self.tls_ca.trim();
        if !acc_ca.is_empty() {
            return Some(acc_ca);
        }
        let global_ca = settings.tls_ca.trim();
        if !global_ca.is_empty() {
            return Some(global_ca);
        }
        None
    }

    /// Whether built-in `webpki-roots` should be excluded for this account:
    /// CLI `--tls-ca-only` || account `tlsCaOnly` || global `Settings.tlsCaOnly`.
    pub fn effective_tls_ca_only(&self, settings: &Settings) -> bool {
        self.effective_tls_ca_only_with(settings, crate::TLS_CLI.get())
    }

    pub fn effective_tls_ca_only_with(
        &self,
        settings: &Settings,
        cli: Option<&crate::TlsCliOverrides>,
    ) -> bool {
        cli.is_some_and(|o| o.tls_ca_only) || self.tls_ca_only || settings.tls_ca_only
    }

    /// Whether RFC 5626 Outbound is enabled for this account.
    pub fn effective_outbound(&self) -> bool {
        self.effective_outbound_with(crate::SIP_CLI.get())
    }

    pub fn effective_outbound_with(&self, cli: Option<&crate::SipCliOverrides>) -> bool {
        let cli = self.own(cli);
        cli.is_some_and(|o| o.outbound || !o.outbound_proxies.is_empty()) || self.outbound
    }

    /// Whether RFC 3327 `Path` (`Supported: path`) is enabled for this account.
    /// Auto-enabled whenever Outbound is enabled, and also available standalone.
    pub fn effective_path(&self) -> bool {
        self.effective_path_with(crate::SIP_CLI.get())
    }

    pub fn effective_path_with(&self, cli: Option<&crate::SipCliOverrides>) -> bool {
        self.effective_outbound_with(cli) || self.own(cli).is_some_and(|o| o.path) || self.path
    }

    /// The command-line overrides, if they are for this account.
    fn own<'a>(
        &self,
        cli: Option<&'a crate::SipCliOverrides>,
    ) -> Option<&'a crate::SipCliOverrides> {
        cli.filter(|o| o.account == self.id)
    }

    /// Ordered outbound proxy list for this account (one flow per entry).
    /// `outboundProxies` only counts when Outbound is on.
    /// Returns `[""]` when no proxy is configured (direct-to-server single flow).
    pub fn effective_proxies(&self) -> Vec<String> {
        self.effective_proxies_with(crate::SIP_CLI.get())
    }

    pub fn effective_proxies_with(&self, cli: Option<&crate::SipCliOverrides>) -> Vec<String> {
        let outbound = self.effective_outbound_with(cli);
        if let Some(list) = self.own(cli).filter(|o| !o.outbound_proxies.is_empty()) {
            let cleaned: Vec<String> = list
                .outbound_proxies
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
        let configured: Vec<String> = self
            .outbound_proxies
            .iter()
            .filter(|_| outbound)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if !configured.is_empty() {
            return configured;
        }
        let p = self.proxy.trim();
        if !p.is_empty() {
            return vec![p.to_string()];
        }
        vec![String::new()]
    }

    /// Effective `+sip.instance` URN for this account (CLI `--sip-instance` > account `instanceId`).
    pub fn effective_instance_id(&self) -> String {
        self.effective_instance_id_with(crate::SIP_CLI.get())
    }

    pub fn effective_instance_id_with(&self, cli: Option<&crate::SipCliOverrides>) -> String {
        if let Some(inst) = self
            .own(cli)
            .and_then(|o| o.sip_instance.as_deref())
            .map(normalize_instance_id)
            .filter(|s| !s.is_empty())
        {
            return inst;
        }
        normalize_instance_id(&self.instance_id)
    }
}

/// Normalize a `+sip.instance` value by stripping surrounding whitespace, quotes, and `<...>`.
pub fn normalize_instance_id(raw: &str) -> String {
    let s = raw.trim().trim_matches('"').trim();
    let s = s.strip_prefix('<').unwrap_or(s);
    let s = s.strip_suffix('>').unwrap_or(s);
    s.trim().to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub accounts: Vec<Account>,
    /// Account used for outgoing calls.
    pub default_account: String,

    // Audio
    pub speaker_device: String,
    pub microphone_device: String,
    pub ring_device: String,
    pub ringtone: String,
    pub ring_volume: u32,
    pub speaker_volume: u32,
    pub mic_volume: u32,
    pub echo_cancellation: bool,
    /// Enabled codecs in priority order: "opus", "g722", "pcmu", "pcma".
    pub codecs: Vec<String>,
    pub local_dtmf: bool,

    // Calls
    /// "off" | "all" | "header" (answer when the server sends Call-Info answer-after / Alert-Info auto)
    pub auto_answer: String,
    pub auto_answer_delay: u32,
    pub dnd: bool,
    /// "off" | "always" | "busy" | "noanswer"
    pub forwarding: String,
    pub forwarding_number: String,
    pub forwarding_delay: u32,
    pub deny_incoming: String,
    pub call_waiting: bool,
    pub single_call_mode: bool,
    /// "auto" | "rfc2833" | "info" | "inband"
    pub dtmf_method: String,
    pub auto_hangup_secs: u32,

    // Network
    pub source_port: u16,
    pub rtp_port_min: u16,
    pub rtp_port_max: u16,
    pub stun: String,
    pub rport: bool,
    pub dns_srv: bool,
    pub user_agent: String,
    /// Optional PEM file of extra root CA certificate(s) for SIP over TLS.
    pub tls_ca: String,
    /// Trust only the custom TLS CA certificate(s) (exclude built-in `webpki-roots`).
    pub tls_ca_only: bool,

    // Application
    pub start_minimized: bool,
    pub bring_to_front: bool,
    /// Ask GitHub for a newer release when a window starts (it only tells, never installs).
    pub check_for_updates: bool,
    /// Set when the wallet couldn't be read or written (shown in Preferences); not saved.
    #[serde(skip_serializing, skip_deserializing)]
    pub secret_error: String,
    /// Old single switch; migrated to the log_* fields on load.
    #[serde(skip_serializing)]
    pub enable_log: bool,
    /// "off" | "error" | "warn" | "info" | "debug" (debug = every SIP message)
    pub log_sip_level: String,
    pub log_audio_level: String,
    pub log_to_files: bool,
    pub log_to_venator: bool,
    /// host:port of the Venator app (default 127.0.0.1:8362)
    pub venator_host: String,
    pub always_on_top: bool,
    pub last_number: String,

    // Agents
    /// Speech recognition for agents' gather_speech: the engine ("whisper"; "parakeet"
    /// is reserved for later) and the model's id from `speech::models::CATALOG`.
    pub speech_engine: String,
    pub speech_model: String,
    /// Load the speech model as soon as an agent connects, so the first gather_speech
    /// isn't slow. Off, it loads when the first call connects.
    pub speech_preload: bool,
    /// The prompt library for fingerprint matching (wait_for_prompt, identify_prompt): a
    /// folder of an IVR's prompt recordings. "" is MegaSIP's own folder
    /// (`speech::prompts::default_dir`), where save_prompt puts prompts.
    pub prompt_library: String,
    /// Mute the microphone when an agent joins this window's session (the agent or the
    /// user can unmute it again).
    pub agent_mute_on_join: bool,
    /// Play a sound when an agent joins or leaves.
    pub agent_sounds: bool,
    /// Sound files for those (WAV, Ogg or MP3); "" plays the built-in chime.
    pub agent_join_sound: String,
    pub agent_leave_sound: String,
    /// Font size of the agent transcript, in points (0: the system's small font).
    pub agent_log_font_size: u32,
    /// Text to speech for agents' speak_text: the Kokoro model's id from
    /// `speech::models::CATALOG`, the voice ("af_heart") and speed (1.0 = normal).
    pub tts_model: String,
    pub tts_voice: String,
    pub tts_speed: f32,
    /// Load the voice model as soon as an agent connects.
    pub tts_preload: bool,
    /// The ONNX Runtime library to load; empty finds one (`onnx::candidates`).
    pub onnx_runtime: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            accounts: Vec::new(),
            default_account: String::new(),
            speaker_device: String::new(),
            microphone_device: String::new(),
            ring_device: String::new(),
            ringtone: String::new(),
            ring_volume: 100,
            speaker_volume: 100,
            mic_volume: 100,
            echo_cancellation: true,
            codecs: vec!["opus".into(), "g722".into(), "pcmu".into(), "pcma".into()],
            local_dtmf: true,
            auto_answer: "off".into(),
            auto_answer_delay: 0,
            dnd: false,
            forwarding: "off".into(),
            forwarding_number: String::new(),
            forwarding_delay: 20,
            deny_incoming: String::new(),
            call_waiting: true,
            single_call_mode: false,
            dtmf_method: "auto".into(),
            auto_hangup_secs: 0,
            source_port: 0,
            rtp_port_min: 10000,
            rtp_port_max: 20000,
            stun: String::new(),
            rport: true,
            dns_srv: true,
            user_agent: String::new(),
            tls_ca: String::new(),
            tls_ca_only: false,
            start_minimized: false,
            bring_to_front: true,
            check_for_updates: true,
            secret_error: String::new(),
            enable_log: false,
            log_sip_level: "info".into(),
            log_audio_level: "warn".into(),
            log_to_files: false,
            log_to_venator: false,
            venator_host: "127.0.0.1:8362".into(),
            always_on_top: false,
            last_number: String::new(),
            speech_engine: "whisper".into(),
            speech_model: crate::speech::models::DEFAULT_MODEL.into(),
            speech_preload: true,
            prompt_library: String::new(),
            agent_mute_on_join: true,
            agent_sounds: true,
            agent_join_sound: String::new(),
            agent_leave_sound: String::new(),
            agent_log_font_size: 0,
            tts_model: crate::speech::models::DEFAULT_TTS_MODEL.into(),
            tts_voice: crate::speech::tts::voices::DEFAULT_VOICE.into(),
            tts_speed: 1.0,
            tts_preload: true,
            onnx_runtime: String::new(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    if let Ok(d) = std::env::var("MEGASIP_CONFIG_DIR") {
        return PathBuf::from(d);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("megasip")
}

pub fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("MEGASIP_DATA_DIR") {
        return PathBuf::from(d);
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("megasip")
}

impl Settings {
    pub fn path() -> PathBuf {
        config_dir().join("settings.json")
    }

    /// settings.json as another window left it. A password the wallet couldn't give us
    /// this time (locked, busy) is taken from `known` rather than treated as removed.
    pub fn load_beside(known: &Settings) -> Settings {
        let mut s = Settings::load();
        s.normalize();
        for a in &mut s.accounts {
            if a.password.is_empty() {
                if let Some(k) = known.accounts.iter().find(|k| k.id == a.id) {
                    a.password = k.password.clone();
                }
            }
        }
        s
    }

    /// The enabled account a command line names: by short name (any case), else id.
    pub fn find_account(&self, name: &str) -> Option<&Account> {
        let name = name.trim();
        let usable = || {
            self.accounts
                .iter()
                .filter(|a| a.enabled && !a.server.trim().is_empty())
        };
        usable()
            .find(|a| a.short_name.eq_ignore_ascii_case(name))
            .or_else(|| usable().find(|a| a.id == name))
    }

    /// Checks before saving: every short name valid and used once.
    pub fn validate(&self) -> Result<(), String> {
        let mut seen: Vec<String> = Vec::new();
        for a in &self.accounts {
            if !valid_short_name(&a.short_name) {
                return Err(format!(
                    "{}: short name \"{}\" can only use letters, digits and - _ . @",
                    a.title(),
                    a.short_name
                ));
            }
            let lower = a.short_name.to_ascii_lowercase();
            if seen.contains(&lower) {
                return Err(format!(
                    "The short name \"{}\" is used by two accounts",
                    a.short_name
                ));
            }
            seen.push(lower);
        }
        Ok(())
    }

    /// What the engine of a window gets: only its active account is enabled.
    pub fn for_engine(&self, active: Option<&str>) -> Settings {
        let mut s = self.clone();
        for a in &mut s.accounts {
            a.enabled = a.enabled && Some(a.id.as_str()) == active;
        }
        s
    }

    pub fn load() -> Settings {
        let mut s: Settings = std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let needs_persist = s
            .accounts
            .iter()
            .any(|a| a.short_name.is_empty() || (a.outbound && a.instance_id.trim().is_empty()));
        s.normalize();
        if needs_persist {
            // Keep generated short names and +sip.instance IDs stable across restarts.
            let _ = s.write_file();
        }
        if !crate::secrets::disabled() {
            s.load_passwords();
        }
        s
    }

    /// Fill passwords from the wallet, moving any still in settings.json (older versions
    /// stored them there) into the wallet and out of the file.
    fn load_passwords(&mut self) {
        let mut migrated = false;
        let mut failed: Option<String> = None;
        for a in &mut self.accounts {
            if !a.password.is_empty() {
                match crate::secrets::store(&a.id, &a.title(), &a.password) {
                    Ok(()) => {
                        remember_stored(&a.id, &a.password);
                        migrated = true;
                    }
                    Err(e) => failed = Some(e),
                }
                continue;
            }
            match crate::secrets::load(&a.id) {
                Ok(Some(p)) => {
                    remember_stored(&a.id, &p);
                    a.password = p;
                }
                Ok(None) => {}
                Err(e) => failed = Some(e),
            }
        }
        if migrated && failed.is_none() {
            // Rewrite settings.json without the plaintext passwords.
            if let Err(e) = self.write_file() {
                tracing::error!("couldn't rewrite settings without passwords: {e}");
            } else {
                tracing::info!("moved SIP passwords from settings.json into the wallet");
            }
        }
        if let Some(e) = failed {
            tracing::error!("{e}");
            self.secret_error = e;
        }
    }

    pub fn normalize(&mut self) {
        if self.enable_log {
            self.enable_log = false;
            self.log_to_files = true;
            self.log_sip_level = "debug".into();
        }
        for a in &mut self.accounts {
            if a.id.is_empty() {
                a.id = crate::engine::msg::random_token(10);
            }
            if a.register_refresh == 0 {
                a.register_refresh = 300;
            }
            a.outbound_proxies = a
                .outbound_proxies
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            a.instance_id = normalize_instance_id(&a.instance_id);
            if a.outbound && a.instance_id.is_empty() {
                a.instance_id = crate::engine::msg::new_instance_urn();
            }
            if !crate::accounticon::is_glyph(&a.icon) {
                a.icon.clear();
            }
            a.icon_color = crate::accounticon::valid_color(&a.icon_color).unwrap_or_default();
        }
        // Accounts from before short names existed get one made from their name.
        for i in 0..self.accounts.len() {
            if !self.accounts[i].short_name.is_empty() {
                continue;
            }
            let a = &self.accounts[i];
            let src = if a.label.trim().is_empty() {
                a.username.clone()
            } else {
                a.label.clone()
            };
            let base = short_name_from(&src);
            let taken = |n: &str| {
                self.accounts
                    .iter()
                    .any(|o| o.short_name.eq_ignore_ascii_case(n))
            };
            let mut name = base.clone();
            let mut k = 2;
            while taken(&name) {
                name = format!("{base}-{k}");
                k += 1;
            }
            self.accounts[i].short_name = name;
        }
        if !self.accounts.iter().any(|a| a.id == self.default_account) {
            self.default_account = self
                .accounts
                .first()
                .map(|a| a.id.clone())
                .unwrap_or_default();
        }
        if self.rtp_port_min == 0 || self.rtp_port_max <= self.rtp_port_min {
            self.rtp_port_min = 10000;
            self.rtp_port_max = 20000;
        }
        self.codecs
            .retain(|c| matches!(c.as_str(), "opus" | "g722" | "pcmu" | "pcma"));
        if self.codecs.is_empty() {
            self.codecs = vec!["pcmu".into(), "pcma".into()];
        }
        if self.agent_log_font_size != 0 {
            self.agent_log_font_size = self.agent_log_font_size.clamp(6, 48);
        }
    }

    /// Save settings. Passwords go to the wallet; settings.json never contains them.
    /// If the wallet can't take a password, nothing is written and the error is returned.
    pub fn save(&self) -> Result<(), String> {
        if !crate::secrets::disabled() {
            for a in &self.accounts {
                if already_stored(&a.id, &a.password) {
                    continue;
                }
                crate::secrets::store(&a.id, &a.title(), &a.password)?;
                remember_stored(&a.id, &a.password);
            }
            let keep: Vec<String> = self.accounts.iter().map(|a| a.id.clone()).collect();
            if let Err(e) = crate::secrets::prune(&keep) {
                tracing::warn!("couldn't tidy old wallet entries: {e}");
            }
        }
        self.write_file()
            .map_err(|e| format!("Could not save settings: {e}"))
    }

    /// Save a `+sip.instance` for `account_id` if it has none, so that Outbound turned
    /// on from the command line survives restarts (RFC 5626 §4.1). Edits the file as
    /// JSON, leaving everything else (including passwords) as it is.
    pub fn persist_instance_id(account_id: &str) -> std::io::Result<String> {
        let text = std::fs::read_to_string(Self::path())?;
        let mut v: serde_json::Value = serde_json::from_str(&text)?;
        let account = v["accounts"]
            .as_array_mut()
            .and_then(|list| list.iter_mut().find(|a| a["id"] == account_id))
            .ok_or_else(|| std::io::Error::other("account has no id in settings.json"))?;
        let saved = normalize_instance_id(account["instanceId"].as_str().unwrap_or(""));
        if !saved.is_empty() {
            return Ok(saved);
        }
        let id = crate::engine::msg::new_instance_urn();
        account["instanceId"] = id.clone().into();
        Self::replace_file(&serde_json::to_string_pretty(&v)?)?;
        Ok(id)
    }

    fn write_file(&self) -> std::io::Result<()> {
        let mut on_disk = self.clone();
        if !crate::secrets::disabled() {
            for a in &mut on_disk.accounts {
                a.password.clear();
            }
        }
        Self::replace_file(&serde_json::to_string_pretty(&on_disk).unwrap_or_default())
    }

    /// Atomically replace settings.json with `text`.
    fn replace_file(text: &str) -> std::io::Result<()> {
        let dir = config_dir();
        std::fs::create_dir_all(&dir)?;
        let tmp = dir.join("settings.json.tmp");
        let _ = std::fs::remove_file(&tmp);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // Owner-only from the moment it exists.
            opts.mode(0o600);
        }
        {
            use std::io::Write;
            let mut f = opts.open(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
        }
        std::fs::rename(tmp, Self::path())
    }
}

/// Passwords known to be in the wallet already (so routine saves don't rewrite them).
static STORED: std::sync::Mutex<Option<std::collections::HashMap<String, String>>> =
    std::sync::Mutex::new(None);

fn remember_stored(id: &str, password: &str) {
    let mut g = STORED.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(Default::default)
        .insert(id.to_string(), password.to_string());
}

fn already_stored(id: &str, password: &str) -> bool {
    let g = STORED.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref()
        .and_then(|m| m.get(id))
        .is_some_and(|p| p == password)
}

/// Letters, digits and - _ . @ only (no spaces), so it can be typed after `-a`.
pub fn valid_short_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.@".contains(c))
}

/// "Telnyx - Tim McQueen" -> "telnyx-tim-mcqueen".
fn short_name_from(s: &str) -> String {
    let mapped: String = s
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "_.@".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    let joined = mapped
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if joined.is_empty() {
        "account".into()
    } else {
        joined
    }
}

/// Three-way merge for windows sharing settings.json: what this window changed (`base` ->
/// `mine`) applied on top of what is on disk now (`theirs`). Top-level settings merge per
/// field and accounts per account, so a save never undoes another window's edits.
pub fn merge_settings(base: &Settings, mine: &Settings, theirs: &Settings) -> Settings {
    use serde_json::{Map, Value};
    let v = |s: &Settings| serde_json::to_value(s).unwrap_or(Value::Null);
    let (Value::Object(b), Value::Object(m), Value::Object(t)) = (v(base), v(mine), v(theirs))
    else {
        return mine.clone();
    };
    let mut out = Map::new();
    for (k, tv) in &t {
        let mv = m.get(k).unwrap_or(&Value::Null);
        let bv = b.get(k).unwrap_or(&Value::Null);
        out.insert(k.clone(), if mv == bv { tv.clone() } else { mv.clone() });
    }
    let mut merged: Settings =
        serde_json::from_value(Value::Object(out)).unwrap_or_else(|_| mine.clone());

    // Accounts, by id.
    let find = |list: &[Account], id: &str| list.iter().find(|a| a.id == id).cloned();
    let mut accounts = Vec::new();
    for ta in &theirs.accounts {
        match (find(&base.accounts, &ta.id), find(&mine.accounts, &ta.id)) {
            (Some(_), None) => {}                                  // deleted here
            (Some(ba), Some(ma)) if ma != ba => accounts.push(ma), // edited here
            (_, Some(ma)) if find(&base.accounts, &ta.id).is_none() => accounts.push(ma),
            _ => accounts.push(ta.clone()), // theirs (or untouched)
        }
    }
    for ma in &mine.accounts {
        let new_here =
            find(&base.accounts, &ma.id).is_none() && find(&theirs.accounts, &ma.id).is_none();
        if new_here {
            accounts.push(ma.clone());
        }
    }
    merged.accounts = accounts;
    merged.secret_error = mine.secret_error.clone();
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acc(id: &str, label: &str, user: &str, domain: &str, enabled: bool) -> Account {
        Account {
            id: id.into(),
            label: label.into(),
            username: user.into(),
            domain: domain.into(),
            server: "sip.example.com".into(),
            enabled,
            ..Account::default()
        }
    }

    fn two() -> Settings {
        Settings {
            accounts: vec![
                acc("w1", "Work", "alice", "ex.com", true),
                acc("h1", "Home", "bob", "ex.com", false),
                acc("p1", "Personal", "carol", "ex.com", true),
            ],
            ..Settings::default()
        }
    }

    #[test]
    fn find_account() {
        let mut s = two();
        s.normalize();
        // By short name (any case) or id; not by the display name.
        s.accounts[0].short_name = "telnyx-tim".into();
        s.accounts[0].label = "Telnyx - Tim McQueen".into();
        for n in ["telnyx-tim", "TELNYX-TIM", "w1", " telnyx-tim "] {
            assert_eq!(s.find_account(n).map(|a| a.id.as_str()), Some("w1"), "{n}");
        }
        assert!(s.find_account("Telnyx - Tim McQueen").is_none());
        assert!(s.find_account("home").is_none(), "disabled");
        assert!(s.find_account("nope").is_none());
    }

    #[test]
    fn short_names() {
        for ok in ["work", "Tim.McQueen", "a_b-c", "tim@telnyx", "007"] {
            assert!(valid_short_name(ok), "{ok}");
        }
        for bad in ["", "two words", "tim/x", "é", "a:b"] {
            assert!(!valid_short_name(bad), "{bad:?}");
        }
        // Missing short names are made up from the display name, unique.
        let mut s = two();
        s.accounts[0].label = "Telnyx - Tim McQueen".into();
        s.accounts[2].label = "Telnyx - Tim McQueen".into();
        s.normalize();
        let names: Vec<&str> = s.accounts.iter().map(|a| a.short_name.as_str()).collect();
        assert_eq!(
            names,
            vec!["telnyx-tim-mcqueen", "home", "telnyx-tim-mcqueen-2"]
        );
        assert!(s.validate().is_ok());
        // Saving checks them.
        s.accounts[1].short_name = "Telnyx-Tim-McQueen".into();
        assert!(s.validate().unwrap_err().contains("used by two accounts"));
        s.accounts[1].short_name = "home line".into();
        assert!(s.validate().unwrap_err().contains("home line"));
    }

    #[test]
    fn merge_keeps_other_windows_changes() {
        let base = two();
        // This window turns on DND and edits Work; another window added "Extra" and changed the codecs.
        let mut mine = base.clone();
        mine.dnd = true;
        mine.accounts[0].display_name = "Alice W".into();
        let mut theirs = base.clone();
        theirs
            .accounts
            .push(acc("x1", "Extra", "dave", "ex.com", true));
        theirs.codecs = vec!["pcmu".into()];
        let m = merge_settings(&base, &mine, &theirs);
        let ids: Vec<&str> = m.accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["w1", "h1", "p1", "x1"]);
        assert!(m.dnd);
        assert_eq!(m.accounts[0].display_name, "Alice W");
        assert_eq!(m.codecs, vec!["pcmu".to_string()]);

        // This window deleted Home and added New; the other window edited Personal.
        let mut mine = base.clone();
        mine.accounts.remove(1);
        mine.accounts.push(acc("n1", "New", "erin", "ex.com", true));
        let mut theirs = base.clone();
        theirs.accounts[2].label = "Private".into();
        let m = merge_settings(&base, &mine, &theirs);
        let got: Vec<(&str, &str)> = m
            .accounts
            .iter()
            .map(|a| (a.id.as_str(), a.label.as_str()))
            .collect();
        assert_eq!(got, vec![("w1", "Work"), ("p1", "Private"), ("n1", "New")]);

        // The other window deleted an account this window didn't touch: it stays deleted.
        let mut theirs = base.clone();
        theirs.accounts.remove(2);
        let m = merge_settings(&base, &base, &theirs);
        assert_eq!(m.accounts.len(), 2);
    }

    #[test]
    fn for_engine() {
        let s = two();
        let only = s.for_engine(Some("w1"));
        let on: Vec<&str> = only
            .accounts
            .iter()
            .filter(|a| a.enabled)
            .map(|a| a.id.as_str())
            .collect();
        assert_eq!(on, vec!["w1"]);
        assert!(s.for_engine(None).accounts.iter().all(|a| !a.enabled));
        assert!(
            s.for_engine(Some("h1")).accounts.iter().all(|a| !a.enabled),
            "a disabled account stays off"
        );
    }

    #[test]
    fn icon_fields_are_checked() {
        let mut s = two();
        s.accounts[0].icon = "headset".into();
        s.accounts[0].icon_color = "#ABC".into();
        s.accounts[1].icon = "no-such-glyph".into();
        s.accounts[1].icon_color = "red".into();
        s.normalize();
        assert_eq!(s.accounts[0].icon, "headset");
        assert_eq!(s.accounts[0].icon_color, "#aabbcc");
        assert_eq!(s.accounts[1].icon, "");
        assert_eq!(s.accounts[1].icon_color, "");
        // Settings from before icons existed load with none.
        let old: Account = serde_json::from_str(r#"{"id":"x","label":"Old"}"#).unwrap();
        assert_eq!((old.icon.as_str(), old.icon_color.as_str()), ("", ""));
    }

    #[test]
    fn tls_ca_serde_and_precedence() {
        // Legacy JSON without tlsCa / tlsCaOnly loads with safe defaults.
        let old_s: Settings = serde_json::from_str(r#"{}"#).unwrap();
        assert_eq!(old_s.tls_ca, "");
        assert!(!old_s.tls_ca_only);
        let old_a: Account = serde_json::from_str(r#"{"id":"x"}"#).unwrap();
        assert_eq!(old_a.tls_ca, "");
        assert!(!old_a.tls_ca_only);

        // CamelCase round-trip on Settings and Account.
        let mut s = two();
        s.tls_ca = "/etc/ssl/global-ca.pem".into();
        s.tls_ca_only = false;
        s.accounts[0].tls_ca = "/etc/ssl/account-ca.pem".into();
        s.accounts[0].tls_ca_only = true;
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"tlsCa\":\"/etc/ssl/global-ca.pem\""));
        assert!(json.contains("\"tlsCa\":\"/etc/ssl/account-ca.pem\""));
        assert!(json.contains("\"tlsCaOnly\":true"));
        let decoded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, s);

        // Precedence: CLI > account > global > None (ignoring whitespace-only values).
        let mut s = Settings {
            tls_ca: "  /global/ca.pem  ".into(),
            tls_ca_only: false,
            ..Settings::default()
        };
        let mut a = Account::default();
        assert_eq!(a.effective_tls_ca_with(&s, None), Some("/global/ca.pem"));
        assert!(!a.effective_tls_ca_only_with(&s, None));

        a.tls_ca = " /account/ca.pem ".into();
        assert_eq!(a.effective_tls_ca_with(&s, None), Some("/account/ca.pem"));

        let cli = crate::TlsCliOverrides {
            tls_ca: Some(PathBuf::from("/cli/ca.pem")),
            tls_ca_only: false,
        };
        assert_eq!(a.effective_tls_ca_with(&s, Some(&cli)), Some("/cli/ca.pem"));

        // Blank account and global settings return None.
        a.tls_ca = "   ".into();
        s.tls_ca = "   ".into();
        assert_eq!(a.effective_tls_ca_with(&s, None), None);

        // tlsCaOnly is logical OR of CLI, account, and global.
        let cli_only = crate::TlsCliOverrides {
            tls_ca: None,
            tls_ca_only: true,
        };
        assert!(a.effective_tls_ca_only_with(&s, Some(&cli_only)));
        a.tls_ca_only = true;
        assert!(a.effective_tls_ca_only_with(&s, None));
        a.tls_ca_only = false;
        s.tls_ca_only = true;
        assert!(a.effective_tls_ca_only_with(&s, None));
    }

    #[test]
    fn outbound_and_path_serde_normalize_and_precedence() {
        // Legacy JSON without outbound / path fields defaults safely.
        let old: Account = serde_json::from_str(r#"{"id":"x"}"#).unwrap();
        assert!(!old.outbound);
        assert!(old.outbound_proxies.is_empty());
        assert_eq!(old.instance_id, "");
        assert!(!old.path);

        // normalize() trims outboundProxies, strips <>/quotes from instanceId, and
        // auto-generates urn:uuid:... when outbound is enabled with an empty instanceId.
        let mut s = two();
        s.accounts[0].outbound = true;
        s.accounts[0].outbound_proxies = vec![
            " sips:p1.ex.test:5061 ".into(),
            "   ".into(),
            "sips:p2.ex.test:5062".into(),
        ];
        s.accounts[2].instance_id = " \"<urn:uuid:11111111-2222-4333-8444-555555555555>\" ".into();
        s.normalize();
        assert_eq!(
            s.accounts[0].outbound_proxies,
            vec!["sips:p1.ex.test:5061", "sips:p2.ex.test:5062"]
        );
        assert!(s.accounts[0].instance_id.starts_with("urn:uuid:"));
        let generated = s.accounts[0].instance_id.clone();
        // Second normalize keeps the generated instanceId stable.
        s.normalize();
        assert_eq!(s.accounts[0].instance_id, generated);
        assert_eq!(
            s.accounts[2].instance_id,
            "urn:uuid:11111111-2222-4333-8444-555555555555"
        );

        // Effective flags and precedence.
        let mut a = Account {
            proxy: "sip:legacy.ex.test:5060".into(),
            ..Account::default()
        };
        assert!(!a.effective_outbound_with(None));
        assert!(!a.effective_path_with(None));
        assert_eq!(
            a.effective_proxies_with(None),
            vec!["sip:legacy.ex.test:5060"]
        );

        // Standalone path without outbound.
        a.path = true;
        assert!(!a.effective_outbound_with(None));
        assert!(a.effective_path_with(None));
        a.path = false;

        // Outbound auto-enables path.
        a.outbound = true;
        assert!(a.effective_outbound_with(None));
        assert!(a.effective_path_with(None));

        // CLI overrides take precedence.
        // outboundProxies is ignored while Outbound is off.
        let mut off = a.clone();
        off.outbound = false;
        off.outbound_proxies = vec!["sip:p1".into(), "sip:p2".into()];
        assert_eq!(
            off.effective_proxies_with(None),
            vec!["sip:legacy.ex.test:5060"]
        );

        let cli = crate::SipCliOverrides {
            account: a.id.clone(),
            outbound: true,
            outbound_proxies: vec!["sips:cli1:5061".into(), "sips:cli2:5062".into()],
            sip_instance: Some("<urn:uuid:aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee>".into()),
            path: false,
        };
        assert_eq!(
            a.effective_proxies_with(Some(&cli)),
            vec!["sips:cli1:5061", "sips:cli2:5062"]
        );
        assert_eq!(
            a.effective_instance_id_with(Some(&cli)),
            "urn:uuid:aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"
        );
        assert!(a.effective_path_with(Some(&cli)));

        // Another account keeps its own settings.
        let other = Account {
            id: "other".into(),
            proxy: "sip:home.test".into(),
            ..Account::default()
        };
        assert!(!other.effective_outbound_with(Some(&cli)));
        assert_eq!(
            other.effective_proxies_with(Some(&cli)),
            vec!["sip:home.test"]
        );
        assert_eq!(other.effective_instance_id_with(Some(&cli)), "");
    }
}
