use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use chrono::{DateTime, Local};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::config::AppConfig;

pub const MAX_LOG_LINES: usize = 5000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum EngineStatus {
    Stopped,
    Starting,
    Ready,
    Unhealthy,
    Stopping,
    Exited(Option<i32>),
    Failed(String),
}

impl EngineStatus {
    pub fn label(&self) -> String {
        match self {
            EngineStatus::Stopped => "Stopped".into(),
            EngineStatus::Starting => "Starting".into(),
            EngineStatus::Ready => "Ready".into(),
            EngineStatus::Unhealthy => "Unhealthy".into(),
            EngineStatus::Stopping => "Stopping".into(),
            EngineStatus::Exited(Some(code)) => format!("Exited ({code})"),
            EngineStatus::Exited(None) => "Killed".into(),
            EngineStatus::Failed(_) => "Failed".into(),
        }
    }

    /// A process (or remote connection) is alive and owned by us.
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            EngineStatus::Starting | EngineStatus::Ready | EngineStatus::Unhealthy | EngineStatus::Stopping
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogStream {
    Stdout,
    Stderr,
    System,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LogLine {
    pub time: DateTime<Local>,
    pub stream: LogStream,
    pub text: String,
}

pub struct EngineRuntime {
    pub status: EngineStatus,
    pub pid: Option<u32>,
    pub started_at: Option<Instant>,
    pub port: u16,
    pub command: String,
    pub logs: VecDeque<LogLine>,
    /// Lines ever pushed, and how many times the buffer was cleared: cursors for log sync.
    pub log_total: u64,
    pub log_epoch: u64,
    pub rss_kb: u64,
    pub requests: u64,
    pub errors: u64,
    /// Gateway requests currently routed here (still streaming included).
    pub inflight: u32,
    /// Last request start/end or becoming ready: the idle-stop clock.
    pub last_active: Option<Instant>,
    pub stop: Option<Arc<Notify>>,
}

impl Default for EngineRuntime {
    fn default() -> Self {
        Self {
            status: EngineStatus::Stopped,
            pid: None,
            started_at: None,
            port: 0,
            command: String::new(),
            logs: VecDeque::new(),
            log_total: 0,
            log_epoch: 0,
            rss_kb: 0,
            requests: 0,
            errors: 0,
            inflight: 0,
            last_active: None,
            stop: None,
        }
    }
}

impl EngineRuntime {
    pub fn push_log(&mut self, stream: LogStream, text: impl Into<String>) {
        if self.logs.len() >= MAX_LOG_LINES {
            self.logs.pop_front();
        }
        self.logs.push_back(LogLine {
            time: Local::now(),
            stream,
            text: text.into(),
        });
        self.log_total += 1;
    }

    pub fn clear_logs(&mut self) {
        self.logs.clear();
        self.log_epoch += 1;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestState {
    Pending,
    Streaming,
    Done,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestRecord {
    pub id: u64,
    /// `RequestLog::rev` at the last change, so clients can fetch only what changed.
    #[serde(default)]
    pub rev: u64,
    pub time: DateTime<Local>,
    pub method: String,
    pub path: String,
    pub client: String,
    pub key_name: Option<String>,
    pub model: Option<String>,
    pub engine_id: Option<String>,
    pub engine_name: Option<String>,
    pub upstream: Option<String>,
    pub state: RequestState,
    pub status: Option<u16>,
    pub stream: bool,
    pub ttfb_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub req_headers: Vec<(String, String)>,
    pub req_body: String,
    pub req_bytes: usize,
    pub resp_headers: Vec<(String, String)>,
    pub resp_body: String,
    pub resp_bytes: usize,
    /// Assistant text reassembled from a streamed (SSE) response.
    pub resp_text: Option<String>,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub error: Option<String>,
}

impl RequestRecord {
    pub fn new(id: u64, method: String, path: String, client: String) -> Self {
        Self {
            id,
            rev: 0,
            time: Local::now(),
            method,
            path,
            client,
            key_name: None,
            model: None,
            engine_id: None,
            engine_name: None,
            upstream: None,
            state: RequestState::Pending,
            status: None,
            stream: false,
            ttfb_ms: None,
            duration_ms: None,
            req_headers: Vec::new(),
            req_body: String::new(),
            req_bytes: 0,
            resp_headers: Vec::new(),
            resp_body: String::new(),
            resp_bytes: 0,
            resp_text: None,
            prompt_tokens: None,
            completion_tokens: None,
            error: None,
        }
    }

    pub fn is_error(&self) -> bool {
        self.state == RequestState::Error || self.status.is_some_and(|s| s >= 400)
    }

    /// The record without headers and bodies, for list views.
    pub fn light(&self) -> Self {
        Self {
            req_headers: Vec::new(),
            req_body: String::new(),
            resp_headers: Vec::new(),
            resp_body: String::new(),
            resp_text: None,
            ..self.clone()
        }
    }
}

/// Cheap row view of a request for list rendering (no bodies).
#[derive(Clone, Debug)]
pub struct RequestSummary {
    pub id: u64,
    pub time: DateTime<Local>,
    pub method: String,
    pub path: String,
    pub model: Option<String>,
    pub engine_name: Option<String>,
    pub key_name: Option<String>,
    pub state: RequestState,
    pub status: Option<u16>,
    pub stream: bool,
    pub duration_ms: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub is_error: bool,
}

#[derive(Default)]
pub struct RequestLog {
    pub records: VecDeque<RequestRecord>,
    pub next_id: u64,
    pub total: u64,
    pub errors: u64,
    pub completion_tokens: u64,
    pub prompt_tokens: u64,
    /// Bumped on every change / on every clear.
    pub rev: u64,
    pub epoch: u64,
}

impl RequestLog {
    pub fn clear(&mut self) {
        self.records.clear();
        self.epoch += 1;
        self.rev += 1;
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GatewayStatus {
    pub running: bool,
    pub addr: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GpuInfo {
    pub name: String,
    pub mem_used_mb: u64,
    pub mem_total_mb: u64,
    pub util_pct: u32,
    pub temp_c: u32,
}

pub struct Shared {
    pub config: RwLock<AppConfig>,
    pub engines: Mutex<HashMap<String, EngineRuntime>>,
    pub requests: Mutex<RequestLog>,
    pub gateway: Mutex<GatewayStatus>,
    pub gpus: Mutex<Vec<GpuInfo>>,
    version: AtomicU64,
    config_rev: AtomicU64,
}

impl Shared {
    pub fn new(config: AppConfig) -> Arc<Self> {
        Arc::new(Self {
            config: RwLock::new(config),
            engines: Mutex::new(HashMap::new()),
            requests: Mutex::new(RequestLog::default()),
            gateway: Mutex::new(GatewayStatus::default()),
            gpus: Mutex::new(Vec::new()),
            version: AtomicU64::new(1),
            config_rev: AtomicU64::new(1),
        })
    }

    /// Marks state as changed so the UI re-renders on its next tick.
    pub fn bump(&self) {
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    /// Marks the config as changed (synced to connected UIs).
    pub fn config_changed(&self) {
        self.config_rev.fetch_add(1, Ordering::Relaxed);
        self.bump();
    }

    pub fn config_rev(&self) -> u64 {
        self.config_rev.load(Ordering::Relaxed)
    }

    pub fn with_engine<R>(&self, id: &str, f: impl FnOnce(&mut EngineRuntime) -> R) -> R {
        let mut engines = self.engines.lock();
        let rt = engines.entry(id.to_string()).or_default();
        let r = f(rt);
        drop(engines);
        self.bump();
        r
    }

    pub fn engine_status(&self, id: &str) -> EngineStatus {
        self.engines
            .lock()
            .get(id)
            .map(|e| e.status.clone())
            .unwrap_or(EngineStatus::Stopped)
    }

    /// Counts a request routed to engine `id`; it stays in flight until the guard drops.
    pub fn begin_engine_request(self: &Arc<Self>, id: &str) -> EngineActivity {
        self.with_engine(id, |rt| {
            rt.requests += 1;
            rt.inflight += 1;
            rt.last_active = Some(Instant::now());
        });
        EngineActivity { shared: self.clone(), id: id.to_string() }
    }

    pub fn log(&self, id: &str, stream: LogStream, text: impl Into<String>) {
        self.with_engine(id, |rt| rt.push_log(stream, text));
    }

    pub fn new_request(&self, method: String, path: String, client: String) -> u64 {
        let max = self.config.read().gateway.max_records.max(10);
        let mut log = self.requests.lock();
        log.next_id += 1;
        log.total += 1;
        log.rev += 1;
        let (id, rev) = (log.next_id, log.rev);
        while log.records.len() >= max {
            log.records.pop_front();
        }
        let mut record = RequestRecord::new(id, method, path, client);
        record.rev = rev;
        log.records.push_back(record);
        drop(log);
        self.bump();
        id
    }

    pub fn update_request<R>(&self, id: u64, f: impl FnOnce(&mut RequestRecord) -> R) -> Option<R> {
        let mut log = self.requests.lock();
        log.rev += 1;
        let rev = log.rev;
        let r = log.records.iter_mut().rev().find(|r| r.id == id).map(|r| {
            r.rev = rev;
            f(r)
        });
        drop(log);
        self.bump();
        r
    }

    pub fn request_summaries(&self) -> Vec<RequestSummary> {
        self.requests
            .lock()
            .records
            .iter()
            .map(|r| RequestSummary {
                id: r.id,
                time: r.time,
                method: r.method.clone(),
                path: r.path.clone(),
                model: r.model.clone(),
                engine_name: r.engine_name.clone(),
                key_name: r.key_name.clone(),
                state: r.state,
                status: r.status,
                stream: r.stream,
                duration_ms: r.duration_ms,
                completion_tokens: r.completion_tokens,
                is_error: r.is_error(),
            })
            .collect()
    }

    pub fn request(&self, id: u64) -> Option<RequestRecord> {
        self.requests
            .lock()
            .records
            .iter()
            .rev()
            .find(|r| r.id == id)
            .cloned()
    }
}

pub struct EngineActivity {
    shared: Arc<Shared>,
    id: String,
}

impl Drop for EngineActivity {
    fn drop(&mut self) {
        self.shared.with_engine(&self.id, |rt| {
            rt.inflight = rt.inflight.saturating_sub(1);
            rt.last_active = Some(Instant::now());
        });
    }
}
