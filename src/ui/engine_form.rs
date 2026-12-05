//! Add / edit form for an engine. Plain struct owned by [`AppView`]; inputs notify it on change
//! so the command preview stays live.

use std::path::{Path, PathBuf};

use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::AppView;
use crate::config::{AppConfig, EngineConfig, EngineKind, PathsConfig, expand_home};

/// Suggestions shown per field; a folder full of models must not flood the form.
const MAX_SUGGESTIONS: usize = 40;

pub struct EngineForm {
    pub editing: Option<String>,
    pub kind: EngineKind,
    pub name: Entity<InputState>,
    pub binary: Entity<InputState>,
    pub model: Entity<InputState>,
    pub aliases: Entity<InputState>,
    pub host: Entity<InputState>,
    pub port: Entity<InputState>,
    pub workdir: Entity<InputState>,
    pub health: Entity<InputState>,
    pub upstream_key: Entity<InputState>,
    pub idle_stop: Entity<InputState>,
    pub args: Entity<TextareaState>,
    pub env: Entity<TextareaState>,
    pub overrides: Entity<TextareaState>,
    pub autostart: bool,
    pub on_demand: bool,
    pub enabled: bool,
    pub show_advanced: bool,
    pub error: Option<String>,
    pub detected_bins: Vec<String>,
    pub detected_models: Vec<(String, String)>,
    paths: PathsConfig,
    _subs: Vec<Subscription>,
}

/// Looks in the configured executable folders first, then this process's PATH.
fn which(bin: &str, extra: &[PathBuf]) -> Option<String> {
    if bin.is_empty() {
        return None;
    }
    if bin.contains('/') {
        let p = Path::new(bin);
        return p.is_file().then(|| bin.to_string());
    }
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    extra
        .iter()
        .cloned()
        .chain(std::env::split_paths(&inherited))
        .map(|d| d.join(bin))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

pub fn executable_exists(bin: &str, paths: &PathsConfig) -> bool {
    which(&expand_home(bin), &paths.bin_dirs()).is_some()
}

fn detect_binaries(kind: EngineKind, paths: &PathsConfig) -> Vec<String> {
    let extra = paths.bin_dirs();
    let which = |bin: &str| which(bin, &extra);
    let home = dirs::home_dir().unwrap_or_default();
    let mut found: Vec<String> = Vec::new();
    let mut push = |p: Option<String>| {
        if let Some(p) = p {
            if !found.contains(&p) {
                found.push(p);
            }
        }
    };
    match kind {
        EngineKind::LlamaCpp => {
            push(which("llama-server"));
            for cand in [
                home.join("llama.cpp/build/bin/llama-server"),
                home.join(".local/bin/llama-server"),
                PathBuf::from("/usr/local/bin/llama-server"),
                PathBuf::from("/opt/llama.cpp/llama-server"),
            ] {
                push(cand.is_file().then(|| cand.to_string_lossy().into_owned()));
            }
        }
        EngineKind::Remote | EngineKind::Custom => {}
        k => push(which(k.default_binary())),
    }
    found
}

/// Collects paths under `dir` (up to `depth` levels down) that `want` accepts, skipping hidden entries.
fn scan(dir: &Path, depth: usize, found: &mut Vec<PathBuf>, want: &dyn Fn(&Path) -> bool) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if found.len() >= MAX_SUGGESTIONS {
            return;
        }
        if e.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = e.path();
        if want(&path) {
            found.push(path);
        } else if depth > 0 && path.is_dir() {
            scan(&path, depth - 1, found, want);
        }
    }
}

/// A loadable GGUF: not a projector, and only the first part of a split model.
fn is_model_gguf(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    name.ends_with(".gguf") && !name.contains("mmproj") && (!name.contains("-of-") || name.contains("-00001-of-"))
}

fn detect_models(kind: EngineKind, paths: &PathsConfig) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut found = Vec::new();
    match kind {
        EngineKind::LlamaCpp => {
            for dir in paths.model_dirs() {
                scan(&dir, 3, &mut found, &|p| p.is_file() && is_model_gguf(p));
            }
        }
        EngineKind::Vllm | EngineKind::Sglang => {
            for dir in paths.model_dirs() {
                if dir.join("config.json").is_file() {
                    found.push(dir.clone());
                }
                scan(&dir, 2, &mut found, &|p| p.join("config.json").is_file());
            }
        }
        _ => {}
    }
    found.sort();
    found.dedup();
    for p in found.into_iter().take(MAX_SUGGESTIONS) {
        let label = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        out.push((label, p.to_string_lossy().into_owned()));
    }
    if kind == EngineKind::Strata {
        // Run configs written by `strata launch` setup (overlay profiles are not accepted by serve).
        let dir = dirs::state_dir()
            .or_else(|| dirs::home_dir().map(|h| h.join(".local/state")))
            .unwrap_or_default()
            .join("strata/launch");
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                if name.ends_with(".json") && !name.ends_with(".choices.json") {
                    let stem = name.trim_end_matches(".json").to_string();
                    out.push((stem, p.to_string_lossy().into_owned()));
                }
            }
        }
        out.sort();
    }
    out
}

fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let s = s.trim_end_matches('-').to_string();
    if s.is_empty() { crate::config::short_id() } else { s }
}

pub fn unique_id(cfg: &AppConfig, name: &str) -> String {
    let base = slug(name);
    let mut id = base.clone();
    let mut n = 2;
    while cfg.engines.iter().any(|e| e.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

impl EngineForm {
    pub fn new(
        existing: Option<&EngineConfig>,
        editing: Option<String>,
        paths: PathsConfig,
        window: &mut Window,
        cx: &mut Context<AppView>,
    ) -> Self {
        let e = existing.cloned().unwrap_or_default();
        let input = |value: &str, placeholder: &str, window: &mut Window, cx: &mut Context<AppView>| {
            let (v, ph) = (value.to_string(), placeholder.to_string());
            cx.new(|cx| InputState::new(window, cx).placeholder(ph).default_value(v))
        };
        let area = |value: &str, placeholder: &str, rows: usize, window: &mut Window, cx: &mut Context<AppView>| {
            let (v, ph) = (value.to_string(), placeholder.to_string());
            cx.new(|cx| TextareaState::new(window, cx).auto_grow(rows, 12).placeholder(ph).default_value(v))
        };
        let port_text = if e.port == 0 { String::new() } else { e.port.to_string() };
        let idle_text = if e.idle_stop_mins == 0 { String::new() } else { e.idle_stop_mins.to_string() };
        let name = input(&e.name, "e.g. Qwen3 30B", window, cx);
        let binary = input(&e.binary, e.kind.default_binary(), window, cx);
        let model = input(&e.model, model_placeholder(e.kind), window, cx);
        let aliases = input(&e.aliases, "qwen3, qwen3-30b", window, cx);
        let host = input(&e.host, "127.0.0.1", window, cx);
        let port = input(&port_text, "auto", window, cx);
        let workdir = input(&e.workdir, "inherit", window, cx);
        let health = input(&e.health_path, e.kind.default_health(), window, cx);
        let idle_stop = input(&idle_text, "never", window, cx);
        let upstream_key = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("none")
                .default_value(e.upstream_key.clone())
        });
        let args = area(&e.args, args_placeholder(e.kind), 2, window, cx);
        let env = area(&e.env, "CUDA_VISIBLE_DEVICES=0", 2, window, cx);
        let overrides = area(&e.overrides, r#"{ "temperature": 0.6, "max_tokens": 4096 }"#, 3, window, cx);

        let mut subs = Vec::new();
        for s in [&name, &binary, &model, &aliases, &host, &port, &workdir, &health, &upstream_key, &idle_stop] {
            subs.push(cx.subscribe(s, |_, _, _: &InputEvent, cx| cx.notify()));
        }
        for s in [&args, &env, &overrides] {
            subs.push(cx.subscribe(s, |_, _, _: &InputEvent, cx| cx.notify()));
        }

        let advanced = !e.env.is_empty()
            || !e.workdir.is_empty()
            || !e.health_path.is_empty()
            || !e.upstream_key.is_empty()
            || !e.overrides.is_empty();
        Self {
            editing,
            kind: e.kind,
            name,
            binary,
            model,
            aliases,
            host,
            port,
            workdir,
            health,
            upstream_key,
            idle_stop,
            args,
            env,
            overrides,
            autostart: e.autostart,
            on_demand: e.on_demand,
            enabled: e.enabled,
            show_advanced: advanced,
            error: None,
            detected_bins: detect_binaries(e.kind, &paths),
            detected_models: detect_models(e.kind, &paths),
            paths,
            _subs: subs,
        }
    }

    pub fn set_kind(&mut self, kind: EngineKind, window: &mut Window, cx: &mut App) {
        let old = self.kind;
        self.kind = kind;
        let bin = self.binary.read(cx).value().to_string();
        if bin.trim().is_empty() || bin.trim() == old.default_binary() || self.detected_bins.contains(&bin) {
            self.binary.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        }
        self.binary
            .update(cx, |s, cx| s.set_placeholder(kind.default_binary(), window, cx));
        self.model
            .update(cx, |s, cx| s.set_placeholder(model_placeholder(kind), window, cx));
        self.health
            .update(cx, |s, cx| s.set_placeholder(kind.default_health(), window, cx));
        self.args
            .update(cx, |s, cx| s.set_placeholder(args_placeholder(kind), window, cx));
        self.detected_bins = detect_binaries(kind, &self.paths);
        self.detected_models = detect_models(kind, &self.paths);
        self.error = None;
    }

    pub fn to_config(&self, cx: &App) -> Result<EngineConfig, String> {
        let v = |s: &Entity<InputState>| s.read(cx).value().trim().to_string();
        let a = |s: &Entity<TextareaState>| s.read(cx).value().trim().to_string();
        let port_text = v(&self.port);
        let port = if port_text.is_empty() || port_text == "auto" {
            0
        } else {
            port_text
                .parse::<u16>()
                .map_err(|_| format!("'{port_text}' is not a valid port"))?
        };
        let idle_text = v(&self.idle_stop);
        let idle_stop_mins = if idle_text.is_empty() || idle_text == "never" {
            0
        } else {
            idle_text
                .parse::<u32>()
                .map_err(|_| format!("Idle stop: '{idle_text}' is not a number of minutes"))?
        };
        let overrides = a(&self.overrides);
        Ok(EngineConfig {
            id: self.editing.clone().unwrap_or_default(),
            name: v(&self.name),
            kind: self.kind,
            binary: v(&self.binary),
            model: v(&self.model),
            aliases: v(&self.aliases),
            host: match v(&self.host) {
                h if h.is_empty() => "127.0.0.1".into(),
                h => h,
            },
            port,
            args: a(&self.args),
            env: a(&self.env),
            workdir: v(&self.workdir),
            health_path: v(&self.health),
            upstream_key: v(&self.upstream_key),
            overrides,
            autostart: self.autostart,
            on_demand: self.on_demand,
            idle_stop_mins,
            enabled: self.enabled,
        })
    }

    /// Full validation against the rest of the config. Returns the config ready to store.
    pub fn validate(&self, cfg: &AppConfig, cx: &App) -> Result<EngineConfig, String> {
        let mut e = self.to_config(cx)?;
        if e.name.is_empty() {
            return Err("Give the engine a name".into());
        }
        if !e.overrides.is_empty() {
            match serde_json::from_str::<serde_json::Value>(&e.overrides) {
                Ok(v) if v.is_object() => {}
                Ok(_) => return Err("Overrides must be a JSON object".into()),
                Err(err) => return Err(format!("Overrides JSON: {err}")),
            }
        }
        if e.kind == EngineKind::Remote {
            if !(e.binary.starts_with("http://") || e.binary.starts_with("https://")) || e.binary.len() < 10 {
                return Err("Remote engines need a base URL such as https://api.example.com".into());
            }
        } else {
            let bin = if e.binary.is_empty() { e.kind.default_binary().to_string() } else { e.binary.clone() };
            if bin.is_empty() {
                return Err("Custom engines need an executable".into());
            }
            if !executable_exists(&bin, &cfg.paths) {
                return Err(format!("Executable '{bin}' not found"));
            }
            if e.port != 0 {
                if e.port == cfg.gateway.port {
                    return Err(format!("Port {} is the gateway's port", e.port));
                }
                if let Some(other) = cfg
                    .engines
                    .iter()
                    .find(|o| Some(&o.id) != self.editing.as_ref() && o.port == e.port && o.kind.is_process())
                {
                    return Err(format!("Port {} is already assigned to '{}'", e.port, other.name));
                }
            }
        }
        if e.id.is_empty() {
            e.id = unique_id(cfg, &e.name);
        }
        Ok(e)
    }
}

fn model_placeholder(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::LlamaCpp => "~/models/model-Q4_K_M.gguf",
        EngineKind::Strata => "~/.local/state/strata/launch/<config>.json",
        EngineKind::Vllm => "Qwen/Qwen3-8B",
        EngineKind::Sglang => "Qwen/Qwen3-8B",
        _ => "optional — available as {model} in args",
    }
}

fn args_placeholder(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::LlamaCpp => "-c 32768 -ngl 99 --jinja -fa on",
        EngineKind::Strata => "--parallel 1",
        EngineKind::Vllm => "--max-model-len 32768 --gpu-memory-utilization 0.9",
        EngineKind::Ollama => "",
        EngineKind::Sglang => "--mem-fraction-static 0.8",
        EngineKind::Custom => "serve --port {port} --model {model}",
        EngineKind::Remote => "not used for remote engines",
    }
}

#[cfg(test)]
mod tests {
    use super::{is_model_gguf, slug, unique_id};
    use crate::config::{AppConfig, EngineConfig};
    use std::path::Path;

    #[test]
    fn suggests_only_loadable_ggufs() {
        assert!(is_model_gguf(Path::new("/m/Qwen3-8B-Q4_K_M.gguf")));
        assert!(is_model_gguf(Path::new("/m/big-00001-of-00003.gguf")));
        assert!(!is_model_gguf(Path::new("/m/big-00002-of-00003.gguf")));
        assert!(!is_model_gguf(Path::new("/m/mmproj-model-f16.gguf")));
        assert!(!is_model_gguf(Path::new("/m/readme.md")));
    }

    #[test]
    fn slugs_and_unique_ids() {
        assert_eq!(slug("  Qwen3 30B (A3B) "), "qwen3-30b-a3b");
        let cfg = AppConfig {
            engines: vec![EngineConfig { id: "qwen".into(), ..Default::default() }],
            ..Default::default()
        };
        assert_eq!(unique_id(&cfg, "Qwen"), "qwen-2");
        assert_eq!(unique_id(&cfg, "Llama"), "llama");
    }
}
