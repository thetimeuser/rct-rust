use crate::mcp_config::{is_dangerous_command, McpAccessKey, McpConfig};
use crate::mcp_ssh::McpSshPool;
use crate::profiles::{ProfileStore, ServerProfile};
use crate::ssh::ConnectionParams;
use anyhow::{bail, Result};
use chrono::Utc;
use eframe::egui;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

const PROTOCOL_VERSION_DEFAULT: &str = "2025-03-26";
const MAX_HTTP_HEADERS_BYTES: usize = 32 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_AUDIT_ENTRIES: usize = 1000;
const MAX_AUDIT_LOG_FILE_BYTES: u64 = 5 * 1024 * 1024;
const APPROVAL_TIMEOUT_SECS: u64 = 60;
const AGENT_IDLE_TTL_SECS: i64 = 15 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpTransport {
    StreamableHttp,
    Sse,
    StdioBridge,
    StdioHeadless,
}

impl McpTransport {
    pub fn label(self) -> &'static str {
        match self {
            Self::StreamableHttp => "HTTP",
            Self::Sse => "SSE",
            Self::StdioBridge => "stdio→HTTP",
            Self::StdioHeadless => "stdio",
        }
    }

    pub fn from_header(v: Option<&str>) -> Self {
        match v.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("stdio-bridge") => Self::StdioBridge,
            Some("sse") => Self::Sse,
            _ => Self::StreamableHttp,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConnectedAgent {
    pub session_id: String,
    pub client_name: String,
    pub client_version: String,
    pub key_id: Uuid,
    pub key_name: String,
    pub transport: McpTransport,
    #[allow(dead_code)]
    pub connected_at: i64,
    pub last_activity_at: i64,
    pub requests_count: u64,
    pub last_tool: Option<String>,
    pub sse_active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpAuditStatus {
    Allowed,
    Denied,
    Error,
}

#[derive(Debug, Clone)]
pub struct McpAuditEntry {
    #[allow(dead_code)]
    pub id: u64,
    pub timestamp: i64,
    pub agent_name: String,
    pub key_name: String,
    pub tool: String,
    pub target: String,
    pub status: McpAuditStatus,
    pub detail: String,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
pub struct PendingApprovalView {
    pub id: Uuid,
    pub agent_name: String,
    pub key_name: String,
    pub profile_name: String,
    pub command: String,
    pub reason: String,
    #[allow(dead_code)]
    pub created_at: i64,
}

struct PendingApprovalInternal {
    view: PendingApprovalView,
    tx: oneshot::Sender<bool>,
}

#[derive(Debug, Clone)]
pub struct McpStatusSnapshot {
    pub running: bool,
    pub bound_port: u16,
    pub total_requests: u64,
    pub agents_count: usize,
    pub pending_approvals_count: usize,
    pub last_error: Option<String>,
}

pub struct McpRuntimeState {
    data_dir: PathBuf,
    config: RwLock<McpConfig>,
    agents: Mutex<HashMap<String, ConnectedAgent>>,
    revoked_sessions: Mutex<HashMap<String, Option<Uuid>>>,
    sse_channels: Mutex<HashMap<String, mpsc::UnboundedSender<String>>>,
    audit_log: Mutex<VecDeque<McpAuditEntry>>,
    next_audit_id: AtomicU64,
    pending_approvals: Mutex<Vec<PendingApprovalInternal>>,
    ssh_pool: Arc<McpSshPool>,
    running: AtomicBool,
    bound_port: AtomicU16,
    total_requests: AtomicU64,
    last_error: Mutex<Option<String>>,
    egui_ctx: Mutex<Option<egui::Context>>,
}

impl McpRuntimeState {
    pub fn new(data_dir: PathBuf, config: McpConfig, egui_ctx: Option<egui::Context>) -> Self {
        Self {
            data_dir,
            config: RwLock::new(config),
            agents: Mutex::new(HashMap::new()),
            revoked_sessions: Mutex::new(HashMap::new()),
            sse_channels: Mutex::new(HashMap::new()),
            audit_log: Mutex::new(VecDeque::with_capacity(MAX_AUDIT_ENTRIES)),
            next_audit_id: AtomicU64::new(1),
            pending_approvals: Mutex::new(Vec::new()),
            ssh_pool: Arc::new(McpSshPool::new()),
            running: AtomicBool::new(false),
            bound_port: AtomicU16::new(0),
            total_requests: AtomicU64::new(0),
            last_error: Mutex::new(None),
            egui_ctx: Mutex::new(egui_ctx),
        }
    }

    pub fn reload_config(&self, cfg: McpConfig) {
        if let Ok(mut g) = self.config.write() {
            *g = cfg;
        }
        self.request_repaint();
    }

    fn prune_stale_agents(&self) {
        let now = Utc::now().timestamp();
        if let Ok(mut agents) = self.agents.lock() {
            agents.retain(|_, a| a.sse_active || now - a.last_activity_at <= AGENT_IDLE_TTL_SECS);
        }
    }

    pub fn status_snapshot(&self) -> McpStatusSnapshot {
        self.prune_stale_agents();
        let agents_count = self.agents.lock().map(|g| g.len()).unwrap_or(0);
        let pending_approvals_count = self
            .pending_approvals
            .lock()
            .map(|g| g.len())
            .unwrap_or(0);
        let last_error = self.last_error.lock().ok().and_then(|g| g.clone());
        McpStatusSnapshot {
            running: self.running.load(Ordering::Relaxed),
            bound_port: self.bound_port.load(Ordering::Relaxed),
            total_requests: self.total_requests.load(Ordering::Relaxed),
            agents_count,
            pending_approvals_count,
            last_error,
        }
    }

    pub fn connected_agents_snapshot(&self) -> Vec<ConnectedAgent> {
        self.prune_stale_agents();
        let mut list: Vec<ConnectedAgent> = self
            .agents
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();
        list.sort_by_key(|a| std::cmp::Reverse(a.last_activity_at));
        list
    }

    pub fn disconnect_agent(&self, session_id: &str) {
        let key_id = self
            .agents
            .lock()
            .ok()
            .and_then(|mut agents| agents.remove(session_id).map(|a| a.key_id));
        if let Ok(mut rev) = self.revoked_sessions.lock() {
            rev.insert(session_id.to_owned(), key_id);
        }
        if let Ok(mut sse) = self.sse_channels.lock() {
            sse.remove(session_id);
        }
        self.request_repaint();
    }

    pub fn disconnect_all_agents(&self) {
        if let Ok(mut agents) = self.agents.lock() {
            if let Ok(mut rev) = self.revoked_sessions.lock() {
                for (sid, agent) in agents.iter() {
                    rev.insert(sid.clone(), Some(agent.key_id));
                }
            }
            agents.clear();
        }
        if let Ok(mut sse) = self.sse_channels.lock() {
            sse.clear();
        }
        self.request_repaint();
    }

    pub fn clear_revoked_for_key(&self, key_id: Uuid) {
        if let Ok(mut rev) = self.revoked_sessions.lock() {
            rev.retain(|_, owner| *owner != Some(key_id));
        }
    }

    pub fn has_pending_approval(&self) -> bool {
        self.pending_approvals
            .lock()
            .map(|g| !g.is_empty())
            .unwrap_or(false)
    }

    pub fn key_last_used(&self, key_id: Uuid) -> Option<i64> {
        self.config
            .read()
            .ok()
            .and_then(|cfg| cfg.keys.iter().find(|k| k.id == key_id)?.last_used_at)
    }

    pub fn disconnect_all_for_key(&self, key_id: Uuid) {
        let ids: Vec<String> = self
            .agents
            .lock()
            .map(|g| {
                g.values()
                    .filter(|a| a.key_id == key_id)
                    .map(|a| a.session_id.clone())
                    .collect()
            })
            .unwrap_or_default();
        for id in ids {
            self.disconnect_agent(&id);
        }
    }

    pub fn audit_log_snapshot(&self) -> Vec<McpAuditEntry> {
        self.audit_log
            .lock()
            .map(|g| g.iter().rev().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear_audit_log(&self) {
        if let Ok(mut g) = self.audit_log.lock() {
            g.clear();
        }
        self.request_repaint();
    }

    pub fn pending_approvals_snapshot(&self) -> Vec<PendingApprovalView> {
        self.pending_approvals
            .lock()
            .map(|g| g.iter().map(|p| p.view.clone()).collect())
            .unwrap_or_default()
    }

    pub fn resolve_approval(&self, id: Uuid, approved: bool) {
        let removed = self.pending_approvals.lock().ok().and_then(|mut g| {
            let pos = g.iter().position(|p| p.view.id == id)?;
            Some(g.remove(pos))
        });
        if let Some(item) = removed {
            let _ = item.tx.send(approved);
        }
        self.request_repaint();
    }

    fn has_gui(&self) -> bool {
        self.egui_ctx.lock().ok().is_some_and(|g| g.is_some())
    }

    fn request_repaint(&self) {
        if let Ok(g) = self.egui_ctx.lock()
            && let Some(ctx) = g.as_ref()
        {
            ctx.request_repaint();
        }
    }

    fn is_session_revoked(&self, session_id: &str) -> bool {
        self.revoked_sessions
            .lock()
            .map(|g| g.contains_key(session_id))
            .unwrap_or(false)
    }

    fn push_audit(&self, entry: McpAuditEntry) {
        // Persist audit trail as JSONL so restarts do not erase history, rotating at 5 MB.
        let line = json!({
            "id": entry.id,
            "timestamp": entry.timestamp,
            "agent_name": entry.agent_name,
            "key_name": entry.key_name,
            "tool": entry.tool,
            "target": entry.target,
            "status": match entry.status {
                McpAuditStatus::Allowed => "allowed",
                McpAuditStatus::Denied => "denied",
                McpAuditStatus::Error => "error",
            },
            "detail": entry.detail,
            "duration_ms": entry.duration_ms,
        });
        if let Ok(serialized) = serde_json::to_string(&line) {
            let log_path = self.data_dir.join("mcp_audit.jsonl");
            if std::fs::metadata(&log_path)
                .is_ok_and(|m| m.len() >= MAX_AUDIT_LOG_FILE_BYTES)
            {
                let rotated = self.data_dir.join("mcp_audit.jsonl.1");
                let _ = std::fs::rename(&log_path, &rotated);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log_path)
            {
                let _ = writeln!(f, "{serialized}");
            }
        }
        if let Ok(mut log) = self.audit_log.lock() {
            if log.len() >= MAX_AUDIT_ENTRIES {
                log.pop_front();
            }
            log.push_back(entry);
        }
        self.request_repaint();
    }

    #[allow(clippy::too_many_arguments)]
    fn record_audit(
        &self,
        agent_name: &str,
        key_name: &str,
        tool: &str,
        target: &str,
        status: McpAuditStatus,
        detail: &str,
        duration_ms: u64,
    ) {
        let id = self.next_audit_id.fetch_add(1, Ordering::Relaxed);
        self.push_audit(McpAuditEntry {
            id,
            timestamp: Utc::now().timestamp(),
            agent_name: agent_name.to_owned(),
            key_name: key_name.to_owned(),
            tool: tool.to_owned(),
            target: target.to_owned(),
            status,
            detail: detail.to_owned(),
            duration_ms,
        });
    }

    fn upsert_agent_on_init(
        &self,
        session_id: &str,
        client_name: String,
        client_version: String,
        key: &McpAccessKey,
        transport: McpTransport,
    ) {
        let now = Utc::now().timestamp();
        if let Ok(mut agents) = self.agents.lock() {
            // Replace previous non-SSE ghost session from the same client & key so reconnects don't duplicate cards.
            agents.retain(|sid, a| {
                sid == session_id
                    || a.sse_active
                    || !(a.key_id == key.id
                        && a.client_name == client_name
                        && a.transport == transport)
            });
            let entry = agents
                .entry(session_id.to_owned())
                .or_insert_with(|| ConnectedAgent {
                    session_id: session_id.to_owned(),
                    client_name: client_name.clone(),
                    client_version: client_version.clone(),
                    key_id: key.id,
                    key_name: key.name.clone(),
                    transport,
                    connected_at: now,
                    last_activity_at: now,
                    requests_count: 0,
                    last_tool: None,
                    sse_active: false,
                });
            entry.client_name = client_name;
            entry.client_version = client_version;
            entry.last_activity_at = now;
            entry.transport = transport;
            entry.requests_count += 1;
        }
        self.request_repaint();
    }

    fn touch_agent_activity(
        &self,
        session_id: &str,
        key: &McpAccessKey,
        transport: McpTransport,
        tool: Option<&str>,
    ) {
        let now = Utc::now().timestamp();
        if let Ok(mut agents) = self.agents.lock() {
            let entry = agents
                .entry(session_id.to_owned())
                .or_insert_with(|| ConnectedAgent {
                    session_id: session_id.to_owned(),
                    client_name: key.name.clone(),
                    client_version: String::new(),
                    key_id: key.id,
                    key_name: key.name.clone(),
                    transport,
                    connected_at: now,
                    last_activity_at: now,
                    requests_count: 0,
                    last_tool: None,
                    sse_active: false,
                });
            entry.last_activity_at = now;
            entry.requests_count += 1;
            if let Some(t) = tool {
                entry.last_tool = Some(t.to_owned());
            }
        }
        self.request_repaint();
    }

    fn agent_name_for_session(&self, session_id: &str, fallback: &str) -> String {
        self.agents
            .lock()
            .ok()
            .and_then(|g| g.get(session_id).map(|a| a.client_name.clone()))
            .unwrap_or_else(|| fallback.to_owned())
    }

    fn touch_key_used(&self, key_id: Uuid) {
        if let Ok(mut cfg) = self.config.write() {
            cfg.touch_key_used(key_id);
        }
    }

    fn authenticate(&self, raw_key: &str) -> Result<McpAccessKey, &'static str> {
        let cfg = self
            .config
            .read()
            .map_err(|_| "MCP configuration lock error")?;
        cfg.authenticate(raw_key).cloned()
    }

    async fn wait_for_approval(
        &self,
        agent_name: &str,
        key_name: &str,
        profile_name: &str,
        command: &str,
        reason: &str,
    ) -> Result<bool, &'static str> {
        if !self.has_gui() {
            return Err("interactive approval required (GUI not running)");
        }
        let id = Uuid::new_v4();
        let (tx, rx) = oneshot::channel();
        {
            let Ok(mut pending) = self.pending_approvals.lock() else {
                return Err("approval queue lock error");
            };
            pending.push(PendingApprovalInternal {
                view: PendingApprovalView {
                    id,
                    agent_name: agent_name.to_owned(),
                    key_name: key_name.to_owned(),
                    profile_name: profile_name.to_owned(),
                    command: command.to_owned(),
                    reason: reason.to_owned(),
                    created_at: Utc::now().timestamp(),
                },
                tx,
            });
        }
        self.request_repaint();

        match tokio::time::timeout(Duration::from_secs(APPROVAL_TIMEOUT_SECS), rx).await {
            Ok(Ok(approved)) => Ok(approved),
            Ok(Err(_)) => Ok(false),
            Err(_) => {
                if let Ok(mut pending) = self.pending_approvals.lock() {
                    pending.retain(|p| p.view.id != id);
                }
                self.request_repaint();
                Err("approval timed out after 60s")
            }
        }
    }

    fn load_store(&self) -> Result<ProfileStore> {
        ProfileStore::open_in_dir(&self.data_dir)
    }

    fn resolve_profile(&self, store: &ProfileStore, profile_ref: &str) -> Result<ServerProfile> {
        let trimmed = profile_ref.trim();
        if trimmed.is_empty() {
            bail!("Missing 'profile' parameter (UUID or profile name)");
        }
        if let Ok(id) = Uuid::parse_str(trimmed)
            && let Some(p) = store.find(id)
        {
            return Ok(p.clone());
        }
        let low = trimmed.to_lowercase();
        let matches: Vec<&ServerProfile> = store
            .profiles()
            .iter()
            .filter(|p| p.name.trim().to_lowercase() == low)
            .collect();
        match matches.len() {
            1 => Ok(matches[0].clone()),
            0 => bail!("Profile not found: {trimmed}"),
            _ => {
                let ids: Vec<String> = matches
                    .iter()
                    .map(|p| format!("{} ({})", p.id, p.endpoint_label()))
                    .collect();
                bail!(
                    "Ambiguous profile name '{trimmed}'. Specify UUID instead: {}",
                    ids.join(", ")
                )
            }
        }
    }
}

pub struct McpServerHandle {
    shutdown_tx: watch::Sender<bool>,
    state: Arc<McpRuntimeState>,
}

impl McpServerHandle {
    pub fn start(
        runtime: &tokio::runtime::Runtime,
        state: Arc<McpRuntimeState>,
        port: u16,
    ) -> Result<Self> {
        let std_listener = std::net::TcpListener::bind(("127.0.0.1", port)).map_err(|e| {
            let msg = format!("Failed to bind 127.0.0.1:{port}: {e}");
            if let Ok(mut err) = state.last_error.lock() {
                *err = Some(msg.clone());
            }
            anyhow::anyhow!(msg)
        })?;
        std_listener.set_nonblocking(true)?;
        let actual_port = std_listener.local_addr()?.port();

        if let Ok(mut err) = state.last_error.lock() {
            *err = None;
        }
        state.running.store(true, Ordering::Relaxed);
        state.bound_port.store(actual_port, Ordering::Relaxed);

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let state_srv = Arc::clone(&state);

        runtime.spawn(async move {
            let listener = match TcpListener::from_std(std_listener) {
                Ok(l) => l,
                Err(e) => {
                    if let Ok(mut err) = state_srv.last_error.lock() {
                        *err = Some(e.to_string());
                    }
                    state_srv.running.store(false, Ordering::Relaxed);
                    state_srv.bound_port.store(0, Ordering::Relaxed);
                    return;
                }
            };

            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accept_res = listener.accept() => {
                        match accept_res {
                            Ok((stream, _addr)) => {
                                let st = Arc::clone(&state_srv);
                                let sd = shutdown_rx.clone();
                                tokio::spawn(async move {
                                    let _ = handle_http_connection(stream, st, sd).await;
                                });
                            }
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                    }
                }
            }

            state_srv.running.store(false, Ordering::Relaxed);
            state_srv.bound_port.store(0, Ordering::Relaxed);
            if let Ok(mut sse) = state_srv.sse_channels.lock() {
                sse.clear();
            }
            state_srv.ssh_pool.evict_all().await;
            state_srv.request_repaint();
        });

        Ok(Self { shutdown_tx, state })
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
        self.state.running.store(false, Ordering::Relaxed);
        self.state.bound_port.store(0, Ordering::Relaxed);
        self.state.request_repaint();
    }

    #[cfg(test)]
    pub fn bound_port(&self) -> u16 {
        self.state.bound_port.load(Ordering::Relaxed)
    }
}

impl Drop for McpServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

// ─── JSON-RPC 2.0 MCP Core ──────────────────────────────────────────────────

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_err(id: Value, code: i32, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into()
        }
    })
}

fn tool_text_ok(payload: Value) -> Value {
    let text = match payload {
        Value::String(s) => s,
        other => serde_json::to_string_pretty(&other).unwrap_or_default(),
    };
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

fn tool_text_err(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true
    })
}

fn build_tools_catalog() -> Value {
    json!([
        {
            "name": "list_profiles",
            "description": "List SSH server profiles accessible to this MCP key (never exposes passwords).",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "ssh_exec",
            "description": "Execute a shell command over SSH on an allowed server profile using RCT's pooled SSH connection.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "Profile UUID or exact profile name" },
                    "command": { "type": "string", "description": "Shell command to run" },
                    "timeout_secs": { "type": "integer", "description": "Optional timeout (clamped by key policy)" }
                },
                "required": ["profile", "command"]
            }
        },
        {
            "name": "sftp_list",
            "description": "List files and directories over SFTP on an allowed server profile.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "Profile UUID or exact profile name" },
                    "path": { "type": "string", "description": "Remote directory path (default '.')" }
                },
                "required": ["profile"]
            }
        },
        {
            "name": "sftp_read",
            "description": "Read a text file over SFTP with optional line windowing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "Profile UUID or exact profile name" },
                    "path": { "type": "string", "description": "Remote file path" },
                    "offset_lines": { "type": "integer", "description": "1-based start line" },
                    "limit_lines": { "type": "integer", "description": "Max number of lines to return" },
                    "max_bytes": { "type": "integer", "description": "Max bytes to read (up to 2 MB)" }
                },
                "required": ["profile", "path"]
            }
        },
        {
            "name": "sftp_write",
            "description": "Create or overwrite a remote UTF-8 text file over SFTP.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "Profile UUID or exact profile name" },
                    "path": { "type": "string", "description": "Remote file path" },
                    "content": { "type": "string", "description": "File content to write" },
                    "create_dirs": { "type": "boolean", "description": "Create parent directories if missing" }
                },
                "required": ["profile", "path", "content"]
            }
        },
        {
            "name": "sftp_stat",
            "description": "Get metadata (size, type, permissions, mtime) for a remote path over SFTP.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "Profile UUID or exact profile name" },
                    "path": { "type": "string", "description": "Remote path" }
                },
                "required": ["profile", "path"]
            }
        },
        {
            "name": "sftp_mkdir",
            "description": "Create a directory (recursively) over SFTP.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "Profile UUID or exact profile name" },
                    "path": { "type": "string", "description": "Remote directory path" }
                },
                "required": ["profile", "path"]
            }
        },
        {
            "name": "sftp_delete",
            "description": "Delete a remote file or directory over SFTP.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "Profile UUID or exact profile name" },
                    "path": { "type": "string", "description": "Remote path to delete" },
                    "recursive": { "type": "boolean", "description": "Recursively delete directory contents" }
                },
                "required": ["profile", "path"]
            }
        }
    ])
}

pub async fn handle_jsonrpc_request(
    state: &McpRuntimeState,
    key: &McpAccessKey,
    session_id: &str,
    transport: McpTransport,
    req: Value,
) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    state.total_requests.fetch_add(1, Ordering::Relaxed);
    state.touch_key_used(key.id);

    // JSON-RPC notifications have no `id` and expect no reply body.
    if method.starts_with("notifications/") || id.is_none() {
        state.touch_agent_activity(session_id, key, transport, None);
        return None;
    }
    let id = id.unwrap();

    match method {
        "initialize" => {
            let requested_proto = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION_DEFAULT);
            let proto = match requested_proto {
                "2024-11-05" | "2025-03-26" => requested_proto,
                _ => PROTOCOL_VERSION_DEFAULT,
            };
            let client_info = params.get("clientInfo");
            let client_name = client_info
                .and_then(|c| c.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("Unknown AI Agent")
                .to_owned();
            let client_version = client_info
                .and_then(|c| c.get("version"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();

            state.upsert_agent_on_init(session_id, client_name.clone(), client_version, key, transport);
            state.record_audit(
                &client_name,
                &key.name,
                "initialize",
                transport.label(),
                McpAuditStatus::Allowed,
                &format!("protocol {proto}"),
                0,
            );

            Some(jsonrpc_ok(
                id,
                json!({
                    "protocolVersion": proto,
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "rct-rust-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ))
        }
        "ping" => {
            state.touch_agent_activity(session_id, key, transport, None);
            Some(jsonrpc_ok(id, json!({})))
        }
        "tools/list" => {
            state.touch_agent_activity(session_id, key, transport, Some("tools/list"));
            Some(jsonrpc_ok(id, json!({ "tools": build_tools_catalog() })))
        }
        "resources/list" => {
            state.touch_agent_activity(session_id, key, transport, Some("resources/list"));
            let resources = if key.permissions.allow_list_profiles {
                state
                    .load_store()
                    .map(|store| {
                        store
                            .profiles()
                            .iter()
                            .filter(|p| key.permissions.is_profile_allowed(p.id))
                            .map(|p| {
                                json!({
                                    "uri": format!("rct://profiles/{}", p.id),
                                    "name": p.name,
                                    "description": p.endpoint_label(),
                                    "mimeType": "application/json"
                                })
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            Some(jsonrpc_ok(id, json!({ "resources": resources })))
        }
        "resources/read" => {
            state.touch_agent_activity(session_id, key, transport, Some("resources/read"));
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            if !key.permissions.allow_list_profiles {
                return Some(jsonrpc_err(id, -32001, "Permission denied: allow_list_profiles is disabled"));
            }
            let Some(pid_str) = uri.strip_prefix("rct://profiles/") else {
                return Some(jsonrpc_err(id, -32602, format!("Unknown resource URI: {uri}")));
            };
            let Ok(store) = state.load_store() else {
                return Some(jsonrpc_err(id, -32000, "Failed to open profile vault"));
            };
            let Ok(prof) = state.resolve_profile(&store, pid_str) else {
                return Some(jsonrpc_err(id, -32004, "Profile not found"));
            };
            if !key.permissions.is_profile_allowed(prof.id) {
                return Some(jsonrpc_err(id, -32001, "Access denied for this profile"));
            }
            let body = json!({
                "id": prof.id,
                "name": prof.name,
                "host": prof.host,
                "port": prof.port,
                "username": prof.username,
                "last_connected_at": prof.last_connected_at,
            });
            Some(jsonrpc_ok(
                id,
                json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "application/json",
                        "text": serde_json::to_string_pretty(&body).unwrap_or_default()
                    }]
                }),
            ))
        }
        "tools/call" => {
            let tool = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            state.touch_agent_activity(session_id, key, transport, Some(tool));
            let agent_name = state.agent_name_for_session(session_id, &key.name);
            let result = execute_tool(state, key, &agent_name, tool, args).await;
            Some(jsonrpc_ok(id, result))
        }
        _ => Some(jsonrpc_err(id, -32601, format!("Method not found: {method}"))),
    }
}

async fn execute_tool(
    state: &McpRuntimeState,
    key: &McpAccessKey,
    agent_name: &str,
    tool: &str,
    args: Value,
) -> Value {
    let start = Instant::now();
    let perms = &key.permissions;

    match tool {
        "list_profiles" => {
            if !perms.allow_list_profiles {
                state.record_audit(
                    agent_name,
                    &key.name,
                    tool,
                    "—",
                    McpAuditStatus::Denied,
                    "allow_list_profiles disabled",
                    start.elapsed().as_millis() as u64,
                );
                return tool_text_err("Permission denied: list_profiles is disabled for this key");
            }
            match state.load_store() {
                Ok(store) => {
                    let list: Vec<Value> = store
                        .profiles()
                        .iter()
                        .filter(|p| perms.is_profile_allowed(p.id))
                        .map(|p| {
                            json!({
                                "id": p.id,
                                "name": p.name,
                                "host": p.host,
                                "port": p.port,
                                "username": p.username,
                                "last_connected_at": p.last_connected_at
                            })
                        })
                        .collect();
                    state.record_audit(
                        agent_name,
                        &key.name,
                        tool,
                        &format!("{} profiles", list.len()),
                        McpAuditStatus::Allowed,
                        "ok",
                        start.elapsed().as_millis() as u64,
                    );
                    tool_text_ok(json!({ "profiles": list }))
                }
                Err(e) => {
                    state.record_audit(
                        agent_name,
                        &key.name,
                        tool,
                        "—",
                        McpAuditStatus::Error,
                        &e.to_string(),
                        start.elapsed().as_millis() as u64,
                    );
                    tool_text_err(format!("Failed to open profile vault: {e}"))
                }
            }
        }
        "ssh_exec" => {
            let prof_ref = args.get("profile").and_then(Value::as_str).unwrap_or("");
            let cmd = args.get("command").and_then(Value::as_str).unwrap_or("");
            let target_label = format!("{prof_ref}: {}", truncate_for_audit(cmd, 512));
            if !perms.allow_ssh_exec {
                state.record_audit(
                    agent_name,
                    &key.name,
                    tool,
                    &target_label,
                    McpAuditStatus::Denied,
                    "allow_ssh_exec disabled",
                    start.elapsed().as_millis() as u64,
                );
                return tool_text_err("Permission denied: ssh_exec is disabled for this key");
            }
            if cmd.trim().is_empty() {
                return tool_text_err("Missing or empty 'command'");
            }
            let (profile, params) = match resolve_profile_and_creds(state, key, prof_ref) {
                Ok(v) => v,
                Err((st, msg)) => {
                    state.record_audit(
                        agent_name,
                        &key.name,
                        tool,
                        &target_label,
                        st,
                        &msg,
                        start.elapsed().as_millis() as u64,
                    );
                    return tool_text_err(msg);
                }
            };

            let danger_reason = is_dangerous_command(cmd);
            if let Some(reason) = danger_reason
                && perms.block_dangerous_commands
            {
                state.record_audit(
                    agent_name,
                    &key.name,
                    tool,
                    &format!("{}: {}", profile.name, truncate_for_audit(cmd, 512)),
                    McpAuditStatus::Denied,
                    &format!("blocked dangerous command: {reason}"),
                    start.elapsed().as_millis() as u64,
                );
                return tool_text_err(format!(
                    "Blocked dangerous command by key security policy: {reason}"
                ));
            }

            let path_scoped_exec = !perms.allowed_paths.is_empty();
            if perms.require_approval_for_exec || danger_reason.is_some() || path_scoped_exec {
                let reason = danger_reason.unwrap_or(if path_scoped_exec && !perms.require_approval_for_exec {
                    "Key has SFTP allowed_paths set; shell commands require manual approval"
                } else {
                    "Key requires manual confirmation for ssh_exec"
                });
                match state
                    .wait_for_approval(agent_name, &key.name, &profile.name, cmd, reason)
                    .await
                {
                    Ok(true) => {}
                    Ok(false) => {
                        state.record_audit(
                            agent_name,
                            &key.name,
                            tool,
                            &format!("{}: {}", profile.name, truncate_for_audit(cmd, 512)),
                            McpAuditStatus::Denied,
                            "rejected by user",
                            start.elapsed().as_millis() as u64,
                        );
                        return tool_text_err("Command execution was denied by the user in RCT");
                    }
                    Err(e) => {
                        state.record_audit(
                            agent_name,
                            &key.name,
                            tool,
                            &format!("{}: {}", profile.name, truncate_for_audit(cmd, 512)),
                            McpAuditStatus::Denied,
                            e,
                            start.elapsed().as_millis() as u64,
                        );
                        return tool_text_err(format!("Command approval failed: {e}"));
                    }
                }
            }

            let req_timeout = args
                .get("timeout_secs")
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .unwrap_or(perms.clamped_timeout_secs())
                .min(perms.clamped_timeout_secs())
                .max(5);

            match state
                .ssh_pool
                .exec_command(profile.id, &params, cmd, req_timeout)
                .await
            {
                Ok(out) => {
                    state.record_audit(
                        agent_name,
                        &key.name,
                        tool,
                        &format!("{}: {}", profile.name, truncate_for_audit(cmd, 512)),
                        McpAuditStatus::Allowed,
                        &format!("exit={}", out.exit_code),
                        start.elapsed().as_millis() as u64,
                    );
                    tool_text_ok(serde_json::to_value(out).unwrap_or_default())
                }
                Err(e) => {
                    state.record_audit(
                        agent_name,
                        &key.name,
                        tool,
                        &format!("{}: {}", profile.name, truncate_for_audit(cmd, 512)),
                        McpAuditStatus::Error,
                        &e.to_string(),
                        start.elapsed().as_millis() as u64,
                    );
                    tool_text_err(format!("ssh_exec failed: {e}"))
                }
            }
        }
        "sftp_list" | "sftp_stat" | "sftp_read" => {
            let prof_ref = args.get("profile").and_then(Value::as_str).unwrap_or("");
            let path = args
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or(if tool == "sftp_list" { "." } else { "" });
            let target_label = format!("{prof_ref}:{path}");
            if !perms.allow_sftp_read {
                state.record_audit(
                    agent_name,
                    &key.name,
                    tool,
                    &target_label,
                    McpAuditStatus::Denied,
                    "allow_sftp_read disabled",
                    start.elapsed().as_millis() as u64,
                );
                return tool_text_err("Permission denied: sftp read is disabled for this key");
            }
            if path != "." && !perms.is_path_allowed(path) {
                state.record_audit(
                    agent_name,
                    &key.name,
                    tool,
                    &target_label,
                    McpAuditStatus::Denied,
                    "path outside allowed_paths",
                    start.elapsed().as_millis() as u64,
                );
                return tool_text_err(format!("Permission denied: path outside allowed_paths: {path}"));
            }
            let (profile, params) = match resolve_profile_and_creds(state, key, prof_ref) {
                Ok(v) => v,
                Err((st, msg)) => {
                    state.record_audit(
                        agent_name,
                        &key.name,
                        tool,
                        &target_label,
                        st,
                        &msg,
                        start.elapsed().as_millis() as u64,
                    );
                    return tool_text_err(msg);
                }
            };
            match tool {
                "sftp_list" => match state
                    .ssh_pool
                    .sftp_list(profile.id, &params, path, perms)
                    .await
                {
                    Ok((resolved, entries)) => {
                        if !perms.is_path_allowed(&resolved) {
                            state.record_audit(
                                agent_name,
                                &key.name,
                                tool,
                                &format!("{}:{resolved}", profile.name),
                                McpAuditStatus::Denied,
                                "resolved path outside allowed_paths",
                                start.elapsed().as_millis() as u64,
                            );
                            return tool_text_err(format!(
                                "Permission denied: resolved path outside allowed_paths: {resolved}"
                            ));
                        }
                        let json_entries: Vec<Value> = entries
                            .into_iter()
                            .map(|e| {
                                json!({
                                    "name": e.name,
                                    "full_path": e.full_path,
                                    "is_dir": e.is_dir,
                                    "is_symlink": e.is_symlink,
                                    "size": e.size,
                                    "permissions": e.permissions_str,
                                    "mtime": e.mtime
                                })
                            })
                            .collect();
                        state.record_audit(
                            agent_name,
                            &key.name,
                            tool,
                            &format!("{}:{resolved}", profile.name),
                            McpAuditStatus::Allowed,
                            &format!("{} items", json_entries.len()),
                            start.elapsed().as_millis() as u64,
                        );
                        tool_text_ok(json!({ "path": resolved, "entries": json_entries }))
                    }
                    Err(e) => {
                        state.record_audit(
                            agent_name,
                            &key.name,
                            tool,
                            &target_label,
                            McpAuditStatus::Error,
                            &e.to_string(),
                            start.elapsed().as_millis() as u64,
                        );
                        tool_text_err(format!("sftp_list failed: {e}"))
                    }
                },
                "sftp_stat" => match state
                    .ssh_pool
                    .sftp_stat(profile.id, &params, path, perms)
                    .await
                {
                    Ok(info) => {
                        state.record_audit(
                            agent_name,
                            &key.name,
                            tool,
                            &format!("{}:{path}", profile.name),
                            McpAuditStatus::Allowed,
                            &format!("{} bytes", info.size),
                            start.elapsed().as_millis() as u64,
                        );
                        tool_text_ok(serde_json::to_value(info).unwrap_or_default())
                    }
                    Err(e) => {
                        state.record_audit(
                            agent_name,
                            &key.name,
                            tool,
                            &target_label,
                            McpAuditStatus::Error,
                            &e.to_string(),
                            start.elapsed().as_millis() as u64,
                        );
                        tool_text_err(format!("sftp_stat failed: {e}"))
                    }
                },
                _ => {
                    let offset_lines = args
                        .get("offset_lines")
                        .and_then(Value::as_u64)
                        .map(|v| v as usize);
                    let limit_lines = args
                        .get("limit_lines")
                        .and_then(Value::as_u64)
                        .map(|v| v as usize);
                    let max_bytes = args
                        .get("max_bytes")
                        .and_then(Value::as_u64)
                        .map(|v| v as usize);
                    match state
                        .ssh_pool
                        .sftp_read(
                            profile.id,
                            &params,
                            path,
                            perms,
                            offset_lines,
                            limit_lines,
                            max_bytes,
                        )
                        .await
                    {
                        Ok(out) => {
                            state.record_audit(
                                agent_name,
                                &key.name,
                                tool,
                                &format!("{}:{path}", profile.name),
                                McpAuditStatus::Allowed,
                                &format!("{} bytes", out.returned_bytes),
                                start.elapsed().as_millis() as u64,
                            );
                            tool_text_ok(serde_json::to_value(out).unwrap_or_default())
                        }
                        Err(e) => {
                            state.record_audit(
                                agent_name,
                                &key.name,
                                tool,
                                &target_label,
                                McpAuditStatus::Error,
                                &e.to_string(),
                                start.elapsed().as_millis() as u64,
                            );
                            tool_text_err(format!("sftp_read failed: {e}"))
                        }
                    }
                }
            }
        }
        "sftp_write" | "sftp_mkdir" => {
            let prof_ref = args.get("profile").and_then(Value::as_str).unwrap_or("");
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            let target_label = format!("{prof_ref}:{path}");
            if !perms.allow_sftp_write {
                state.record_audit(
                    agent_name,
                    &key.name,
                    tool,
                    &target_label,
                    McpAuditStatus::Denied,
                    "allow_sftp_write disabled",
                    start.elapsed().as_millis() as u64,
                );
                return tool_text_err("Permission denied: sftp write is disabled for this key");
            }
            if path.trim().is_empty() || !perms.is_path_allowed(path) {
                state.record_audit(
                    agent_name,
                    &key.name,
                    tool,
                    &target_label,
                    McpAuditStatus::Denied,
                    "path outside allowed_paths",
                    start.elapsed().as_millis() as u64,
                );
                return tool_text_err(format!("Permission denied: path outside allowed_paths: {path}"));
            }
            let (profile, params) = match resolve_profile_and_creds(state, key, prof_ref) {
                Ok(v) => v,
                Err((st, msg)) => {
                    state.record_audit(
                        agent_name,
                        &key.name,
                        tool,
                        &target_label,
                        st,
                        &msg,
                        start.elapsed().as_millis() as u64,
                    );
                    return tool_text_err(msg);
                }
            };
            if tool == "sftp_write" {
                let Some(content) = args.get("content").and_then(Value::as_str) else {
                    state.record_audit(
                        agent_name,
                        &key.name,
                        tool,
                        &target_label,
                        McpAuditStatus::Error,
                        "missing required 'content' string argument",
                        start.elapsed().as_millis() as u64,
                    );
                    return tool_text_err("Missing required string parameter 'content'");
                };
                let create_dirs = args
                    .get("create_dirs")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match state
                    .ssh_pool
                    .sftp_write(profile.id, &params, path, perms, content, create_dirs)
                    .await
                {
                    Ok(written) => {
                        state.record_audit(
                            agent_name,
                            &key.name,
                            tool,
                            &format!("{}:{path}", profile.name),
                            McpAuditStatus::Allowed,
                            &format!("wrote {written} bytes"),
                            start.elapsed().as_millis() as u64,
                        );
                        tool_text_ok(json!({ "ok": true, "path": path, "bytes_written": written }))
                    }
                    Err(e) => {
                        state.record_audit(
                            agent_name,
                            &key.name,
                            tool,
                            &target_label,
                            McpAuditStatus::Error,
                            &e.to_string(),
                            start.elapsed().as_millis() as u64,
                        );
                        tool_text_err(format!("sftp_write failed: {e}"))
                    }
                }
            } else {
                match state
                    .ssh_pool
                    .sftp_mkdir(profile.id, &params, path, perms)
                    .await
                {
                    Ok(()) => {
                        state.record_audit(
                            agent_name,
                            &key.name,
                            tool,
                            &format!("{}:{path}", profile.name),
                            McpAuditStatus::Allowed,
                            "created",
                            start.elapsed().as_millis() as u64,
                        );
                        tool_text_ok(json!({ "ok": true, "path": path }))
                    }
                    Err(e) => {
                        state.record_audit(
                            agent_name,
                            &key.name,
                            tool,
                            &target_label,
                            McpAuditStatus::Error,
                            &e.to_string(),
                            start.elapsed().as_millis() as u64,
                        );
                        tool_text_err(format!("sftp_mkdir failed: {e}"))
                    }
                }
            }
        }
        "sftp_delete" => {
            let prof_ref = args.get("profile").and_then(Value::as_str).unwrap_or("");
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            let recursive = args
                .get("recursive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let target_label = format!("{prof_ref}:{path}");
            if !perms.allow_sftp_delete {
                state.record_audit(
                    agent_name,
                    &key.name,
                    tool,
                    &target_label,
                    McpAuditStatus::Denied,
                    "allow_sftp_delete disabled",
                    start.elapsed().as_millis() as u64,
                );
                return tool_text_err("Permission denied: sftp delete is disabled for this key");
            }
            if path.trim().is_empty() || path.trim() == "/" || !perms.is_path_allowed(path) {
                state.record_audit(
                    agent_name,
                    &key.name,
                    tool,
                    &target_label,
                    McpAuditStatus::Denied,
                    "invalid or disallowed delete path",
                    start.elapsed().as_millis() as u64,
                );
                return tool_text_err(format!("Permission denied: invalid or disallowed path: {path}"));
            }
            let (profile, params) = match resolve_profile_and_creds(state, key, prof_ref) {
                Ok(v) => v,
                Err((st, msg)) => {
                    state.record_audit(
                        agent_name,
                        &key.name,
                        tool,
                        &target_label,
                        st,
                        &msg,
                        start.elapsed().as_millis() as u64,
                    );
                    return tool_text_err(msg);
                }
            };
            match state
                .ssh_pool
                .sftp_delete(profile.id, &params, path, perms, recursive)
                .await
            {
                Ok(()) => {
                    state.record_audit(
                        agent_name,
                        &key.name,
                        tool,
                        &format!("{}:{path}", profile.name),
                        McpAuditStatus::Allowed,
                        if recursive { "deleted recursively" } else { "deleted" },
                        start.elapsed().as_millis() as u64,
                    );
                    tool_text_ok(json!({ "ok": true, "path": path }))
                }
                Err(e) => {
                    state.record_audit(
                        agent_name,
                        &key.name,
                        tool,
                        &target_label,
                        McpAuditStatus::Error,
                        &e.to_string(),
                        start.elapsed().as_millis() as u64,
                    );
                    tool_text_err(format!("sftp_delete failed: {e}"))
                }
            }
        }
        _ => tool_text_err(format!("Unknown tool: {tool}")),
    }
}

fn resolve_profile_and_creds(
    state: &McpRuntimeState,
    key: &McpAccessKey,
    prof_ref: &str,
) -> Result<(ServerProfile, ConnectionParams), (McpAuditStatus, String)> {
    let store = state
        .load_store()
        .map_err(|e| (McpAuditStatus::Error, format!("Vault error: {e}")))?;
    let profile = state
        .resolve_profile(&store, prof_ref)
        .map_err(|e| (McpAuditStatus::Error, e.to_string()))?;
    if !key.permissions.is_profile_allowed(profile.id) {
        return Err((
            McpAuditStatus::Denied,
            format!("Access denied for profile '{}'", profile.name),
        ));
    }
    let password = store
        .decrypt_password(&profile)
        .map_err(|e| (McpAuditStatus::Error, format!("Password decrypt error: {e}")))?;
    let params = ConnectionParams {
        host: profile.host.clone(),
        port: profile.port,
        username: profile.username.clone(),
        password,
        known_hosts_dir: Some(state.data_dir.clone()),
    };
    Ok((profile, params))
}

fn truncate_for_audit(s: &str, max_chars: usize) -> String {
    let single = s.replace(['\r', '\n'], " ");
    if single.chars().count() <= max_chars {
        single
    } else {
        let mut out: String = single.chars().take(max_chars).collect();
        out.push_str("… [truncated]");
        out
    }
}

// ─── Minimal Local HTTP/1.1 + Streamable HTTP + Legacy SSE Server ───────────

struct HttpHead {
    method: String,
    target: String,
    headers: HashMap<String, String>,
}

fn split_target(target: &str) -> (&str, &str) {
    target.split_once('?').unwrap_or((target, ""))
}

fn query_param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k == name { Some(v) } else { None }
    })
}

fn extract_auth_key(headers: &HashMap<String, String>, query: &str) -> Option<String> {
    if let Some(auth) = headers.get("authorization") {
        let trimmed = auth.trim();
        if let Some(rest) = trimmed
            .strip_prefix("Bearer ")
            .or_else(|| trimmed.strip_prefix("bearer "))
        {
            return Some(rest.trim().to_owned());
        }
    }
    if let Some(x) = headers.get("x-api-key") {
        let trimmed = x.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Some(q) = query_param(query, "key") {
        return Some(q.to_owned());
    }
    None
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    if h.is_empty() {
        return true;
    }
    let name = if let Some(rest) = h.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        h.rsplit_once(':').map(|(a, _)| a).unwrap_or(&h)
    };
    matches!(name, "127.0.0.1" | "localhost" | "::1")
}

fn allowed_cors_origin(origin: &str) -> Option<&str> {
    let trimmed = origin.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))?;
    let host_port = rest.split('/').next()?;
    if is_loopback_host(host_port) {
        Some(trimmed)
    } else {
        None
    }
}

async fn read_http_head(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
) -> std::result::Result<Option<HttpHead>, (u16, &'static str)> {
    let mut req_line = String::new();
    let n = {
        let mut limited = reader.take((MAX_HTTP_HEADERS_BYTES + 1) as u64);
        limited
            .read_line(&mut req_line)
            .await
            .map_err(|_| (400, "Bad Request"))?
    };
    if n == 0 {
        return Ok(None);
    }
    let mut total_bytes = n;
    if total_bytes > MAX_HTTP_HEADERS_BYTES {
        return Err((431, "Request Header Fields Too Large"));
    }
    let req_line = req_line.trim_end_matches(['\r', '\n']);
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_uppercase();
    let target = parts.next().unwrap_or("/").to_owned();
    if method.is_empty() {
        return Err((400, "Bad Request"));
    }

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        let remaining = (MAX_HTTP_HEADERS_BYTES - total_bytes) + 1;
        let read = {
            let mut limited = reader.take(remaining as u64);
            limited
                .read_line(&mut line)
                .await
                .map_err(|_| (400, "Bad Request"))?
        };
        if read == 0 {
            break;
        }
        total_bytes += read;
        if total_bytes > MAX_HTTP_HEADERS_BYTES {
            return Err((431, "Request Header Fields Too Large"));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    Ok(Some(HttpHead {
        method,
        target,
        headers,
    }))
}

async fn read_http_body(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    headers: &HashMap<String, String>,
) -> std::result::Result<Vec<u8>, (u16, &'static str)> {
    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let mut body = Vec::new();
    if is_chunked {
        loop {
            let mut size_line = String::new();
            if reader
                .read_line(&mut size_line)
                .await
                .map_err(|_| (400, "Bad Request"))?
                == 0
            {
                break;
            }
            let sz_hex = size_line.trim().split(';').next().unwrap_or("0");
            let sz = usize::from_str_radix(sz_hex, 16).map_err(|_| (400, "Bad Request"))?;
            if sz == 0 {
                let mut trailing = String::new();
                let _ = reader.read_line(&mut trailing).await;
                break;
            }
            if body.len().saturating_add(sz) > MAX_HTTP_BODY_BYTES {
                return Err((413, "Payload Too Large"));
            }
            let start = body.len();
            body.resize(start + sz, 0);
            reader
                .read_exact(&mut body[start..])
                .await
                .map_err(|_| (400, "Bad Request"))?;
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf).await;
        }
    } else if let Some(len) = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        if len > MAX_HTTP_BODY_BYTES {
            return Err((413, "Payload Too Large"));
        }
        body.resize(len, 0);
        reader
            .read_exact(&mut body)
            .await
            .map_err(|_| (400, "Bad Request"))?;
    }
    Ok(body)
}

async fn write_http_response(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    status: u16,
    reason: &str,
    content_type: &str,
    origin_echo: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> Result<()> {
    let cors = origin_echo
        .map(|o| {
            format!(
                "Access-Control-Allow-Origin: {o}\r\n\
                 Vary: Origin\r\n\
                 Access-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\n\
                 Access-Control-Allow-Headers: Content-Type, Authorization, X-API-Key, Mcp-Session-Id, X-RCT-Transport\r\n\
                 Access-Control-Expose-Headers: Mcp-Session-Id\r\n"
            )
        })
        .unwrap_or_default();
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         {cors}\
         Connection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    writer.write_all(head.as_bytes()).await?;
    if !body.is_empty() {
        writer.write_all(body).await?;
    }
    writer.flush().await?;
    Ok(())
}

async fn handle_http_connection(
    stream: TcpStream,
    state: Arc<McpRuntimeState>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let req = match tokio::time::timeout(Duration::from_secs(15), read_http_head(&mut reader)).await {
        Ok(Ok(Some(h))) => h,
        Ok(Ok(None)) | Err(_) => return Ok(()),
        Ok(Err((code, reason))) => {
            let b = serde_json::to_vec(&json!({ "error": reason }))?;
            return write_http_response(&mut write_half, code, reason, "application/json; charset=utf-8", None, &[], &b).await;
        }
    };

    // Guard against DNS rebinding and cross-origin browser requests to localhost.
    if let Some(host) = req.headers.get("host")
        && !is_loopback_host(host)
    {
        let b = serde_json::to_vec(&json!({ "error": "Forbidden host header" }))?;
        return write_http_response(&mut write_half, 403, "Forbidden", "application/json; charset=utf-8", None, &[], &b).await;
    }
    let origin_echo = match req.headers.get("origin") {
        Some(origin) => match allowed_cors_origin(origin) {
            Some(o) => Some(o),
            None => {
                let b = serde_json::to_vec(&json!({ "error": "Forbidden cross-origin request" }))?;
                return write_http_response(&mut write_half, 403, "Forbidden", "application/json; charset=utf-8", None, &[], &b).await;
            }
        },
        None => None,
    };

    let (path, query) = split_target(&req.target);

    if req.method == "OPTIONS" {
        return write_http_response(&mut write_half, 204, "No Content", "text/plain", origin_echo, &[], b"").await;
    }

    if req.method == "GET" && path == "/health" {
        let body = serde_json::to_vec(&json!({
            "ok": true,
            "server": "rct-rust",
            "version": env!("CARGO_PKG_VERSION")
        }))?;
        return write_http_response(&mut write_half, 200, "OK", "application/json; charset=utf-8", origin_echo, &[], &body).await;
    }

    // Legacy SSE stream endpoint: GET /sse
    if req.method == "GET" && path == "/sse" {
        let raw_key = extract_auth_key(&req.headers, query).unwrap_or_default();
        let key = match state.authenticate(&raw_key) {
            Ok(k) => k,
            Err(msg) => {
                let b = serde_json::to_vec(&json!({ "error": msg }))?;
                return write_http_response(&mut write_half, 401, "Unauthorized", "application/json; charset=utf-8", origin_echo, &[], &b).await;
            }
        };

        let session_id = Uuid::new_v4().to_string();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        if let Ok(mut sse) = state.sse_channels.lock() {
            sse.insert(session_id.clone(), tx);
        }
        state.upsert_agent_on_init(
            &session_id,
            key.name.clone(),
            String::new(),
            &key,
            McpTransport::Sse,
        );
        if let Ok(mut agents) = state.agents.lock()
            && let Some(a) = agents.get_mut(&session_id)
        {
            a.sse_active = true;
        }

        let cors_line = origin_echo
            .map(|o| format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"))
            .unwrap_or_default();
        let headers = format!(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: text/event-stream\r\n\
             Cache-Control: no-cache\r\n\
             {cors_line}\
             Connection: keep-alive\r\n\r\n\
             event: endpoint\r\ndata: /messages?sessionId={session_id}\r\n\r\n"
        );
        write_half.write_all(headers.as_bytes()).await?;
        write_half.flush().await?;

        let mut keepalive = tokio::time::interval(Duration::from_secs(20));
        keepalive.tick().await;
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = keepalive.tick() => {
                    if write_half.write_all(b": ping\n\n").await.is_err() {
                        break;
                    }
                    let _ = write_half.flush().await;
                }
                msg = rx.recv() => {
                    match msg {
                        Some(json_line) => {
                            let frame = format!("event: message\ndata: {json_line}\n\n");
                            if write_half.write_all(frame.as_bytes()).await.is_err() {
                                break;
                            }
                            let _ = write_half.flush().await;
                        }
                        None => break,
                    }
                }
            }
        }

        if let Ok(mut sse) = state.sse_channels.lock() {
            sse.remove(&session_id);
        }
        if let Ok(mut agents) = state.agents.lock()
            && let Some(a) = agents.get_mut(&session_id)
        {
            a.sse_active = false;
        }
        state.request_repaint();
        return Ok(());
    }

    // Legacy SSE message endpoint: POST /messages?sessionId=<id>
    if req.method == "POST" && path == "/messages" {
        let raw_key = extract_auth_key(&req.headers, query).unwrap_or_default();
        let key = match state.authenticate(&raw_key) {
            Ok(k) => k,
            Err(msg) => {
                let b = serde_json::to_vec(&json!({ "error": msg }))?;
                return write_http_response(&mut write_half, 401, "Unauthorized", "application/json; charset=utf-8", origin_echo, &[], &b).await;
            }
        };
        let session_id = query_param(query, "sessionId").unwrap_or("").to_owned();
        if session_id.is_empty() || state.is_session_revoked(&session_id) {
            let b = serde_json::to_vec(&json!({ "error": "Session invalid or disconnected" }))?;
            return write_http_response(&mut write_half, 401, "Unauthorized", "application/json; charset=utf-8", origin_echo, &[], &b).await;
        }
        let body = match tokio::time::timeout(Duration::from_secs(15), read_http_body(&mut reader, &req.headers)).await {
            Ok(Ok(b)) => b,
            Ok(Err((code, reason))) => {
                let b = serde_json::to_vec(&json!({ "error": reason }))?;
                return write_http_response(&mut write_half, code, reason, "application/json; charset=utf-8", origin_echo, &[], &b).await;
            }
            Err(_) => {
                let b = serde_json::to_vec(&json!({ "error": "Request body timeout" }))?;
                return write_http_response(&mut write_half, 408, "Request Timeout", "application/json; charset=utf-8", origin_echo, &[], &b).await;
            }
        };
        let Ok(val) = serde_json::from_slice::<Value>(&body) else {
            let b = serde_json::to_vec(&jsonrpc_err(Value::Null, -32700, "Parse error"))?;
            return write_http_response(&mut write_half, 400, "Bad Request", "application/json; charset=utf-8", origin_echo, &[], &b).await;
        };
        if let Some(reply) = handle_jsonrpc_request(&state, &key, &session_id, McpTransport::Sse, val).await {
            let line = serde_json::to_string(&reply)?;
            if let Ok(sse) = state.sse_channels.lock()
                && let Some(tx) = sse.get(&session_id)
            {
                let _ = tx.send(line);
            }
        }
        return write_http_response(&mut write_half, 202, "Accepted", "application/json; charset=utf-8", origin_echo, &[], b"").await;
    }

    // Streamable HTTP DELETE /mcp (authenticated)
    if req.method == "DELETE" && path == "/mcp" {
        let raw_key = extract_auth_key(&req.headers, query).unwrap_or_default();
        if let Err(msg) = state.authenticate(&raw_key) {
            let b = serde_json::to_vec(&json!({ "error": msg }))?;
            return write_http_response(&mut write_half, 401, "Unauthorized", "application/json; charset=utf-8", origin_echo, &[], &b).await;
        }
        if let Some(sid) = req.headers.get("mcp-session-id") {
            state.disconnect_agent(sid);
        }
        return write_http_response(&mut write_half, 204, "No Content", "text/plain", origin_echo, &[], b"").await;
    }

    // Streamable HTTP POST /mcp (auth BEFORE reading body)
    if req.method == "POST" && path == "/mcp" {
        let raw_key = extract_auth_key(&req.headers, query).unwrap_or_default();
        let key = match state.authenticate(&raw_key) {
            Ok(k) => k,
            Err(msg) => {
                let b = serde_json::to_vec(&json!({ "error": msg }))?;
                return write_http_response(&mut write_half, 401, "Unauthorized", "application/json; charset=utf-8", origin_echo, &[], &b).await;
            }
        };

        let body = match tokio::time::timeout(Duration::from_secs(15), read_http_body(&mut reader, &req.headers)).await {
            Ok(Ok(b)) => b,
            Ok(Err((code, reason))) => {
                let b = serde_json::to_vec(&json!({ "error": reason }))?;
                return write_http_response(&mut write_half, code, reason, "application/json; charset=utf-8", origin_echo, &[], &b).await;
            }
            Err(_) => {
                let b = serde_json::to_vec(&json!({ "error": "Request body timeout" }))?;
                return write_http_response(&mut write_half, 408, "Request Timeout", "application/json; charset=utf-8", origin_echo, &[], &b).await;
            }
        };

        let transport = McpTransport::from_header(req.headers.get("x-rct-transport").map(String::as_str));
        let Ok(val) = serde_json::from_slice::<Value>(&body) else {
            let b = serde_json::to_vec(&jsonrpc_err(Value::Null, -32700, "Parse error"))?;
            return write_http_response(&mut write_half, 400, "Bad Request", "application/json; charset=utf-8", origin_echo, &[], &b).await;
        };
        let is_init = val.get("method").and_then(Value::as_str) == Some("initialize");

        // Reuse a stable session ID for stateless requests without Mcp-Session-Id to prevent duplicate agent cards.
        let session_id = req
            .headers
            .get("mcp-session-id")
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| {
                if is_init {
                    Uuid::new_v4().to_string()
                } else {
                    format!("stateless:{}:{}", key.id, transport.label())
                }
            });
        if state.is_session_revoked(&session_id) {
            let b = serde_json::to_vec(&json!({ "error": "Session has been disconnected in RCT" }))?;
            return write_http_response(&mut write_half, 401, "Unauthorized", "application/json; charset=utf-8", origin_echo, &[], &b).await;
        }

        let extra = [("Mcp-Session-Id", session_id.as_str())];
        if let Value::Array(batch) = val {
            if batch.is_empty() {
                let b = serde_json::to_vec(&jsonrpc_err(Value::Null, -32600, "Empty batch"))?;
                return write_http_response(&mut write_half, 400, "Bad Request", "application/json; charset=utf-8", origin_echo, &extra, &b).await;
            }
            let mut replies = Vec::new();
            for item in batch {
                if let Some(reply) = handle_jsonrpc_request(&state, &key, &session_id, transport, item).await {
                    replies.push(reply);
                }
            }
            return if replies.is_empty() {
                write_http_response(&mut write_half, 202, "Accepted", "application/json; charset=utf-8", origin_echo, &extra, b"").await
            } else {
                let b = serde_json::to_vec(&Value::Array(replies))?;
                write_http_response(&mut write_half, 200, "OK", "application/json; charset=utf-8", origin_echo, &extra, &b).await
            };
        }

        let reply_opt = handle_jsonrpc_request(&state, &key, &session_id, transport, val).await;
        return match reply_opt {
            Some(reply) => {
                let b = serde_json::to_vec(&reply)?;
                write_http_response(&mut write_half, 200, "OK", "application/json; charset=utf-8", origin_echo, &extra, &b).await
            }
            None => {
                write_http_response(&mut write_half, 202, "Accepted", "application/json; charset=utf-8", origin_echo, &extra, b"").await
            }
        };
    }

    let b = serde_json::to_vec(&json!({ "error": "Not found" }))?;
    write_http_response(&mut write_half, 404, "Not Found", "application/json; charset=utf-8", origin_echo, &[], &b).await
}

// ─── Stdio Mode (`rct_rust --mcp`) with Live GUI Bridge & Headless Fallback ─

fn parse_stdio_args() -> (Option<String>, Option<u16>) {
    let args: Vec<String> = std::env::args().collect();
    let mut key = std::env::var("RCT_MCP_KEY").ok().filter(|s| !s.trim().is_empty());
    let mut port = std::env::var("RCT_MCP_URL")
        .ok()
        .and_then(|u| {
            let stripped = u
                .trim_start_matches("http://")
                .trim_start_matches("https://");
            let host_port = stripped.split('/').next()?;
            host_port.rsplit_once(':')?.1.parse::<u16>().ok()
        });

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--key" if i + 1 < args.len() => {
                key = Some(args[i + 1].clone());
                i += 2;
            }
            "--url" if i + 1 < args.len() => {
                let u = &args[i + 1];
                let stripped = u
                    .trim_start_matches("http://")
                    .trim_start_matches("https://");
                if let Some(hp) = stripped.split('/').next()
                    && let Some((_, p)) = hp.rsplit_once(':')
                    && let Ok(parsed) = p.parse::<u16>()
                {
                    port = Some(parsed);
                }
                i += 2;
            }
            _ => i += 1,
        }
    }
    (key, port)
}

fn forward_over_local_http(
    port: u16,
    raw_key: &str,
    session_id: &mut Option<String>,
    line: &str,
) -> Result<Option<String>> {
    use std::io::{BufRead as _, Read as _};
    let mut stream = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_secs(5),
    )?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(310)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let sid_header = session_id
        .as_deref()
        .map(|s| format!("Mcp-Session-Id: {s}\r\n"))
        .unwrap_or_default();
    let req = format!(
        "POST /mcp HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\n\
         Authorization: Bearer {raw_key}\r\n\
         X-RCT-Transport: stdio-bridge\r\n\
         {sid_header}\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {line}",
        line.len()
    );
    stream.write_all(req.as_bytes())?;
    stream.flush()?;

    let mut reader = std::io::BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line)?;
    let http_status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(500);
    let mut content_len = 0usize;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 {
            break;
        }
        let t = h.trim_end_matches(['\r', '\n']);
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => content_len = v.trim().parse().unwrap_or(0),
                "mcp-session-id" => {
                    let s = v.trim();
                    if !s.is_empty() {
                        *session_id = Some(s.to_owned());
                    }
                }
                _ => {}
            }
        }
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body)?;
    }
    if !(200..300).contains(&http_status) {
        let req_id = serde_json::from_str::<Value>(line)
            .ok()
            .and_then(|v| v.get("id").cloned())
            .unwrap_or(Value::Null);
        let msg = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| format!("HTTP {http_status} from RCT MCP server"));
        return Ok(Some(serde_json::to_string(&jsonrpc_err(req_id, -32001, msg))?));
    }
    if content_len == 0 {
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(&body).into_owned()))
}

pub fn run_stdio_mode() -> Result<()> {
    let (key_opt, port_opt) = parse_stdio_args();
    let raw_key = key_opt.ok_or_else(|| {
        anyhow::anyhow!("Missing MCP key. Pass --key <KEY> or set RCT_MCP_KEY env var.")
    })?;

    let data_dir = ProfileStore::default_data_dir();
    let cfg = McpConfig::load_from_dir(&data_dir);
    let port = port_opt.unwrap_or(cfg.port);

    let gui_reachable = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(250),
    )
    .is_ok();

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();

    if gui_reachable {
        let mut session_id: Option<String> = None;
        for line_res in stdin.lock().lines() {
            let line = line_res?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match forward_over_local_http(port, &raw_key, &mut session_id, trimmed) {
                Ok(Some(resp)) => {
                    writeln!(stdout, "{resp}")?;
                    stdout.flush()?;
                }
                Ok(None) => {}
                Err(e) => {
                    let req_id = serde_json::from_str::<Value>(trimmed)
                        .ok()
                        .and_then(|v| v.get("id").cloned())
                        .unwrap_or(Value::Null);
                    let err = jsonrpc_err(req_id, -32000, format!("Bridge error: {e}"));
                    writeln!(stdout, "{}", serde_json::to_string(&err)?)?;
                    stdout.flush()?;
                }
            }
        }
        return Ok(());
    }

    // Headless fallback: verify enabled + reload config before EVERY request so revocations apply immediately.
    if !cfg.enabled {
        bail!("MCP server is disabled in RCT settings");
    }
    cfg.authenticate(&raw_key)
        .map_err(|e| anyhow::anyhow!("MCP auth failed: {e}"))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let state = Arc::new(McpRuntimeState::new(data_dir.clone(), cfg, None));
    let session_id = Uuid::new_v4().to_string();

    for line_res in stdin.lock().lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let val: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => {
                let err = jsonrpc_err(Value::Null, -32700, "Parse error");
                writeln!(stdout, "{}", serde_json::to_string(&err)?)?;
                stdout.flush()?;
                continue;
            }
        };
        let req_id = val.get("id").cloned().unwrap_or(Value::Null);
        let fresh_cfg = McpConfig::load_from_dir(&data_dir);
        if !fresh_cfg.enabled {
            let err = jsonrpc_err(req_id, -32001, "MCP server is disabled in RCT settings");
            writeln!(stdout, "{}", serde_json::to_string(&err)?)?;
            stdout.flush()?;
            continue;
        }
        let key = match fresh_cfg.authenticate(&raw_key) {
            Ok(k) => k.clone(),
            Err(msg) => {
                let err = jsonrpc_err(req_id, -32001, msg);
                writeln!(stdout, "{}", serde_json::to_string(&err)?)?;
                stdout.flush()?;
                continue;
            }
        };
        state.reload_config(fresh_cfg);
        if let Some(reply) = runtime.block_on(handle_jsonrpc_request(
            &state,
            &key,
            &session_id,
            McpTransport::StdioHeadless,
            val,
        )) {
            writeln!(stdout, "{}", serde_json::to_string(&reply)?)?;
            stdout.flush()?;
        }
    }
    runtime.block_on(state.ssh_pool.evict_all());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_config::{McpPermissions, McpPreset};

    fn raw_http_call(
        port: u16,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (u16, HashMap<String, String>, String) {
        use std::io::{BufRead as _, Read as _};
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        req.push_str(body);
        s.write_all(req.as_bytes()).unwrap();
        s.flush().unwrap();

        let mut reader = std::io::BufReader::new(s);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).unwrap();
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let mut resp_headers = HashMap::new();
        let mut content_len = 0usize;
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).unwrap() == 0 {
                break;
            }
            let t = h.trim_end_matches(['\r', '\n']);
            if t.is_empty() {
                break;
            }
            if let Some((k, v)) = t.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                if kl == "content-length" {
                    content_len = v.trim().parse().unwrap_or(0);
                }
                resp_headers.insert(kl, v.trim().to_owned());
            }
        }
        let mut buf = vec![0u8; content_len];
        if content_len > 0 {
            reader.read_exact(&mut buf).unwrap();
        }
        (status, resp_headers, String::from_utf8_lossy(&buf).into_owned())
    }

    #[test]
    fn mcp_http_auth_tools_rbac_and_disconnect() {
        let dir = std::env::temp_dir().join(format!("rct_mcp_srv_test_{}", Uuid::new_v4()));
        let mut store = ProfileStore::open_in_dir(&dir).unwrap();
        store
            .upsert_profile(
                None,
                "Test VPS".to_owned(),
                "10.0.0.5".to_owned(),
                22,
                "root".to_owned(),
                "super-secret-password",
            )
            .unwrap();

        let mut cfg = McpConfig::default();
        let (_, raw_key) = cfg
            .create_key(
                store.vault(),
                "Claude Desktop".to_owned(),
                McpPermissions::from_preset(McpPreset::ReadOnly),
                None,
            )
            .unwrap();

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let state = Arc::new(McpRuntimeState::new(dir.clone(), cfg, None));
        let handle = McpServerHandle::start(&rt, Arc::clone(&state), 0).unwrap();
        let port = handle.bound_port();
        assert!(port > 0);

        // 1) /health -> 200
        let (st, _, body) = raw_http_call(port, "GET", "/health", &[], "");
        assert_eq!(st, 200);
        assert!(body.contains("rct-rust"));

        // 2) POST /mcp without auth -> 401
        let (st, _, _) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &[("Content-Type", "application/json; charset=utf-8")],
            r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        );
        assert_eq!(st, 401);

        // 3) initialize with valid key -> 200 + Mcp-Session-Id + registered agent
        let auth_hdr = format!("Bearer {raw_key}");
        let (st, hdrs, init_body) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json; charset=utf-8"),
                ("Authorization", &auth_hdr),
            ],
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"TestAgent","version":"1.2"}}}"#,
        );
        assert_eq!(st, 200);
        assert!(init_body.contains("rct-rust-mcp"));
        let sid = hdrs.get("mcp-session-id").expect("Mcp-Session-Id header").clone();
        let agents = state.connected_agents_snapshot();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].client_name, "TestAgent");

        // 4) tools/list -> 8 tools
        let (st, _, tools_body) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json; charset=utf-8"),
                ("Authorization", &auth_hdr),
                ("Mcp-Session-Id", &sid),
            ],
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
        );
        assert_eq!(st, 200);
        let tools_val: Value = serde_json::from_str(&tools_body).unwrap();
        assert_eq!(tools_val["result"]["tools"].as_array().unwrap().len(), 8);

        // 5) list_profiles returns profile without password leak
        let (st, _, prof_body) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json; charset=utf-8"),
                ("Authorization", &auth_hdr),
                ("Mcp-Session-Id", &sid),
            ],
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_profiles","arguments":{}}}"#,
        );
        assert_eq!(st, 200);
        assert!(prof_body.contains("Test VPS"));
        assert!(!prof_body.contains("super-secret-password"));

        // 6) ssh_exec denied on ReadOnly key + audit log records Denied
        let (st, _, exec_body) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json; charset=utf-8"),
                ("Authorization", &auth_hdr),
                ("Mcp-Session-Id", &sid),
            ],
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"ssh_exec","arguments":{"profile":"Test VPS","command":"whoami"}}}"#,
        );
        assert_eq!(st, 200);
        let exec_val: Value = serde_json::from_str(&exec_body).unwrap();
        assert_eq!(exec_val["result"]["isError"], true);
        assert!(
            state
                .audit_log_snapshot()
                .iter()
                .any(|e| e.tool == "ssh_exec" && e.status == McpAuditStatus::Denied)
        );

        // 7) Disconnect agent -> subsequent request returns 401
        state.disconnect_agent(&sid);
        assert!(state.connected_agents_snapshot().is_empty());
        let (st, _, _) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json; charset=utf-8"),
                ("Authorization", &auth_hdr),
                ("Mcp-Session-Id", &sid),
            ],
            r#"{"jsonrpc":"2.0","id":5,"method":"ping"}"#,
        );
        assert_eq!(st, 401);

        handle.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_agent_deduplication_stateless_and_reinit() {
        let dir = std::env::temp_dir().join(format!("rct_mcp_dedup_test_{}", Uuid::new_v4()));
        let store = ProfileStore::open_in_dir(&dir).unwrap();
        let mut cfg = McpConfig::default();
        let (_, raw_key) = cfg
            .create_key(
                store.vault(),
                "antigravity".to_owned(),
                McpPermissions::from_preset(McpPreset::ReadOnly),
                None,
            )
            .unwrap();

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let state = Arc::new(McpRuntimeState::new(dir.clone(), cfg, None));
        let handle = McpServerHandle::start(&rt, Arc::clone(&state), 0).unwrap();
        let port = handle.bound_port();
        let auth_hdr = format!("Bearer {raw_key}");

        // 1) 3 stateless calls without Mcp-Session-Id -> single card with requests_count == 3
        for i in 1..=3 {
            let (st, _, _) = raw_http_call(
                port,
                "POST",
                "/mcp",
                &[
                    ("Content-Type", "application/json; charset=utf-8"),
                    ("Authorization", &auth_hdr),
                ],
                &format!(r#"{{"jsonrpc":"2.0","id":{i},"method":"ping"}}"#),
            );
            assert_eq!(st, 200);
        }
        let agents = state.connected_agents_snapshot();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].requests_count, 3);

        // 2) 2 consecutive initialize calls from same client & key -> old ghost session replaced
        for i in 10..=11 {
            let (st, _, _) = raw_http_call(
                port,
                "POST",
                "/mcp",
                &[
                    ("Content-Type", "application/json; charset=utf-8"),
                    ("Authorization", &auth_hdr),
                ],
                &format!(
                    r#"{{"jsonrpc":"2.0","id":{i},"method":"initialize","params":{{"protocolVersion":"2025-03-26","clientInfo":{{"name":"Cursor","version":"1.0"}}}}}}"#
                ),
            );
            assert_eq!(st, 200);
        }
        let cursor_agents: Vec<_> = state
            .connected_agents_snapshot()
            .into_iter()
            .filter(|a| a.client_name == "Cursor")
            .collect();
        assert_eq!(cursor_agents.len(), 1);

        // 3) disconnect_all_agents clears and revokes all sessions including stateless
        state.disconnect_all_agents();
        assert!(state.connected_agents_snapshot().is_empty());

        let (st, _, _) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json; charset=utf-8"),
                ("Authorization", &auth_hdr),
            ],
            r#"{"jsonrpc":"2.0","id":99,"method":"ping"}"#,
        );
        assert_eq!(st, 401);

        // 4) DELETE /mcp without auth -> 401; Origin mismatch -> 403
        let (st, _, _) = raw_http_call(port, "DELETE", "/mcp", &[], "");
        assert_eq!(st, 401);
        let (st, _, _) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &[("Origin", "https://evil.example"), ("Authorization", &auth_hdr)],
            r#"{"jsonrpc":"2.0","id":100,"method":"ping"}"#,
        );
        assert_eq!(st, 403);

        // 5) JSON-RPC batch array with fresh session
        let (st, _, batch_body) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json; charset=utf-8"),
                ("Authorization", &auth_hdr),
                ("Mcp-Session-Id", "batch-session-1"),
            ],
            r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","id":2,"method":"ping"}]"#,
        );
        assert_eq!(st, 200);
        let batch_val: Value = serde_json::from_str(&batch_body).unwrap();
        assert_eq!(batch_val.as_array().unwrap().len(), 2);

        handle.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
