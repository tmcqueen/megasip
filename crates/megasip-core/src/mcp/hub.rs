//! `megasip --mcp` without `-a`: the session hub. It opens no window and registers no
//! account; it finds the open MegaSIP windows (each one a session, see `agents`), joins
//! the ones the agent picks (as many as it likes, each window still taking one agent),
//! and passes the phone tools through. Every phone tool gets an optional `session_id`
//! here, which picks the window; it can be left out while only one session is joined.
//! The agent's MCP server stays up with no window open, so the person can open MegaSIP
//! later and the agent just lists the sessions again.

use super::{
    endpoint_name, one_line, pretty, DialPolicy, Phone, Preamble, Reply, SessionInfo, ToolResult,
    PROTOCOL,
};
use rmcp::handler::server::{tool::ToolRouter, wrapper::Parameters};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ClientCapabilities, ClientConfig,
    ContentBlock, Implementation, ListToolsResult, PaginatedRequestParams, ServerCapabilities,
    ServerConfig, Tool,
};
use rmcp::service::{NotificationContext, RequestContext, RunningService};
use rmcp::{schemars, tool, tool_router, ErrorData, RoleClient, RoleServer, ServerHandler};
use rmcp::{Peer, ServiceExt};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

const INSTRUCTIONS: &str = concat!(
    crate::agents::untrusted_notice!(),
    "\n\nThis server connects you to the user's MegaSIP softphone, a SIP phone for \
VoIP testing. Each open MegaSIP window is a session with a short id like k7f2qm. Call `list_sessions`, \
then `join_session` with the id the user gave you and your name as agent_name. Once joined, the phone \
tools (status, dial, wait_for, send_dtmf, gather_speech and assert_prompt for IVRs, call_quality_report, sip_trace, settings and the rest) act on \
that window, and the user sees each call you make in the window's agent log. You can join several \
sessions at once (for example to call from one window to another): then pass session_id to every \
phone tool to say which window it's for. One agent per session; `leave_session` when you're done. \
`agent_instructions` has the full guide."
);

const NOT_JOINED: &str = "You haven't joined a MegaSIP session yet: call list_sessions, then join_session with the session id and your name.";

type Client = RunningService<RoleClient, ClientConfig>;

struct Joined {
    session: SessionInfo,
    client: Client,
}

#[derive(Default)]
struct State {
    /// The sessions the agent is in, by session id.
    joined: BTreeMap<String, Joined>,
    /// `--session <id>`s not joined yet: joined as soon as the agent has said hello, and
    /// tried again on the next phone tool call until they work or the agent leaves them.
    pending: Vec<String>,
    /// The agent's MCP client, as it introduced itself (passed on to the window).
    client_info: Option<Implementation>,
}

#[derive(Clone)]
pub struct Hub {
    policy: DialPolicy,
    state: Arc<tokio::sync::Mutex<State>>,
    phone_tools: Arc<Vec<Tool>>,
    tool_router: ToolRouter<Hub>,
}

/// The argument every phone tool gets in the hub.
const SESSION_ARG: &str = "session_id";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LeaveArgs {
    /// The session to leave. Leave it out to leave every session you're in.
    #[serde(default)]
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct JoinArgs {
    /// The session id, like k7f2qm (from list_sessions, or the user).
    pub session_id: String,
    /// Your name, as the user should see it in MegaSIP (for example "Claude Code").
    pub agent_name: String,
}

/// The open windows' sessions: every MegaSIP process in megasip.db that answers on its
/// MCP endpoint (a `--cli` or headless `--mcp -a` process doesn't).
async fn sessions() -> Vec<SessionInfo> {
    let me = std::process::id();
    let pids: Vec<u32> = tokio::task::spawn_blocking(move || {
        crate::db::open()
            .and_then(|c| crate::db::live(&c))
            .unwrap_or_default()
            .into_iter()
            .map(|i| i.pid)
            .filter(|p| *p != me)
            .collect()
    })
    .await
    .unwrap_or_default();
    let mut out = Vec::new();
    for pid in pids {
        if let Ok(Some(s)) = tokio::time::timeout(Duration::from_secs(2), probe(pid)).await {
            out.push(s);
        }
    }
    out
}

type Conn = (
    tokio::io::BufReader<tokio::io::ReadHalf<interprocess::local_socket::tokio::Stream>>,
    tokio::io::WriteHalf<interprocess::local_socket::tokio::Stream>,
);

/// Connect to `pid`'s MCP endpoint, send `pre`, and read the window's answer.
async fn open(pid: u32, pre: &Preamble) -> Result<(Reply, Conn), String> {
    use interprocess::local_socket::tokio::{prelude::*, Stream};
    let name = endpoint_name(pid).map_err(|e| e.to_string())?;
    let conn = Stream::connect(name).await.map_err(|e| e.to_string())?;
    let (rd, mut wr) = tokio::io::split(conn);
    let line = format!(
        "{}\n",
        serde_json::to_string(pre).map_err(|e| e.to_string())?
    );
    wr.write_all(line.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut rd = tokio::io::BufReader::new(rd);
    let mut answer = String::new();
    rd.read_line(&mut answer).await.map_err(|e| e.to_string())?;
    let reply: Reply = serde_json::from_str(answer.trim())
        .map_err(|_| "the window didn't answer like a MegaSIP window".to_string())?;
    Ok((reply, (rd, wr)))
}

async fn probe(pid: u32) -> Option<SessionInfo> {
    let pre = Preamble {
        megasip_mcp: PROTOCOL,
        probe: true,
        ..Default::default()
    };
    open(pid, &pre).await.ok()?.0.session
}

fn error_result(text: impl Into<String>) -> CallToolResponse {
    CallToolResult::error(vec![ContentBlock::text(text.into())]).into()
}

fn describe_sessions(list: &[SessionInfo]) -> String {
    list.iter()
        .map(|s| {
            format!(
                "{} ({})",
                s.session_id,
                s.account.as_deref().unwrap_or("no account active")
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A phone tool as the hub lists it: the same, plus an optional `session_id`.
fn with_session_arg(mut tool: Tool) -> Tool {
    let mut schema = (*tool.input_schema).clone();
    schema.entry("type").or_insert_with(|| json!("object"));
    let props = schema.entry("properties").or_insert_with(|| json!({}));
    if let Some(props) = props.as_object_mut() {
        props.insert(
            SESSION_ARG.into(),
            json!({
                "type": "string",
                "description": "The session (window) this is for, like k7f2qm. Needed when you've joined more than one session; optional with one."
            }),
        );
    }
    tool.input_schema = Arc::new(schema);
    tool
}

/// Take the hub's `session_id` out of a phone tool call's arguments (the window doesn't
/// know it). Err if it's there but isn't a string.
fn take_session_arg(request: &mut CallToolRequestParams) -> Result<Option<String>, String> {
    let Some(v) = request
        .arguments
        .as_mut()
        .and_then(|a| a.remove(SESSION_ARG))
    else {
        return Ok(None);
    };
    match v {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(s) if s.trim().is_empty() => Ok(None),
        serde_json::Value::String(s) => Ok(Some(s.trim().to_ascii_lowercase())),
        _ => Err("session_id must be a session id string, like k7f2qm".into()),
    }
}

fn id_list<'a>(ids: impl IntoIterator<Item = &'a String>) -> String {
    ids.into_iter().cloned().collect::<Vec<_>>().join(", ")
}

impl State {
    /// Drop the sessions whose window went away or disconnected the agent; their ids.
    fn prune(&mut self) -> Vec<String> {
        let gone: Vec<String> = self
            .joined
            .iter()
            .filter(|(_, j)| j.client.is_closed())
            .map(|(id, _)| id.clone())
            .collect();
        for id in &gone {
            self.joined.remove(id);
        }
        gone
    }
}

impl Hub {
    fn new(policy: DialPolicy, pending: Vec<String>) -> Self {
        let mine = Self::tool_router();
        let phone_tools = Phone::tool_router()
            .list_all()
            .into_iter()
            .filter(|t| !mine.has_route(&t.name))
            .map(with_session_arg)
            .collect();
        Hub {
            policy,
            state: Arc::new(tokio::sync::Mutex::new(State {
                pending,
                ..Default::default()
            })),
            phone_tools: Arc::new(phone_tools),
            tool_router: mine,
        }
    }

    /// Join session `id` as `name` (the client's name if None). Holds the state lock.
    async fn join_locked(
        &self,
        st: &mut State,
        id: &str,
        name: Option<String>,
    ) -> Result<SessionInfo, String> {
        let id = id.trim().to_ascii_lowercase();
        if !crate::agents::looks_like_session_id(&id) {
            return Err(format!(
                "\"{id}\" isn't a session id: they're six letters and digits, like k7f2qm"
            ));
        }
        if let Some(j) = st.joined.get(&id) {
            if !j.client.is_closed() {
                return Ok(j.session.clone());
            }
            st.joined.remove(&id);
        }
        let open_now = sessions().await;
        let Some(target) = open_now.iter().find(|s| s.session_id == id) else {
            return Err(if open_now.is_empty() {
                format!("No session {id}: no MegaSIP windows are open. Ask the user to open MegaSIP, then list_sessions again.")
            } else {
                format!(
                    "No open MegaSIP window has session {id} (session ids change each time MegaSIP starts). Open now: {}",
                    describe_sessions(&open_now)
                )
            });
        };
        let client_info = st.client_info.clone();
        let name = name
            .map(|n| one_line(&n, 60))
            .filter(|n| !n.is_empty())
            .or_else(|| {
                client_info
                    .as_ref()
                    .map(|c| c.title.clone().unwrap_or_else(|| c.name.clone()))
            })
            .unwrap_or_else(|| "An agent".into());
        let pre = Preamble {
            megasip_mcp: PROTOCOL,
            allow: self.policy.allow.clone(),
            probe: false,
            agent_name: Some(name),
            session: Some(id.clone()),
        };
        let (reply, conn) = open(target.pid, &pre).await?;
        if !reply.ok {
            return Err(reply
                .error
                .unwrap_or_else(|| "The window refused to join".into()));
        }
        let me = client_info
            .unwrap_or_else(|| Implementation::new("megasip-hub", env!("CARGO_PKG_VERSION")));
        let client = ClientConfig::new(ClientCapabilities::default(), me)
            .serve(conn)
            .await
            .map_err(|e| format!("Couldn't start the session: {e}"))?;
        let session = reply.session.unwrap_or_else(|| target.clone());
        tracing::info!("mcp hub: joined session {id} (pid {})", session.pid);
        st.joined.insert(
            id.clone(),
            Joined {
                session: session.clone(),
                client,
            },
        );
        st.pending.retain(|p| *p != id);
        Ok(session)
    }

    /// Join the `--session` ones still waiting; the errors, one line each.
    async fn join_pending(&self, st: &mut State) -> Vec<String> {
        let mut errors = Vec::new();
        for id in st.pending.clone() {
            if let Err(e) = self.join_locked(st, &id, None).await {
                errors.push(format!("Couldn't join session {id} (from --session): {e}"));
            }
        }
        errors
    }

    /// The MCP peer of the window `target` names (or of the only session joined),
    /// joining `--session` ones first if need be.
    async fn peer(&self, target: Option<String>) -> Result<(Peer<RoleClient>, String), String> {
        let mut st = self.state.lock().await;
        let gone = st.prune();
        let ended = |ids: &str| {
            format!(
                "You're no longer in session {ids}: the user disconnected you or closed that window. list_sessions to see what's open."
            )
        };
        let id = match target {
            Some(id) => {
                if gone.contains(&id) {
                    return Err(ended(&id));
                }
                if !st.joined.contains_key(&id) {
                    if st.pending.contains(&id) {
                        if let Err(e) = self.join_locked(&mut st, &id, None).await {
                            return Err(format!(
                                "Couldn't join session {id} (from --session): {e}"
                            ));
                        }
                    } else if st.joined.is_empty() {
                        return Err(format!(
                            "You haven't joined session {id}: join_session first."
                        ));
                    } else {
                        return Err(format!(
                            "You haven't joined session {id}: join_session first. You're in {}.",
                            id_list(st.joined.keys())
                        ));
                    }
                }
                id
            }
            None => {
                if !gone.is_empty() {
                    // Don't quietly move the agent over to a session that's left.
                    let mut msg = ended(&id_list(&gone));
                    if !st.joined.is_empty() {
                        msg.push_str(&format!(
                            " You're still in {}: pass session_id to say which one a call is for.",
                            id_list(st.joined.keys())
                        ));
                    }
                    return Err(msg);
                }
                if st.joined.is_empty() && !st.pending.is_empty() {
                    let errors = self.join_pending(&mut st).await;
                    if st.joined.is_empty() {
                        return Err(errors.join("\n"));
                    }
                }
                match st.joined.len() {
                    0 => return Err(NOT_JOINED.into()),
                    1 => st.joined.keys().next().expect("one").clone(),
                    n => {
                        return Err(format!(
                            "You're in {n} sessions ({}): pass session_id to say which one this is for.",
                            id_list(st.joined.keys())
                        ))
                    }
                }
            }
        };
        Ok((st.joined[&id].client.peer().clone(), id))
    }

    /// Pass a phone tool call to the window its `session_id` names (or the only one).
    async fn forward(&self, mut request: CallToolRequestParams) -> CallToolResponse {
        let target = match take_session_arg(&mut request) {
            Ok(t) => t,
            Err(e) => return error_result(e),
        };
        let (peer, id) = match self.peer(target).await {
            Ok(p) => p,
            Err(e) => return error_result(e),
        };
        match peer.call_tool_once(request).await {
            Ok(r) => r,
            Err(e) => {
                self.state.lock().await.joined.remove(&id);
                error_result(format!(
                    "You're no longer in session {id}: the user disconnected you or closed that window ({e}). list_sessions to see what's open."
                ))
            }
        }
    }
}

#[tool_router]
impl Hub {
    #[tool(
        description = "The open MegaSIP windows, one session each: session id, the window's account, and the agent joined to it, if any; `joined` lists the sessions you're in. Empty when no MegaSIP window is open."
    )]
    async fn list_sessions(&self) -> ToolResult {
        let list = sessions().await;
        let joined: Vec<String> = self
            .state
            .lock()
            .await
            .joined
            .iter()
            .filter(|(_, j)| !j.client.is_closed())
            .map(|(id, _)| id.clone())
            .collect();
        let mut v = json!({ "sessions": list, "joined": joined });
        if list.is_empty() {
            v["message"] = json!("No MegaSIP windows are open. Ask the user to open MegaSIP, then call list_sessions again.");
        }
        Ok(pretty(&v))
    }

    #[tool(
        description = "Join a MegaSIP session (an open window) so the phone tools act on it. Give the session id and your name; the user sees your name and every tool you call, and can disconnect you. One agent per session: an occupied session refuses. You can be in several sessions at once; then pass session_id to each phone tool to say which window it's for."
    )]
    async fn join_session(&self, Parameters(a): Parameters<JoinArgs>) -> ToolResult {
        if a.agent_name.trim().is_empty() {
            return Err("Give your name in agent_name, as the user should see it (for example \"Claude Code\")".into());
        }
        let mut st = self.state.lock().await;
        let s = self
            .join_locked(&mut st, &a.session_id, Some(a.agent_name))
            .await?;
        let all: Vec<String> = st.joined.keys().cloned().collect();
        let next = if all.len() > 1 {
            format!(
                "You're in {} sessions now ({}): pass session_id to every phone tool to say which window it's for. Call status with session_id \"{}\" to see this one's account and calls. The user sees every tool you call; `say` adds a note.",
                all.len(),
                id_list(&all),
                s.session_id
            )
        } else {
            "Call status to see the account and calls. The user sees every tool you call; `say` adds a note.".to_string()
        };
        Ok(pretty(&json!({
            "joined": s,
            "sessions": all,
            "next": next,
            "security": concat!(crate::agents::untrusted_notice!())
        })))
    }

    #[tool(
        description = "Leave a MegaSIP session you joined, so the window is free again. Give session_id, or leave it out to leave every session you're in."
    )]
    async fn leave_session(&self, Parameters(a): Parameters<LeaveArgs>) -> ToolResult {
        let mut st = self.state.lock().await;
        let ids: Vec<String> = match a.session_id.map(|s| s.trim().to_ascii_lowercase()) {
            Some(id) if !id.is_empty() => {
                st.pending.retain(|p| *p != id);
                if !st.joined.contains_key(&id) {
                    return Ok(if st.joined.is_empty() {
                        format!("You weren't in session {id}")
                    } else {
                        format!(
                            "You weren't in session {id}. You're in {}.",
                            id_list(st.joined.keys())
                        )
                    });
                }
                vec![id]
            }
            _ => {
                st.pending.clear();
                st.joined.keys().cloned().collect()
            }
        };
        if ids.is_empty() {
            return Ok("You weren't in a session".into());
        }
        for id in &ids {
            if let Some(j) = st.joined.remove(id) {
                let _ = j.client.cancel().await;
            }
        }
        let mut out = format!(
            "Left session{} {}",
            if ids.len() > 1 { "s" } else { "" },
            id_list(&ids)
        );
        if !st.joined.is_empty() {
            out.push_str(&format!(". Still in {}", id_list(st.joined.keys())));
        }
        Ok(out)
    }

    #[tool(
        description = "How to work with MegaSIP as an agent: sessions, the tools, and the rules. The same text as `megasip --agents`."
    )]
    async fn agent_instructions(&self) -> ToolResult {
        Ok(crate::agents::INSTRUCTIONS.to_string())
    }
}

impl ServerHandler for Hub {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("megasip", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let mut tools = self.tool_router.list_all();
        tools.extend(self.phone_tools.iter().cloned());
        Ok(ListToolsResult::with_all_items(tools))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tool_router.get(name).cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if self.tool_router.has_route(&request.name) {
            let tcc = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
            return self.tool_router.call(tcc).await;
        }
        if self.phone_tools.iter().any(|t| t.name == request.name) {
            return Ok(self.forward(request).await);
        }
        Err(ErrorData::invalid_params(
            format!("No tool called {}", request.name),
            None,
        ))
    }

    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        let info = context.peer.peer_info().map(|p| p.client_info.clone());
        let mut st = self.state.lock().await;
        st.client_info = info;
        for e in self.join_pending(&mut st).await {
            tracing::warn!("mcp hub: {e}");
        }
    }
}

/// Serve the session hub on `endpoint` (stdin/stdout, or a `--socket`) until the client
/// goes away; `sessions` are the
/// `--session` ids to join at once. Returns the exit code.
pub fn run_hub(
    policy: DialPolicy,
    sessions: Vec<String>,
    endpoint: super::transport::Bound,
) -> Result<i32, String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let mut pending: Vec<String> = Vec::new();
    for id in sessions {
        let id = id.trim().to_ascii_lowercase();
        if !id.is_empty() && !pending.contains(&id) {
            pending.push(id);
        }
    }
    let hub = Hub::new(policy, pending);
    let state = hub.state.clone();
    let conn = endpoint.accept().map_err(|e| e.to_string())?;
    Ok(rt.block_on(async move {
        let io = match conn.into_async() {
            Ok(io) => io,
            Err(e) => {
                tracing::error!("mcp hub: {e}");
                return 1;
            }
        };
        let code = match hub.serve(io).await {
            Ok(service) => {
                let _ = service.waiting().await;
                0
            }
            Err(e) => {
                tracing::error!("mcp hub: couldn't start: {e}");
                1
            }
        };
        super::transport::cleanup();
        // Leave cleanly, so the windows free their sessions at once.
        let joined = std::mem::take(&mut state.lock().await.joined);
        for (_, j) in joined {
            let _ = j.client.cancel().await;
        }
        code
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(args: serde_json::Value) -> CallToolRequestParams {
        let mut r = CallToolRequestParams::new("dial");
        r.arguments = args.as_object().cloned();
        r
    }

    #[test]
    fn every_phone_tool_takes_an_optional_session_id() {
        let hub = Hub::new(DialPolicy::default(), Vec::new());
        assert!(!hub.phone_tools.is_empty());
        for t in hub.phone_tools.iter() {
            let props = t.input_schema["properties"]
                .as_object()
                .expect("properties");
            assert_eq!(props[SESSION_ARG]["type"], "string", "{}", t.name);
            let required = t.input_schema.get("required").and_then(|r| r.as_array());
            assert!(
                !required.is_some_and(|r| r.iter().any(|v| v == SESSION_ARG)),
                "{}",
                t.name
            );
        }
        // The speech tools are phone tools like the rest.
        for name in [
            "gather_speech",
            "assert_prompt",
            "speech_status",
            "detect_sound_energy",
        ] {
            assert!(hub.phone_tools.iter().any(|t| t.name == name), "{name}");
        }
        // The hub's own tools aren't passed through.
        assert!(!hub.phone_tools.iter().any(|t| t.name == "list_sessions"));
    }

    #[test]
    fn the_session_id_is_taken_out_before_the_window_sees_the_call() {
        let mut r = call(json!({ "number": "100", "session_id": " K7F2QM " }));
        assert_eq!(take_session_arg(&mut r).unwrap().as_deref(), Some("k7f2qm"));
        assert_eq!(
            r.arguments.unwrap(),
            json!({ "number": "100" }).as_object().unwrap().clone()
        );

        let mut r = call(json!({ "number": "100" }));
        assert_eq!(take_session_arg(&mut r).unwrap(), None);
        let mut r = CallToolRequestParams::new("status");
        assert_eq!(take_session_arg(&mut r).unwrap(), None);
        let mut r = call(json!({ "session_id": "" }));
        assert_eq!(take_session_arg(&mut r).unwrap(), None);
        let mut r = call(json!({ "session_id": 7 }));
        assert!(take_session_arg(&mut r).is_err());
    }

    /// `--socket unix://...`: a whole MCP session over the socket, and the file is gone
    /// once the agent hangs up.
    #[cfg(unix)]
    #[test]
    fn the_hub_serves_mcp_on_a_unix_socket_and_deletes_it_after() {
        use super::super::transport::{bind, Endpoint};
        use std::io::{BufRead, Write};
        let _turn = super::super::transport::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("megasip-hub-sock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agent.sock");
        let bound = bind(&Endpoint::Unix(path.clone())).unwrap();
        let hub = std::thread::spawn(move || run_hub(DialPolicy::default(), Vec::new(), bound));
        let s = std::os::unix::net::UnixStream::connect(&path).unwrap();
        let mut rd = std::io::BufReader::new(s.try_clone().unwrap());
        let mut wr = &s;
        let mut ask = |msg: serde_json::Value| -> serde_json::Value {
            wr.write_all(format!("{msg}\n").as_bytes()).unwrap();
            let mut line = String::new();
            rd.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        };
        let init = ask(
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"test","version":"0"}}}),
        );
        assert!(init["result"]["serverInfo"].is_object(), "{init}");
        (&s).write_all(
            format!(
                "{}\n",
                json!({"jsonrpc":"2.0","method":"notifications/initialized"})
            )
            .as_bytes(),
        )
        .unwrap();
        let tools = ask(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
        let names: Vec<&str> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(names.contains(&"list_sessions"), "{names:?}");
        assert!(path.exists(), "the file stays while the agent is connected");
        s.shutdown(std::net::Shutdown::Both).unwrap();
        drop(s);
        assert_eq!(hub.join().unwrap().unwrap(), 0);
        assert!(!path.exists(), "the file goes when the agent does");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn with_no_session_joined_a_phone_tool_says_how_to_join() {
        let hub = Hub::new(DialPolicy::default(), Vec::new());
        assert_eq!(hub.peer(None).await.err().unwrap(), NOT_JOINED);
        let e = hub.peer(Some("k7f2qm".into())).await.err().unwrap();
        assert!(e.contains("haven't joined session k7f2qm"), "{e}");
    }
}
