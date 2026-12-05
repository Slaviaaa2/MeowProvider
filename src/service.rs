//! The background service (`meow-provider daemon`): owns the gateway, the engines and the GPU
//! poller, so closing the window changes nothing for clients.
//!
//! The window starts it on demand: as the systemd user unit `meow-provider.service` (written on
//! launch to run the newest build, enabled to start at login), or, without systemd, as a detached
//! process. Under systemd the service runs a plain copy of the binary
//! (`~/.local/share/meow-provider/bin/meow-provider`) rather than the AppImage, so no FUSE mount
//! has to outlive it.

use std::{
    fs,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::{
    signal::unix::{SignalKind, signal},
    sync::Notify,
};

use crate::{
    config::{AppConfig, config_dir, data_dir},
    control::Service,
    desktop,
    gateway::Gateway,
    gpu,
    state::Shared,
    supervisor::Supervisor,
    version::Build,
};

pub const UNIT: &str = "meow-provider.service";
const UNIT_MARKER: &str = "# Managed by MeowProvider";
const TARGET_PREFIX: &str = "# Target=";
const BUILD_PREFIX: &str = "# Build=";
/// Set in the unit so the service knows systemd supervises it.
const SYSTEMD_ENV: &str = "MEOW_PROVIDER_SYSTEMD";

pub fn socket_path() -> PathBuf {
    dirs::runtime_dir().unwrap_or_else(config_dir).join("meow-provider.sock")
}

pub fn under_systemd() -> bool {
    std::env::var_os(SYSTEMD_ENV).is_some()
}

pub fn reachable() -> bool {
    std::os::unix::net::UnixStream::connect(socket_path()).is_ok()
}

/// `meow-provider daemon`: serves until SIGTERM/SIGINT or a shutdown request, then stops engines.
pub fn run_daemon() -> i32 {
    let path = socket_path();
    if reachable() {
        eprintln!("meow-provider: service already running ({})", path.display());
        return 0;
    }
    let _ = fs::remove_file(&path);
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name("meow-rt")
        .enable_all()
        .build()
        .expect("tokio runtime");
    let handle = runtime.handle().clone();
    let listener = match runtime.block_on(async { tokio::net::UnixListener::bind(&path) }) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("meow-provider: cannot listen on {}: {err}", path.display());
            return 1;
        }
    };
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));

    let shared = Shared::new(AppConfig::load());
    let sup = Supervisor::new(shared.clone(), handle.clone());
    let gw = Gateway::new(shared.clone(), sup.clone(), handle);
    if shared.config.read().gateway.autostart {
        gw.restart();
    }
    sup.autostart();
    gpu::spawn_poller(shared.clone());

    let shutdown = Arc::new(Notify::new());
    let service = Arc::new(Service {
        shared,
        sup: sup.clone(),
        gw,
        started: Instant::now(),
        shutdown: shutdown.clone(),
    });
    eprintln!("meow-provider: service ready on {}", path.display());
    runtime.block_on(async move {
        let server = tokio::spawn(service.serve(listener));
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
            // Let the reply to the shutdown request go out first.
            _ = shutdown.notified() => tokio::time::sleep(Duration::from_millis(100)).await,
        }
        server.abort();
    });
    let _ = fs::remove_file(&path);
    eprintln!("meow-provider: stopping engines");
    sup.shutdown_all_blocking();
    0
}

/// How the window got a running service.
#[derive(Debug, PartialEq)]
pub enum Started {
    AlreadyRunning,
    Systemd,
    Detached,
}

/// Points the systemd unit at this build unless it already runs a newer one. Returns whether
/// the service is managed by systemd from here.
fn adopt_this_build() -> bool {
    let Some(target) = desktop::launch_target() else {
        return false;
    };
    if !systemd_available() {
        return false;
    }
    if let Err(err) = install_unit(&target) {
        eprintln!("meow-provider: systemd unit not updated: {err}");
    }
    true
}

/// Makes sure a service is running and reachable; blocks up to ~15 s.
pub fn ensure_running() -> Result<Started, String> {
    let target = desktop::launch_target();
    let systemd = adopt_this_build();
    if reachable() {
        return Ok(Started::AlreadyRunning);
    }
    let started = if systemd && systemctl(&["enable", "--now", UNIT]).is_ok() {
        Started::Systemd
    } else {
        spawn_detached(target)?;
        Started::Detached
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if reachable() {
            return Ok(started);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!("service did not come up (see {})", log_hint(&started)))
}

fn log_hint(started: &Started) -> String {
    match started {
        Started::Systemd => format!("journalctl --user -u {UNIT}"),
        _ => data_dir().join("service.log").display().to_string(),
    }
}

/// Restarts the service on the newest build, waiting for the old process (and its engines) to finish.
pub fn restart(systemd: bool, old_pid: u32) -> Result<Started, String> {
    if systemd {
        // Install first: restarting before the copy is replaced would bring the old build back.
        adopt_this_build();
        systemctl(&["restart", UNIT])?;
    } else {
        wait_exit(old_pid, Duration::from_secs(30));
    }
    ensure_running()
}

pub fn wait_exit(pid: u32, limit: Duration) {
    let deadline = Instant::now() + limit;
    while Path::new(&format!("/proc/{pid}")).exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn systemd_available() -> bool {
    std::env::var("MEOW_PROVIDER_SERVICE").as_deref() != Ok("detached")
        && Command::new("systemctl")
            .args(["--user", "show-environment"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
}

fn systemctl(args: &[&str]) -> Result<(), String> {
    let out = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("systemctl: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("systemctl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

fn spawn_detached(target: Option<PathBuf>) -> Result<(), String> {
    let exe = target
        .or_else(|| std::env::current_exe().ok())
        .ok_or("cannot locate the meow-provider executable")?;
    let dir = data_dir();
    let _ = fs::create_dir_all(&dir);
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("service.log"))
        .map_err(|e| format!("service log: {e}"))?;
    let mut cmd = Command::new(exe);
    cmd.arg("daemon")
        .env_remove(SYSTEMD_ENV)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    // SAFETY: setsid is async-signal-safe; it detaches the service from this terminal/session.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| format!("start service: {e}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// systemd ExecStart quoting for one argument.
fn unit_arg(path: &Path) -> String {
    let s = path.to_string_lossy().replace('%', "%%").replace('$', "$$");
    if s.chars().any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | ';')) {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s
    }
}

pub fn render_unit(target: &Path, exe: &Path, build: &Build) -> String {
    format!(
        "{UNIT_MARKER}: rewritten on launch to run the newest build.\n\
         {TARGET_PREFIX}{target}\n\
         {BUILD_PREFIX}{build_time} {build_label}\n\
         [Unit]\n\
         Description=MeowProvider gateway and inference engines\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={exec} daemon\n\
         Environment={SYSTEMD_ENV}=1\n\
         Restart=on-failure\n\
         RestartSec=3\n\
         KillMode=mixed\n\
         TimeoutStopSec=30\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        target = target.display(),
        build_time = build.time,
        build_label = build.label(),
        exec = unit_arg(exe),
    )
}

/// Copies the running binary to a stable path for the unit to execute.
fn install_binary() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dest = data_dir().join("bin/meow-provider");
    if exe == dest || fs::read(&dest).ok() == Some(fs::read(&exe)?) {
        return Ok(dest);
    }
    fs::create_dir_all(dest.parent().expect("has parent"))?;
    // Replace atomically: a running service keeps its (now deleted) inode until restarted.
    let tmp = dest.with_extension("tmp");
    fs::copy(&exe, &tmp)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
    fs::rename(&tmp, &dest)?;
    Ok(dest)
}

/// Build time recorded in a unit we wrote; 0 for units from before builds were stamped.
fn unit_build_time(unit: &str) -> u64 {
    unit.lines()
        .find_map(|l| l.strip_prefix(BUILD_PREFIX))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

/// Adopts this build for the user unit unless it already runs a newer one or was hand-written.
fn install_unit(target: &Path) -> std::io::Result<()> {
    let path = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("systemd/user")
        .join(UNIT);
    let ours = Build::current();
    if let Ok(existing) = fs::read_to_string(&path) {
        if !existing.starts_with(UNIT_MARKER) || unit_build_time(&existing) > ours.time {
            return Ok(());
        }
    }
    let exe = install_binary()?;
    if desktop::write_if_changed(&path, render_unit(target, &exe, &ours).as_bytes())? {
        let _ = systemctl(&["daemon-reload"]);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_quotes_exec_and_records_target() {
        let target = Path::new("/home/me/Apps/Meow.AppImage");
        let build = Build { version: "0.1.0".into(), commit: "abc1234".into(), time: 1_765_000_000 };
        let unit = render_unit(target, Path::new("/home/me/My Data/meow%1/meow-provider"), &build);
        assert!(unit.starts_with(UNIT_MARKER));
        assert!(unit.contains("# Target=/home/me/Apps/Meow.AppImage\n"));
        assert!(unit.contains("ExecStart=\"/home/me/My Data/meow%%1/meow-provider\" daemon\n"));
        assert_eq!(unit_build_time(&unit), build.time);
        assert_eq!(unit_build_time("# Managed by MeowProvider\n[Unit]\n"), 0, "pre-stamp units count as oldest");
        let plain = render_unit(target, Path::new("/opt/meow/meow-provider"), &build);
        assert!(plain.contains("ExecStart=/opt/meow/meow-provider daemon\n"));
    }
}
