//! `megasip --mcp` without `-a`: the session hub. It opens no window and registers no
//! account; it finds the open MegaSIP windows (each one a session, see `agents`), joins
//! the one the agent picks, and passes the phone tools through to it. The agent's MCP
//! server stays up with no window open, so the person can open MegaSIP later and the
//! agent just lists the sessions again.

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
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

const INSTRUCTIONS: &str = "This server connects you to the user's MegaSIP softphone, a SIP phone for \
VoIP testing. Each open MegaSIP window is a session with a short id like k7f2qm. Call `list_sessions`, \
then `join_session` with the id the user gave you and your name as agent_name. Once joined, the phone \
tools (status, dial, wait_for, send_dtmf, call_quality_report, sip_trace, settings and the rest) act on \
that window, and the user sees each call you make in the window's agent log. One agent per session; \
`leave_session` when you're done. `agent_instructions` has the full guide.";

const NOT_JOINED: &str = "You haven't joined a MegaSIP session yet: call list_sessions, then join_session with the session id and your name.";

type Client = RunningService<RoleClient, ClientConfig>;

struct Joined {
    session: SessionInfo,
    client: Client,
}

#[derive(Default)]
struct State {
    joined: Option<Joined>,
    /// `--session <id>`: join it as soon as the agent has said hello, and keep trying on
    /// the next phone tool call until it works or the agent joins another.
    pending: Option<String>,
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

impl Hub {
    fn new(policy: DialPolicy, pending: Option<String>) -> Self {
        let mine = Self::tool_router();
        let phone_tools = Phone::tool_router()
            .list_all()
            .into_iter()
            .filter(|t| !mine.has_route(&t.name))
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
        if let Some(j) = &st.joined {
            if j.session.session_id == id && !j.client.is_closed() {
                return Ok(j.session.clone());
            }
            if !j.client.is_closed() {
                return Err(format!(
                    "You're in session {} already: leave_session first",
                    j.session.session_id
                ));
            }
            st.joined = None;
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
        st.joined = Some(Joined {
            session: session.clone(),
            client,
        });
        st.pending = None;
        Ok(session)
    }

    /// The joined window's MCP peer, joining the `--session` one first if need be.
    async fn peer(&self) -> Result<(Peer<RoleClient>, String), String> {
        let mut st = self.state.lock().await;
        if st.joined.as_ref().is_some_and(|j| j.client.is_closed()) {
            let j = st.joined.take().expect("checked");
            return Err(format!(
                "You're no longer in session {}: the user disconnected you or closed that window. list_sessions to see what's open.",
                j.session.session_id
            ));
        }
        if st.joined.is_none() {
            if let Some(id) = st.pending.clone() {
                if let Err(e) = self.join_locked(&mut st, &id, None).await {
                    return Err(format!("Couldn't join session {id} (from --session): {e}"));
                }
            }
        }
        match &st.joined {
            Some(j) => Ok((j.client.peer().clone(), j.session.session_id.clone())),
            None => Err(NOT_JOINED.into()),
        }
    }

    /// Pass a phone tool call to the joined window.
    async fn forward(&self, request: CallToolRequestParams) -> CallToolResponse {
        let (peer, id) = match self.peer().await {
            Ok(p) => p,
            Err(e) => return error_result(e),
        };
        match peer.call_tool_once(request).await {
            Ok(r) => r,
            Err(e) => {
                let mut st = self.state.lock().await;
                if st
                    .joined
                    .as_ref()
                    .is_some_and(|j| j.session.session_id == id)
                {
                    st.joined = None;
                }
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
        description = "The open MegaSIP windows, one session each: session id, the window's account, and the agent joined to it, if any. Empty when no MegaSIP window is open."
    )]
    async fn list_sessions(&self) -> ToolResult {
        let list = sessions().await;
        let joined = self
            .state
            .lock()
            .await
            .joined
            .as_ref()
            .filter(|j| !j.client.is_closed())
            .map(|j| j.session.session_id.clone());
        let mut v = json!({ "sessions": list, "joined": joined });
        if list.is_empty() {
            v["message"] = json!("No MegaSIP windows are open. Ask the user to open MegaSIP, then call list_sessions again.");
        }
        Ok(pretty(&v))
    }

    #[tool(
        description = "Join a MegaSIP session (an open window) so the phone tools act on it. Give the session id and your name; the user sees your name and every tool you call, and can disconnect you. One agent per session: an occupied session refuses. Leave one session before joining another."
    )]
    async fn join_session(&self, Parameters(a): Parameters<JoinArgs>) -> ToolResult {
        if a.agent_name.trim().is_empty() {
            return Err("Give your name in agent_name, as the user should see it (for example \"Claude Code\")".into());
        }
        let mut st = self.state.lock().await;
        let s = self
            .join_locked(&mut st, &a.session_id, Some(a.agent_name))
            .await?;
        Ok(pretty(&json!({
            "joined": s,
            "next": "Call status to see the account and calls. The user sees every tool you call; `say` adds a note."
        })))
    }

    #[tool(description = "Leave the MegaSIP session you joined, so the window is free again.")]
    async fn leave_session(&self) -> ToolResult {
        let mut st = self.state.lock().await;
        st.pending = None;
        match st.joined.take() {
            Some(j) => {
                let id = j.session.session_id.clone();
                let _ = j.client.cancel().await;
                Ok(format!("Left session {id}"))
            }
            None => Ok("You weren't in a session".into()),
        }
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
        if let Some(id) = st.pending.clone() {
            match self.join_locked(&mut st, &id, None).await {
                Ok(_) => {}
                Err(e) => tracing::warn!("mcp hub: --session {id}: {e}"),
            }
        }
    }
}

/// Serve the session hub on stdin/stdout until the client goes away; `session` is
/// `--session`. Returns the exit code.
pub fn run_hub(policy: DialPolicy, session: Option<String>) -> Result<i32, String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let hub = Hub::new(policy, session);
    let state = hub.state.clone();
    Ok(rt.block_on(async move {
        let code = match hub.serve(rmcp::transport::stdio()).await {
            Ok(service) => {
                let _ = service.waiting().await;
                0
            }
            Err(e) => {
                tracing::error!("mcp hub: couldn't start: {e}");
                1
            }
        };
        // Leave cleanly, so the window frees its session at once.
        if let Some(j) = state.lock().await.joined.take() {
            let _ = j.client.cancel().await;
        }
        code
    }))
}
