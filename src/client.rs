//! The window's handle on the background service.
//!
//! One worker task owns the connection: it applies actions in the order the UI issued them and
//! keeps the local [`Shared`] mirror in sync, reconnecting whenever the service comes back.
//!
//! Updates: on connecting, the worker compares the service's build with its own. An older
//! service is restarted on this build right away when no engine is running; otherwise the
//! window offers the update. Restarts bring back the engines that were running before.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use tokio::{
    runtime::Handle,
    sync::{Notify, mpsc},
};

use crate::{
    config::AppConfig,
    control::{Conn, PROTO, Request, Response, ServiceInfo, SyncCursor, apply_delta},
    service,
    state::{GatewayStatus, Shared},
    version::{Build, Relation},
};

#[derive(Clone, Debug, Default)]
pub struct ServiceState {
    pub connected: bool,
    /// At least one sync has landed since connecting.
    pub synced: bool,
    pub info: Option<ServiceInfo>,
    /// When `info` was received (its uptime counts from here).
    pub since: Option<Instant>,
    /// A service operation in progress, e.g. "Restarting service…".
    pub busy: Option<&'static str>,
    pub error: Option<String>,
    /// How the connected service's build relates to this window's.
    pub relation: Option<Relation>,
    /// When the service was last switched to this build.
    pub updated_at: Option<Instant>,
}

impl ServiceState {
    /// Config writes are only safe between identical builds.
    pub fn config_writable(&self) -> bool {
        self.connected && self.relation == Some(Relation::Same)
    }
}

/// This window can install itself as the service (release builds and AppImages, not `cargo run`).
pub fn can_update() -> bool {
    crate::desktop::launch_target().is_some()
}

enum Cmd {
    Rpc(Request),
    StartService,
    StopService,
    RestartService,
}

#[derive(Clone)]
pub struct Backend {
    tx: mpsc::UnboundedSender<Cmd>,
    state: Arc<Mutex<ServiceState>>,
    selected: Arc<Mutex<Option<u64>>>,
    wake: Arc<Notify>,
}

impl Backend {
    pub fn spawn(mirror: Arc<Shared>, rt: &Handle) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let this = Self {
            tx,
            state: Arc::default(),
            selected: Arc::default(),
            wake: Arc::default(),
        };
        let worker = Worker {
            mirror,
            state: this.state.clone(),
            selected: this.selected.clone(),
            wake: this.wake.clone(),
            conn: None,
            cur: SyncCursor::default(),
            restore: Vec::new(),
            auto_update: AutoUpdate::Pending,
        };
        rt.spawn(worker.run(rx));
        this
    }

    pub fn state(&self) -> ServiceState {
        self.state.lock().clone()
    }

    /// Blocks until the first sync after connecting, or `limit`.
    pub fn wait_synced(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if self.state.lock().synced {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    fn rpc(&self, req: Request) {
        self.send(Cmd::Rpc(req));
    }

    pub fn start(&self, id: &str) {
        self.rpc(Request::Start { id: id.into() });
    }

    pub fn stop(&self, id: &str) {
        self.rpc(Request::Stop { id: id.into() });
    }

    pub fn restart(&self, id: &str) {
        self.rpc(Request::Restart { id: id.into() });
    }

    pub fn clear_logs(&self, id: &str) {
        self.rpc(Request::ClearLogs { id: id.into() });
    }

    pub fn clear_requests(&self) {
        self.rpc(Request::ClearRequests);
    }

    pub fn set_config(&self, config: AppConfig) {
        self.rpc(Request::SetConfig { config });
    }

    pub fn gateway_restart(&self) {
        self.rpc(Request::GatewayRestart);
    }

    pub fn gateway_stop(&self) {
        self.rpc(Request::GatewayStop);
    }

    pub fn start_service(&self) {
        self.send(Cmd::StartService);
    }

    pub fn stop_service(&self) {
        self.send(Cmd::StopService);
    }

    pub fn restart_service(&self) {
        self.send(Cmd::RestartService);
    }

    /// The request whose full record (headers, bodies) the mirror should hold.
    pub fn select_request(&self, id: Option<u64>) {
        let mut sel = self.selected.lock();
        if *sel != id {
            *sel = id;
            drop(sel);
            self.wake.notify_one();
        }
    }
}

#[derive(PartialEq)]
enum AutoUpdate {
    /// Not decided yet for this window.
    Pending,
    Due,
    /// Done, attempted or declined; never retried (a failed update must not loop).
    Settled,
}

struct Worker {
    mirror: Arc<Shared>,
    state: Arc<Mutex<ServiceState>>,
    selected: Arc<Mutex<Option<u64>>>,
    wake: Arc<Notify>,
    conn: Option<Conn>,
    cur: SyncCursor,
    /// Engines to start again once a restarted service has synced.
    restore: Vec<String>,
    auto_update: AutoUpdate,
}

impl Worker {
    fn update(&self, f: impl FnOnce(&mut ServiceState)) {
        f(&mut self.state.lock());
        self.mirror.bump();
    }

    fn disconnect(&mut self) {
        self.conn = None;
        // Live state is unknown while offline; keep config and request history for reading.
        self.mirror.engines.lock().clear();
        *self.mirror.gateway.lock() = GatewayStatus::default();
        self.mirror.gpus.lock().clear();
        self.update(|s| {
            s.connected = false;
            s.synced = false;
        });
    }

    async fn connect(&mut self) {
        let Ok(mut conn) = Conn::connect(&service::socket_path()).await else {
            return self.disconnect();
        };
        match conn.call(&Request::Hello { build: Some(Build::current()) }).await {
            Ok(Response::Hello(info)) => {
                let compatible = info.proto == PROTO;
                let relation = info.build.relation_to(&Build::current());
                self.update(|s| {
                    s.connected = compatible;
                    s.error = (!compatible).then(|| {
                        format!("The running service is an incompatible build ({}) — restart it", info.version)
                    });
                    s.relation = Some(relation);
                    s.info = Some(info);
                    s.since = Some(Instant::now());
                });
                // A (re)started service has fresh counters: resync everything.
                self.cur = SyncCursor {
                    req_epoch: u64::MAX,
                    ..SyncCursor::default()
                };
                self.conn = Some(conn);
            }
            _ => self.disconnect(),
        }
    }

    async fn call(&mut self, req: &Request) -> Option<Response> {
        let conn = self.conn.as_mut()?;
        match conn.call(req).await {
            Ok(resp) => Some(resp),
            Err(_) => {
                self.disconnect();
                None
            }
        }
    }

    async fn sync(&mut self) {
        if !self.state.lock().connected {
            return;
        }
        let selected = *self.selected.lock();
        if self.cur.selected != selected {
            self.cur.selected = selected;
            self.cur.selected_rev = 0;
            self.cur.version = 0; // force a delta even if nothing else changed
        }
        match self.call(&Request::Sync(self.cur.clone())).await {
            Some(Response::Sync(delta)) => {
                apply_delta(&self.mirror, &mut self.cur, *delta);
                if !self.state.lock().synced {
                    self.update(|s| s.synced = true);
                    self.after_first_sync().await;
                }
            }
            Some(Response::Error { message }) => self.update(|s| s.error = Some(message)),
            _ => {}
        }
    }

    fn active_engines(&self) -> Vec<String> {
        self.mirror
            .engines
            .lock()
            .iter()
            .filter(|(_, rt)| rt.status.is_active() && rt.status != crate::state::EngineStatus::Stopping)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Restores engines after a restart and decides whether to update an older service.
    async fn after_first_sync(&mut self) {
        for id in std::mem::take(&mut self.restore) {
            if !self.mirror.engine_status(&id).is_active() {
                let _ = self.call(&Request::Start { id }).await;
            }
        }
        if self.auto_update == AutoUpdate::Pending {
            let older = self.state.lock().relation == Some(Relation::ServiceOlder);
            self.auto_update = if older && can_update() && self.active_engines().is_empty() {
                AutoUpdate::Due
            } else {
                AutoUpdate::Settled
            };
        }
    }

    async fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Rpc(req) => {
                let state = self.state();
                if !state.connected {
                    return self.update(|s| s.error = Some("The service is not running".into()));
                }
                let set_config = matches!(req, Request::SetConfig { .. });
                if set_config && !state.config_writable() {
                    // Older services would drop settings they do not know; the mirror reloads.
                    self.cur.config_rev = 0;
                    return self.update(|s| {
                        s.error = Some(
                            "Not saved: the service runs a different build. Update it first (banner above or Settings → Service)."
                                .into(),
                        )
                    });
                }
                match self.call(&req).await {
                    Some(Response::Error { message }) => {
                        if set_config {
                            self.cur.config_rev = 0;
                        }
                        self.update(|s| s.error = Some(message))
                    }
                    Some(_) => self.update(|s| s.error = None),
                    None => {}
                }
            }
            Cmd::StartService => {
                self.update(|s| s.busy = Some("Starting service…"));
                let res = tokio::task::spawn_blocking(service::ensure_running).await;
                self.finish(res.map_err(|e| e.to_string()).and_then(|r| r.map(|_| ())));
            }
            Cmd::StopService => {
                let pid = self.state.lock().info.as_ref().map(|i| i.pid);
                self.update(|s| s.busy = Some("Stopping service…"));
                let _ = self.call(&Request::Shutdown).await;
                self.disconnect();
                if let Some(pid) = pid {
                    let _ = tokio::task::spawn_blocking(move || service::wait_exit(pid, Duration::from_secs(30))).await;
                }
                self.update(|s| {
                    s.busy = None;
                    s.info = None;
                });
            }
            Cmd::RestartService => {
                let Some(info) = self.state.lock().info.clone() else {
                    return Box::pin(self.handle(Cmd::StartService)).await;
                };
                let updating = self.state.lock().relation == Some(Relation::ServiceOlder) && can_update();
                self.update(|s| s.busy = Some(if updating { "Updating service…" } else { "Restarting service…" }));
                self.restore = self.active_engines();
                if !info.systemd {
                    let _ = self.call(&Request::Shutdown).await;
                }
                self.disconnect();
                let res = tokio::task::spawn_blocking(move || service::restart(info.systemd, info.pid))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map(|_| ()));
                if updating && res.is_ok() {
                    self.update(|s| s.updated_at = Some(Instant::now()));
                }
                self.finish(res);
            }
        }
    }

    fn state(&self) -> ServiceState {
        self.state.lock().clone()
    }

    fn finish(&self, res: Result<(), String>) {
        self.update(|s| {
            s.busy = None;
            s.error = res.err();
        });
        self.wake.notify_one();
    }

    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Cmd>) {
        let mut pending = Vec::new();
        loop {
            if self.conn.is_none() {
                self.connect().await;
            }
            pending.extend(std::iter::from_fn(|| rx.try_recv().ok()));
            for cmd in pending.drain(..) {
                self.handle(cmd).await;
            }
            self.sync().await;
            if self.auto_update == AutoUpdate::Due {
                self.auto_update = AutoUpdate::Settled;
                self.handle(Cmd::RestartService).await;
                continue;
            }

            let idle = if self.conn.is_some() { 150 } else { 1000 };
            tokio::select! {
                cmd = rx.recv() => match cmd {
                    Some(cmd) => pending.push(cmd),
                    None => return,
                },
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(idle)) => {}
            }
        }
    }
}
