//! Control protocol between the background service and the window.
//!
//! Newline-delimited JSON over a unix socket. The window keeps a local mirror of the service's
//! [`Shared`] state, updated by incremental [`Delta`]s (logs and requests are sent by cursor, so
//! steady polling stays cheap), and sends every action as a [`Request`].

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::Notify,
};

use crate::{
    config::AppConfig,
    gateway::Gateway,
    state::{EngineStatus, GatewayStatus, GpuInfo, LogLine, MAX_LOG_LINES, RequestRecord, Shared},
    supervisor::Supervisor,
    version::Build,
};

/// Bumped whenever the wire format changes incompatibly.
pub const PROTO: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// `build` identifies the client; services from before it existed ignore the field.
    Hello {
        #[serde(default)]
        build: Option<Build>,
    },
    Sync(SyncCursor),
    Start { id: String },
    Stop { id: String },
    Restart { id: String },
    ClearLogs { id: String },
    ClearRequests,
    SetConfig { config: AppConfig },
    GatewayRestart,
    GatewayStop,
    Shutdown,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    Hello(ServiceInfo),
    Sync(Box<Delta>),
    Unchanged,
    Ok,
    Error { message: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServiceInfo {
    pub proto: u32,
    pub version: String,
    /// Absent from services built before builds were stamped.
    #[serde(default)]
    pub build: Build,
    pub pid: u32,
    /// The build the service runs (AppImage or binary path).
    pub exe: String,
    pub uptime_secs: u64,
    /// Supervised by the systemd user unit (vs. a detached process).
    pub systemd: bool,
}

impl ServiceInfo {
    /// The build label, also for services from before builds were stamped.
    pub fn build_label(&self) -> String {
        if self.build.version.is_empty() {
            Build { version: self.version.clone(), ..Build::default() }.label()
        } else {
            self.build.label()
        }
    }
}

/// What the client already has.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SyncCursor {
    pub version: u64,
    pub config_rev: u64,
    /// Engine id → (log epoch, log total).
    pub logs: HashMap<String, (u64, u64)>,
    pub req_epoch: u64,
    pub req_rev: u64,
    /// Request whose full record (headers, bodies) the client wants.
    pub selected: Option<u64>,
    pub selected_rev: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Delta {
    pub version: u64,
    pub config: Option<(u64, AppConfig)>,
    pub engines: Vec<EngineSnapshot>,
    pub gateway: GatewayStatus,
    pub gpus: Vec<GpuInfo>,
    pub requests: RequestsDelta,
    pub selected: Option<RequestRecord>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct EngineSnapshot {
    pub id: String,
    pub status: EngineStatus,
    pub pid: Option<u32>,
    pub uptime_ms: Option<u64>,
    pub port: u16,
    pub command: String,
    pub rss_kb: u64,
    pub requests: u64,
    pub errors: u64,
    pub log_epoch: u64,
    pub log_total: u64,
    /// Drop local lines before appending `logs`.
    pub log_reset: bool,
    pub logs: Vec<LogLine>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct RequestsDelta {
    pub epoch: u64,
    pub rev: u64,
    /// Records below this id were evicted.
    pub oldest_id: u64,
    pub next_id: u64,
    pub total: u64,
    pub errors: u64,
    pub completion_tokens: u64,
    pub prompt_tokens: u64,
    /// Records changed since the cursor, without bodies.
    pub records: Vec<RequestRecord>,
}

// ---------------------------------------------------------------------------------------------
// Service side

pub fn build_delta(shared: &Shared, cur: &SyncCursor) -> Delta {
    let version = shared.version();
    let config_rev = shared.config_rev();
    let config = (config_rev != cur.config_rev).then(|| (config_rev, shared.config.read().clone()));

    let engines = shared
        .engines
        .lock()
        .iter()
        .map(|(id, rt)| {
            let first = rt.log_total - rt.logs.len() as u64;
            let (log_reset, skip) = match cur.logs.get(id) {
                Some(&(epoch, total)) if epoch == rt.log_epoch && total >= first && total <= rt.log_total => {
                    (false, (total - first) as usize)
                }
                _ => (true, 0),
            };
            EngineSnapshot {
                id: id.clone(),
                status: rt.status.clone(),
                pid: rt.pid,
                uptime_ms: rt.started_at.map(|t| t.elapsed().as_millis() as u64),
                port: rt.port,
                command: rt.command.clone(),
                rss_kb: rt.rss_kb,
                requests: rt.requests,
                errors: rt.errors,
                log_epoch: rt.log_epoch,
                log_total: rt.log_total,
                log_reset,
                logs: rt.logs.iter().skip(skip).cloned().collect(),
            }
        })
        .collect();

    let log = shared.requests.lock();
    let fresh = log.epoch != cur.req_epoch;
    let requests = RequestsDelta {
        epoch: log.epoch,
        rev: log.rev,
        oldest_id: log.records.front().map_or(log.next_id + 1, |r| r.id),
        next_id: log.next_id,
        total: log.total,
        errors: log.errors,
        completion_tokens: log.completion_tokens,
        prompt_tokens: log.prompt_tokens,
        records: log
            .records
            .iter()
            .filter(|r| fresh || r.rev > cur.req_rev)
            .map(RequestRecord::light)
            .collect(),
    };
    let selected = cur.selected.and_then(|id| {
        log.records
            .iter()
            .rev()
            .find(|r| r.id == id && r.rev != cur.selected_rev)
            .cloned()
    });
    drop(log);

    Delta {
        version,
        config,
        engines,
        gateway: shared.gateway.lock().clone(),
        gpus: shared.gpus.lock().clone(),
        requests,
        selected,
    }
}

pub struct Service {
    pub shared: Arc<Shared>,
    pub sup: Supervisor,
    pub gw: Arc<Gateway>,
    pub started: Instant,
    pub shutdown: Arc<Notify>,
}

impl Service {
    /// `client` is the build the connection said hello with.
    fn handle(&self, req: Request, client: &mut Option<Build>) -> Response {
        match req {
            Request::Hello { build } => {
                *client = build;
                Response::Hello(self.info())
            }
            Request::Sync(cur) => {
                if cur.version == self.shared.version() && cur.version != 0 {
                    Response::Unchanged
                } else {
                    Response::Sync(Box::new(build_delta(&self.shared, &cur)))
                }
            }
            Request::Start { id } => {
                self.sup.start(&id);
                Response::Ok
            }
            Request::Stop { id } => {
                self.sup.stop(&id);
                Response::Ok
            }
            Request::Restart { id } => {
                self.sup.restart(&id);
                Response::Ok
            }
            Request::ClearLogs { id } => {
                self.shared.with_engine(&id, |rt| rt.clear_logs());
                Response::Ok
            }
            Request::ClearRequests => {
                self.shared.requests.lock().clear();
                self.shared.bump();
                Response::Ok
            }
            Request::SetConfig { config } => {
                let ours = Build::current();
                if client.as_ref() != Some(&ours) {
                    let theirs = client.as_ref().map_or_else(|| "an older build".to_string(), Build::label);
                    return Response::Error {
                        message: format!(
                            "Not saved: this window is {theirs} but the service runs {}. Open the newest MeowProvider and update the service.",
                            ours.label()
                        ),
                    };
                }
                *self.shared.config.write() = config;
                self.shared.config_changed();
                match self.shared.config.read().save() {
                    Ok(()) => Response::Ok,
                    Err(err) => Response::Error { message: format!("could not save config: {err}") },
                }
            }
            Request::GatewayRestart => {
                self.gw.restart();
                Response::Ok
            }
            Request::GatewayStop => {
                self.gw.stop();
                Response::Ok
            }
            Request::Shutdown => {
                self.shutdown.notify_one();
                Response::Ok
            }
        }
    }

    fn info(&self) -> ServiceInfo {
        ServiceInfo {
            proto: PROTO,
            version: env!("CARGO_PKG_VERSION").into(),
            build: Build::current(),
            pid: std::process::id(),
            exe: crate::desktop::launch_target()
                .or_else(|| std::env::current_exe().ok())
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            uptime_secs: self.started.elapsed().as_secs(),
            systemd: crate::service::under_systemd(),
        }
    }

    /// Accepts control connections until the task is dropped.
    pub async fn serve(self: Arc<Self>, listener: UnixListener) {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let this = self.clone();
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                let mut client = None;
                while let Ok(Some(line)) = lines.next_line().await {
                    let resp = match serde_json::from_str::<Request>(&line) {
                        Ok(req) => this.handle(req, &mut client),
                        Err(err) => Response::Error { message: format!("bad request: {err}") },
                    };
                    let mut out = serde_json::to_vec(&resp).unwrap_or_default();
                    out.push(b'\n');
                    if write.write_all(&out).await.is_err() {
                        break;
                    }
                }
            });
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Client side

/// One request/response connection to the service.
pub struct Conn {
    lines: tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
    write: tokio::net::unix::OwnedWriteHalf,
}

impl Conn {
    pub async fn connect(path: &Path) -> std::io::Result<Self> {
        let (read, write) = UnixStream::connect(path).await?.into_split();
        Ok(Self {
            lines: BufReader::new(read).lines(),
            write,
        })
    }

    pub async fn call(&mut self, req: &Request) -> Result<Response, String> {
        let mut out = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        out.push(b'\n');
        self.write.write_all(&out).await.map_err(|e| e.to_string())?;
        let line = self
            .lines
            .next_line()
            .await
            .map_err(|e| e.to_string())?
            .ok_or("service closed the connection")?;
        serde_json::from_str(&line).map_err(|e| format!("bad response: {e}"))
    }
}

/// Applies a delta to the local mirror and advances the cursor.
pub fn apply_delta(mirror: &Shared, cur: &mut SyncCursor, delta: Delta) {
    cur.version = delta.version;
    if let Some((rev, config)) = delta.config {
        *mirror.config.write() = config;
        cur.config_rev = rev;
    }

    {
        let mut engines = mirror.engines.lock();
        let live: HashSet<&str> = delta.engines.iter().map(|e| e.id.as_str()).collect();
        engines.retain(|id, _| live.contains(id.as_str()));
        cur.logs.retain(|id, _| live.contains(id.as_str()));
        for snap in delta.engines {
            let rt = engines.entry(snap.id.clone()).or_default();
            rt.status = snap.status;
            rt.pid = snap.pid;
            rt.started_at = snap
                .uptime_ms
                .and_then(|ms| Instant::now().checked_sub(Duration::from_millis(ms)));
            rt.port = snap.port;
            rt.command = snap.command;
            rt.rss_kb = snap.rss_kb;
            rt.requests = snap.requests;
            rt.errors = snap.errors;
            if snap.log_reset {
                rt.logs.clear();
            }
            rt.logs.extend(snap.logs);
            while rt.logs.len() > MAX_LOG_LINES {
                rt.logs.pop_front();
            }
            rt.log_epoch = snap.log_epoch;
            rt.log_total = snap.log_total;
            cur.logs.insert(snap.id, (snap.log_epoch, snap.log_total));
        }
    }

    *mirror.gateway.lock() = delta.gateway;
    *mirror.gpus.lock() = delta.gpus;

    {
        let d = delta.requests;
        let mut log = mirror.requests.lock();
        if d.epoch != cur.req_epoch {
            log.records.clear();
            cur.selected_rev = 0;
        }
        while log.records.front().is_some_and(|r| r.id < d.oldest_id) {
            log.records.pop_front();
        }
        for rec in d.records {
            if cur.selected == Some(rec.id) && rec.rev != cur.selected_rev {
                cur.selected_rev = 0;
            }
            match log.records.binary_search_by_key(&rec.id, |r| r.id) {
                // Keep the full copy of the selected record unless a newer one is on its way.
                Ok(i) if cur.selected == Some(rec.id) && log.records[i].rev == rec.rev => {}
                Ok(i) => log.records[i] = rec,
                Err(i) => log.records.insert(i, rec),
            }
        }
        if let Some(full) = delta.selected {
            cur.selected_rev = full.rev;
            if let Ok(i) = log.records.binary_search_by_key(&full.id, |r| r.id) {
                log.records[i] = full;
            }
        }
        log.next_id = d.next_id;
        log.total = d.total;
        log.errors = d.errors;
        log.completion_tokens = d.completion_tokens;
        log.prompt_tokens = d.prompt_tokens;
        log.epoch = d.epoch;
        log.rev = d.rev;
        cur.req_epoch = d.epoch;
        cur.req_rev = d.rev;
    }
    mirror.bump();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::LogStream;

    fn sync(src: &Shared, mirror: &Shared, cur: &mut SyncCursor) {
        // Round-trip through JSON like the real socket does.
        let json = serde_json::to_string(&build_delta(src, cur)).unwrap();
        apply_delta(mirror, cur, serde_json::from_str(&json).unwrap());
    }

    fn texts(shared: &Shared, id: &str) -> Vec<String> {
        shared.engines.lock()[id].logs.iter().map(|l| l.text.clone()).collect()
    }

    #[test]
    fn mirrors_logs_requests_and_config_incrementally() {
        let src = Shared::new(AppConfig::default());
        let mirror = Shared::new(AppConfig::default());
        let mut cur = SyncCursor::default();

        src.log("a", LogStream::Stdout, "one");
        src.log("a", LogStream::Stderr, "two");
        let r1 = src.new_request("POST".into(), "/v1/chat".into(), "c".into());
        src.update_request(r1, |r| {
            r.req_body = "secret body".into();
            r.status = Some(200);
        });
        src.config.write().gateway.port = 9911;
        src.config_changed();
        sync(&src, &mirror, &mut cur);

        assert_eq!(texts(&mirror, "a"), ["one", "two"]);
        assert_eq!(mirror.config.read().gateway.port, 9911);
        let rec = mirror.request(r1).unwrap();
        assert_eq!(rec.status, Some(200));
        assert!(rec.req_body.is_empty(), "list sync carries no bodies");

        // Selecting fetches the full record once.
        cur.selected = Some(r1);
        sync(&src, &mirror, &mut cur);
        assert_eq!(mirror.request(r1).unwrap().req_body, "secret body");
        let delta = build_delta(&src, &cur);
        assert!(delta.selected.is_none() && delta.requests.records.is_empty() && delta.config.is_none());
        assert!(delta.engines.iter().all(|e| e.logs.is_empty() && !e.log_reset));

        // Only new lines travel; clears propagate.
        src.log("a", LogStream::Stdout, "three");
        let r2 = src.new_request("GET".into(), "/v1/models".into(), "c".into());
        sync(&src, &mirror, &mut cur);
        assert_eq!(texts(&mirror, "a"), ["one", "two", "three"]);
        assert_eq!(mirror.request_summaries().iter().map(|r| r.id).collect::<Vec<_>>(), [r1, r2]);
        assert_eq!(mirror.request(r1).unwrap().req_body, "secret body", "full copy kept");

        src.with_engine("a", |rt| rt.clear_logs());
        src.log("a", LogStream::Stdout, "fresh");
        src.requests.lock().clear();
        src.bump();
        sync(&src, &mirror, &mut cur);
        assert_eq!(texts(&mirror, "a"), ["fresh"]);
        assert!(mirror.request_summaries().is_empty());

        // Engines that disappear are dropped.
        src.engines.lock().remove("a");
        src.bump();
        sync(&src, &mirror, &mut cur);
        assert!(mirror.engines.lock().is_empty());
    }

    #[tokio::test]
    async fn refuses_config_from_a_different_build() {
        let shared = Shared::new(AppConfig::default());
        let sup = Supervisor::new(shared.clone(), tokio::runtime::Handle::current());
        let service = Service {
            gw: Gateway::new(shared.clone(), sup.clone(), tokio::runtime::Handle::current()),
            shared,
            sup,
            started: Instant::now(),
            shutdown: Arc::new(Notify::new()),
        };
        let set = || Request::SetConfig { config: AppConfig::default() };
        let mut client = None;
        // An old window says hello without a build: it must not overwrite settings it does not know.
        let hello: Request = serde_json::from_str(r#"{"op":"hello"}"#).unwrap();
        let Response::Hello(info) = service.handle(hello, &mut client) else { panic!() };
        assert_eq!(info.build, Build::current());
        assert!(matches!(service.handle(set(), &mut client), Response::Error { .. }));

        let older = Build { time: 1, ..Build::current() };
        service.handle(Request::Hello { build: Some(older) }, &mut client);
        assert!(matches!(service.handle(set(), &mut client), Response::Error { .. }));
        // (The matching-build path saves to the real config file, so it is not exercised here.)
    }

    #[test]
    fn evicted_requests_are_dropped() {
        let mut cfg = AppConfig::default();
        cfg.gateway.max_records = 10;
        let src = Shared::new(cfg.clone());
        let mirror = Shared::new(cfg);
        let mut cur = SyncCursor::default();
        for _ in 0..5 {
            src.new_request("GET".into(), "/".into(), "c".into());
        }
        sync(&src, &mirror, &mut cur);
        for _ in 0..12 {
            src.new_request("GET".into(), "/".into(), "c".into());
        }
        sync(&src, &mirror, &mut cur);
        let ids: Vec<u64> = mirror.request_summaries().iter().map(|r| r.id).collect();
        assert_eq!(ids, (8..=17).collect::<Vec<_>>());
        assert_eq!(mirror.requests.lock().total, 17);
    }
}
