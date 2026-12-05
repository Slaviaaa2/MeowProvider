//! Engine lifecycle: spawn processes in their own group, stream their output, probe health, stop cleanly.

use std::{
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::{
    io::{AsyncBufReadExt as _, AsyncRead, BufReader},
    process::{Child, Command},
    runtime::Handle,
    sync::Notify,
};

use parking_lot::Mutex;

use crate::{
    config::{EngineConfig, EngineKind, expand_home, parse_env, split_args},
    ports,
    state::{EngineRuntime, EngineStatus, LogStream, Shared},
};


#[derive(Clone)]
pub struct Supervisor {
    pub shared: Arc<Shared>,
    rt: Handle,
    http: reqwest::Client,
    /// Serializes starts so concurrent on-demand requests launch an engine only once.
    start_lock: Arc<Mutex<()>>,
}

pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl CommandSpec {
    pub fn display(&self) -> String {
        let mut parts = vec![quote(&self.program)];
        parts.extend(self.args.iter().map(|a| quote(a)));
        parts.join(" ")
    }
}

fn quote(s: &str) -> String {
    if s.is_empty() {
        "''".into()
    } else if s.chars().any(|c| c.is_whitespace() || "\"'$`\\".contains(c)) {
        format!("'{}'", s.replace('\'', r"'\''"))
    } else {
        s.to_string()
    }
}

pub fn build_command(cfg: &EngineConfig) -> CommandSpec {
    let program = match cfg.binary.trim() {
        "" => cfg.kind.default_binary().to_string(),
        b => expand_home(b),
    };
    let host = match cfg.host.trim() {
        "" => "127.0.0.1".to_string(),
        h => h.to_string(),
    };
    let port = cfg.port.to_string();
    let model = expand_home(cfg.model.trim());
    let aliases = cfg.alias_list();
    let alias = cfg.primary_alias();
    let mut env = parse_env(&cfg.env);

    let mut args: Vec<String> = Vec::new();
    let s = |v: &str| v.to_string();
    match cfg.kind {
        EngineKind::LlamaCpp => {
            if !model.is_empty() {
                args.extend([s("-m"), model.clone()]);
            }
            args.extend([s("--host"), host.clone(), s("--port"), port.clone()]);
            if !aliases.is_empty() {
                args.extend([s("--alias"), alias.clone()]);
            }
        }
        EngineKind::Strata => {
            args.push(s("serve"));
            if !model.is_empty() {
                args.extend([s("--profile"), model.clone()]);
            }
            args.extend([s("--host"), host.clone(), s("--port"), port.clone()]);
        }
        EngineKind::Vllm => {
            args.push(s("serve"));
            if !model.is_empty() {
                args.push(model.clone());
            }
            args.extend([s("--host"), host.clone(), s("--port"), port.clone()]);
            if !aliases.is_empty() {
                args.push(s("--served-model-name"));
                args.extend(aliases.iter().cloned());
            }
        }
        EngineKind::Ollama => {
            args.push(s("serve"));
            env.push((s("OLLAMA_HOST"), format!("{host}:{port}")));
        }
        EngineKind::Sglang => {
            args.extend([s("-m"), s("sglang.launch_server")]);
            if !model.is_empty() {
                args.extend([s("--model-path"), model.clone()]);
            }
            args.extend([s("--host"), host.clone(), s("--port"), port.clone()]);
            if !aliases.is_empty() {
                args.extend([s("--served-model-name"), alias.clone()]);
            }
        }
        EngineKind::Custom | EngineKind::Remote => {}
    }
    for a in split_args(&cfg.args) {
        args.push(
            a.replace("{port}", &port)
                .replace("{host}", &host)
                .replace("{model}", &model)
                .replace("{alias}", &alias),
        );
    }
    CommandSpec { program, args, env }
}

/// Strips ANSI escape sequences and keeps the last carriage-return segment (progress bars).
pub fn clean_line(raw: &str) -> String {
    let seg = raw.trim_end_matches(['\r', '\n']);
    let seg = seg.rsplit('\r').next().unwrap_or(seg);
    let mut out = String::with_capacity(seg.len());
    let mut chars = seg.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            } else {
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// An on-demand process engine that is up, serves nothing and has been quiet past its idle limit.
fn idle_expired(cfg: &EngineConfig, rt: &EngineRuntime) -> bool {
    let limit = Duration::from_secs(u64::from(cfg.idle_stop_mins) * 60);
    cfg.kind.is_process()
        && cfg.on_demand
        && cfg.idle_stop_mins > 0
        && rt.inflight == 0
        && matches!(rt.status, EngineStatus::Ready | EngineStatus::Unhealthy)
        && rt.last_active.is_some_and(|t| t.elapsed() >= limit)
}

fn send_group_signal(pgid: u32, sig: libc::c_int) {
    if pgid > 1 {
        // SAFETY: plain syscall on a process group id we created.
        unsafe {
            libc::killpg(pgid as libc::pid_t, sig);
        }
    }
}

fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// Resident memory of every process in a process group, in KiB.
fn group_rss_kb(pgid: u32) -> u64 {
    let page_kb = (unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) / 1024) as u64;
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return 0;
    };
    let mut total = 0;
    for e in dir.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        // Fields after "(comm)": state ppid pgrp ...
        let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r) else {
            continue;
        };
        let pgrp = rest.split_whitespace().nth(2).and_then(|v| v.parse::<u32>().ok());
        if pgrp != Some(pgid) {
            continue;
        }
        if let Ok(statm) = std::fs::read_to_string(format!("/proc/{pid}/statm")) {
            total += statm
                .split_whitespace()
                .nth(1)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
                * page_kb;
        }
    }
    total
}

impl Supervisor {
    pub fn new(shared: Arc<Shared>, rt: Handle) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(2))
            .build()
            .expect("http client");
        Self {
            shared,
            rt,
            http,
            start_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn start(&self, id: &str) {
        let this = self.clone();
        let id = id.to_string();
        self.rt.spawn(async move {
            if let Err(err) = this.start_async(&id).await {
                this.shared.log(&id, LogStream::System, format!("start failed: {err}"));
                this.shared.with_engine(&id, |rt| rt.status = EngineStatus::Failed(err));
            }
        });
    }

    pub fn stop(&self, id: &str) {
        let notify = self.shared.engines.lock().get(id).and_then(|e| e.stop.clone());
        if let Some(n) = notify {
            n.notify_one();
        }
    }

    /// Longest a stop can take: the grace period, then SIGKILL.
    fn stop_wait(&self) -> Duration {
        self.shared.config.read().stop_grace() + Duration::from_secs(5)
    }

    pub fn restart(&self, id: &str) {
        let this = self.clone();
        let id = id.to_string();
        self.rt.spawn(async move {
            this.stop(&id);
            this.wait_inactive(&id, this.stop_wait()).await;
            this.start(&id);
        });
    }

    async fn wait_inactive(&self, id: &str, limit: Duration) {
        let deadline = Instant::now() + limit;
        while self.shared.engine_status(id).is_active() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Assigns a free port when the engine has none and persists it, so it stays stable.
    fn ensure_port(&self, id: &str) -> Result<EngineConfig, String> {
        let mut cfg = self.shared.config.write();
        let (start, end, gw_port) = (cfg.port_range_start, cfg.port_range_end, cfg.gateway.port);
        let taken: Vec<u16> = cfg
            .engines
            .iter()
            .filter(|e| e.id != id)
            .map(|e| e.port)
            .chain([gw_port])
            .collect();
        let engine = cfg
            .engines
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(|| "engine no longer exists".to_string())?;
        if engine.kind.is_process() && engine.port == 0 {
            engine.port = ports::find_free_port(start, end, &taken)
                .ok_or_else(|| format!("no free port in {start}-{end}"))?;
            let snapshot = engine.clone();
            let _ = cfg.save();
            drop(cfg);
            self.shared.config_changed();
            return Ok(snapshot);
        }
        Ok(engine.clone())
    }

    pub async fn start_async(&self, id: &str) -> Result<(), String> {
        // Held until the status is Starting; this fn never awaits, so the guard is never held across one.
        let _starting = self.start_lock.lock();
        if self.shared.engine_status(id).is_active() {
            return Ok(());
        }
        let cfg = self.ensure_port(id)?;
        let stop = Arc::new(Notify::new());

        if !cfg.kind.is_process() {
            if cfg.binary.trim().is_empty() || cfg.binary.trim() == "https://" {
                return Err("remote engine needs a base URL".into());
            }
            self.shared.with_engine(id, |rt| {
                rt.status = EngineStatus::Starting;
                rt.pid = None;
                rt.started_at = Some(Instant::now());
                rt.port = cfg.port;
                rt.command = cfg.base_url();
                rt.stop = Some(stop.clone());
                rt.push_log(LogStream::System, format!("connecting to {}", cfg.base_url()));
            });
            let this = self.clone();
            let id = id.to_string();
            self.rt.spawn(async move { this.watch(&id, None, stop).await });
            return Ok(());
        }

        if !ports::is_port_free(&cfg.host, cfg.port) {
            let who = ports::port_owner(cfg.port)
                .and_then(|o| Some(format!("{} (pid {})", o.process?, o.pid?)))
                .unwrap_or_else(|| "another process".into());
            return Err(format!("port {} is already in use by {who}", cfg.port));
        }

        let spec = build_command(&cfg);
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(false)
            .env("PYTHONUNBUFFERED", "1");
        // Inside the AppImage our bundled libraries must not leak into engines.
        if let Ok(orig) = std::env::var("MEOW_ORIG_LD_LIBRARY_PATH") {
            if orig.is_empty() {
                cmd.env_remove("LD_LIBRARY_PATH");
            } else {
                cmd.env("LD_LIBRARY_PATH", orig);
            }
        }
        // The service does not see the user's shell PATH; configured folders go first. Program
        // lookup uses this PATH too.
        let bin_dirs = self.shared.config.read().paths.bin_dirs();
        if !bin_dirs.is_empty() {
            let inherited = std::env::var_os("PATH").unwrap_or_default();
            let all = bin_dirs.into_iter().chain(std::env::split_paths(&inherited));
            if let Ok(path) = std::env::join_paths(all) {
                cmd.env("PATH", path);
            }
        }
        cmd.envs(spec.env.iter().map(|(k, v)| (k, v)));
        let workdir = expand_home(cfg.workdir.trim());
        if !workdir.is_empty() {
            cmd.current_dir(workdir);
        }
        // SAFETY: prctl is async-signal-safe; engines get SIGTERM if we die unexpectedly.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }

        let display = spec.display();
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("cannot run `{}`: {e}", spec.program))?;
        let pid = child.id();
        self.shared.with_engine(id, |rt| {
            rt.status = EngineStatus::Starting;
            rt.pid = pid;
            rt.started_at = Some(Instant::now());
            rt.port = cfg.port;
            rt.command = display.clone();
            rt.rss_kb = 0;
            rt.stop = Some(stop.clone());
            rt.push_log(LogStream::System, format!("$ {display}"));
        });
        if let Some(out) = child.stdout.take() {
            self.rt.spawn(pump(self.shared.clone(), id.to_string(), out, LogStream::Stdout));
        }
        if let Some(err) = child.stderr.take() {
            self.rt.spawn(pump(self.shared.clone(), id.to_string(), err, LogStream::Stderr));
        }
        let this = self.clone();
        let id = id.to_string();
        self.rt.spawn(async move { this.watch(&id, Some(child), stop).await });
        Ok(())
    }

    async fn probe(&self, cfg: &EngineConfig) -> Option<bool> {
        let url = format!("{}{}", cfg.base_url(), cfg.health_path());
        let mut req = self.http.get(url).timeout(Duration::from_secs(3));
        if !cfg.upstream_key.trim().is_empty() {
            req = req.bearer_auth(cfg.upstream_key.trim());
        }
        match req.send().await {
            // Any non-5xx answer means the server is up (401/404 included).
            Ok(resp) => Some(!resp.status().is_server_error()),
            Err(_) => None,
        }
    }

    async fn watch(&self, id: &str, mut child: Option<Child>, stop: Arc<Notify>) {
        let pid = child.as_ref().and_then(|c| c.id());
        let mut failures = 0u32;
        loop {
            let status = self.shared.engine_status(id);
            let interval = if status == EngineStatus::Starting {
                Duration::from_millis(1000)
            } else {
                Duration::from_secs(4)
            };
            let exited = async {
                match child.as_mut() {
                    Some(c) => c.wait().await.ok(),
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                exit = exited => {
                    if let Some(pid) = pid { send_group_signal(pid, libc::SIGTERM); }
                    let code = exit.and_then(|s| s.code());
                    self.shared.with_engine(id, |rt| {
                        rt.push_log(LogStream::System, match code {
                            Some(c) => format!("process exited with code {c}"),
                            None => "process terminated by signal".into(),
                        });
                        rt.status = EngineStatus::Exited(code);
                    });
                    break;
                }
                _ = stop.notified() => {
                    self.shared.with_engine(id, |rt| {
                        rt.status = EngineStatus::Stopping;
                        rt.push_log(LogStream::System, "stopping…");
                    });
                    if let (Some(c), Some(pid)) = (child.as_mut(), pid) {
                        send_group_signal(pid, libc::SIGTERM);
                        let grace = self.shared.config.read().stop_grace();
                        if tokio::time::timeout(grace, c.wait()).await.is_err() {
                            self.shared.log(id, LogStream::System, "grace period over, sending SIGKILL");
                            send_group_signal(pid, libc::SIGKILL);
                            let _ = c.wait().await;
                        }
                        // Reap stragglers still holding the group.
                        send_group_signal(pid, libc::SIGKILL);
                    }
                    self.shared.with_engine(id, |rt| {
                        rt.status = EngineStatus::Stopped;
                        rt.push_log(LogStream::System, "stopped");
                    });
                    break;
                }
                _ = tokio::time::sleep(interval) => {
                    let Some(cfg) = self.shared.config.read().engine(id).cloned() else {
                        self.stop(id);
                        continue;
                    };
                    let healthy = self.probe(&cfg).await;
                    let rss = pid.map(group_rss_kb).unwrap_or(0);
                    let idle = self.shared.with_engine(id, |rt| {
                        rt.rss_kb = rss;
                        match (&rt.status, healthy) {
                            (EngineStatus::Starting | EngineStatus::Unhealthy, Some(true)) => {
                                failures = 0;
                                if rt.status == EngineStatus::Starting {
                                    let secs = rt.started_at.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
                                    rt.push_log(LogStream::System, format!("ready after {secs:.1}s"));
                                    rt.last_active = Some(Instant::now());
                                }
                                rt.status = EngineStatus::Ready;
                            }
                            (EngineStatus::Ready, Some(true)) => failures = 0,
                            (EngineStatus::Ready, _) => {
                                failures += 1;
                                if failures >= 3 {
                                    rt.status = EngineStatus::Unhealthy;
                                    rt.push_log(LogStream::System, "health check failing");
                                }
                            }
                            _ => {}
                        }
                        idle_expired(&cfg, rt)
                    });
                    if idle {
                        self.shared.log(
                            id,
                            LogStream::System,
                            format!("idle for {} min, stopping until the next request", cfg.idle_stop_mins),
                        );
                        self.stop(id);
                    }
                }
            }
        }
        self.shared.with_engine(id, |rt| {
            rt.pid = None;
            rt.stop = None;
            rt.rss_kb = 0;
        });
    }

    /// Starts the engine if needed (stopping others in swap mode) and waits until it is ready.
    pub async fn ensure_ready(&self, id: &str) -> Result<(), String> {
        match self.shared.engine_status(id) {
            EngineStatus::Ready | EngineStatus::Unhealthy => return Ok(()),
            EngineStatus::Starting => {}
            status => {
                if status == EngineStatus::Stopping {
                    // E.g. an idle stop still in progress: let it finish, then start again.
                    self.wait_inactive(id, self.stop_wait()).await;
                }
                let swap = self.shared.config.read().gateway.swap_mode;
                if swap {
                    let others: Vec<String> = {
                        let cfg = self.shared.config.read();
                        let engines = self.shared.engines.lock();
                        cfg.engines
                            .iter()
                            .filter(|e| e.id != id && e.kind.is_process())
                            .filter(|e| engines.get(&e.id).is_some_and(|r| r.status.is_active()))
                            .map(|e| e.id.clone())
                            .collect()
                    };
                    for other in &others {
                        self.shared.log(other, LogStream::System, format!("swap: stopping for {id}"));
                        self.stop(other);
                    }
                    for other in &others {
                        self.wait_inactive(other, self.stop_wait()).await;
                    }
                }
                self.shared.log(id, LogStream::System, "on-demand start");
                self.start_async(id).await?;
            }
        }
        let deadline = Instant::now() + self.shared.config.read().start_timeout();
        loop {
            match self.shared.engine_status(id) {
                EngineStatus::Ready | EngineStatus::Unhealthy => return Ok(()),
                EngineStatus::Starting => {}
                other => return Err(format!("engine is {}", other.label().to_lowercase())),
            }
            if Instant::now() > deadline {
                return Err("timed out waiting for engine".into());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// Synchronous teardown for app exit: TERM every group, wait briefly, then KILL.
    pub fn shutdown_all_blocking(&self) {
        let pids: Vec<u32> = self.shared.engines.lock().values().filter_map(|e| e.pid).collect();
        for pid in &pids {
            send_group_signal(*pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while pids.iter().any(|p| pid_alive(*p)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        for pid in &pids {
            send_group_signal(*pid, libc::SIGKILL);
        }
    }

    pub fn autostart(&self) {
        let ids: Vec<String> = self
            .shared
            .config
            .read()
            .engines
            .iter()
            .filter(|e| e.autostart)
            .map(|e| e.id.clone())
            .collect();
        for id in ids {
            self.start(&id);
        }
    }
}

async fn pump(shared: Arc<Shared>, id: String, stream: impl AsyncRead + Unpin, kind: LogStream) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::with_capacity(512);
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let line = clean_line(&String::from_utf8_lossy(&buf));
                if !line.trim().is_empty() {
                    shared.log(&id, kind, line);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_llama_command() {
        let cfg = EngineConfig {
            kind: EngineKind::LlamaCpp,
            binary: "/opt/llama-server".into(),
            model: "/m/q.gguf".into(),
            aliases: "qwen".into(),
            port: 18001,
            args: "-c 8192 -ngl 99 --api-key-file {model}.key".into(),
            ..Default::default()
        };
        let spec = build_command(&cfg);
        assert_eq!(spec.program, "/opt/llama-server");
        assert_eq!(
            spec.args,
            [
                "-m", "/m/q.gguf", "--host", "127.0.0.1", "--port", "18001", "--alias", "qwen", "-c",
                "8192", "-ngl", "99", "--api-key-file", "/m/q.gguf.key"
            ]
        );
    }

    #[test]
    fn builds_strata_and_ollama_commands() {
        let strata = build_command(&EngineConfig {
            kind: EngineKind::Strata,
            model: "/p.json".into(),
            port: 9000,
            ..Default::default()
        });
        assert_eq!(strata.program, "strata");
        assert_eq!(strata.args, ["serve", "--profile", "/p.json", "--host", "127.0.0.1", "--port", "9000"]);

        let ollama = build_command(&EngineConfig {
            kind: EngineKind::Ollama,
            port: 11500,
            ..Default::default()
        });
        assert_eq!(ollama.args, ["serve"]);
        assert!(ollama.env.contains(&("OLLAMA_HOST".into(), "127.0.0.1:11500".into())));
    }

    #[test]
    fn idle_stop_needs_on_demand_quiet_and_nothing_in_flight() {
        let cfg = EngineConfig {
            kind: EngineKind::Custom,
            on_demand: true,
            idle_stop_mins: 10,
            ..Default::default()
        };
        let ago = |mins: u64| Instant::now().checked_sub(Duration::from_secs(mins * 60));
        let mut rt = EngineRuntime {
            status: EngineStatus::Ready,
            last_active: ago(11),
            ..Default::default()
        };
        assert!(idle_expired(&cfg, &rt));

        rt.inflight = 1;
        assert!(!idle_expired(&cfg, &rt), "a long stream keeps it awake");
        rt.inflight = 0;
        rt.last_active = ago(9);
        assert!(!idle_expired(&cfg, &rt));
        rt.last_active = ago(11);
        rt.status = EngineStatus::Starting;
        assert!(!idle_expired(&cfg, &rt));
        rt.status = EngineStatus::Unhealthy;
        assert!(idle_expired(&cfg, &rt));

        for off in [
            EngineConfig { on_demand: false, ..cfg.clone() },
            EngineConfig { idle_stop_mins: 0, ..cfg.clone() },
            EngineConfig { kind: EngineKind::Remote, ..cfg.clone() },
        ] {
            assert!(!idle_expired(&off, &rt));
        }
    }

    #[tokio::test]
    async fn finds_executables_in_configured_folders() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("meow-bin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("meow-test-tool");
        std::fs::write(&tool, "#!/bin/sh\necho \"from $0\"\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut cfg = crate::config::AppConfig {
            engines: vec![EngineConfig {
                id: "t".into(),
                kind: EngineKind::Custom,
                binary: "meow-test-tool".into(),
                port: 39051,
                ..Default::default()
            }],
            ..Default::default()
        };
        cfg.paths.bin_dirs = vec![dir.display().to_string()];
        let shared = Shared::new(cfg);
        let sup = Supervisor::new(shared.clone(), Handle::current());
        // A fork in a parallel test can briefly hold the fresh file open (ETXTBSY): retry.
        let mut started = Err(String::new());
        for _ in 0..20 {
            started = sup.start_async("t").await;
            if started.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        started.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let logs: Vec<String> = shared.engines.lock()["t"].logs.iter().map(|l| l.text.clone()).collect();
        assert!(logs.iter().any(|l| l.contains("meow-test-tool")), "{logs:?}");
        sup.stop("t");
        sup.wait_inactive("t", Duration::from_secs(5)).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleans_ansi_and_progress() {
        assert_eq!(clean_line("\u{1b}[32mINFO\u{1b}[0m ok\n"), "INFO ok");
        assert_eq!(clean_line("10%\r50%\r100%\n"), "100%");
    }

    #[tokio::test]
    async fn runs_and_stops_a_custom_process() {
        let shared = Shared::new(crate::config::AppConfig {
            engines: vec![EngineConfig {
                id: "t".into(),
                kind: EngineKind::Custom,
                binary: "sh".into(),
                args: "-c 'echo hello; exec sleep 30'".into(),
                port: 0,
                ..Default::default()
            }],
            port_range_start: 39000,
            port_range_end: 39100,
            ..Default::default()
        });
        let sup = Supervisor::new(shared.clone(), Handle::current());
        // Avoid persisting the auto-assigned port into the real config during tests.
        shared.config.write().engines[0].port = 39050;
        sup.start_async("t").await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(shared.engine_status("t"), EngineStatus::Starting);
        let has_hello = shared.engines.lock()["t"].logs.iter().any(|l| l.text == "hello");
        assert!(has_hello);
        sup.stop("t");
        sup.wait_inactive("t", Duration::from_secs(5)).await;
        assert_eq!(shared.engine_status("t"), EngineStatus::Stopped);
    }
}
