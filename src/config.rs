use std::{fs, io::Write as _, os::unix::fs::OpenOptionsExt as _, path::PathBuf};

use anyhow::{Context as _, Result};
use rand::{Rng as _, distr::Alphanumeric};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    #[default]
    LlamaCpp,
    Strata,
    Vllm,
    Ollama,
    Sglang,
    Custom,
    Remote,
}

impl EngineKind {
    pub const ALL: [EngineKind; 7] = [
        EngineKind::LlamaCpp,
        EngineKind::Strata,
        EngineKind::Vllm,
        EngineKind::Ollama,
        EngineKind::Sglang,
        EngineKind::Custom,
        EngineKind::Remote,
    ];

    pub fn label(self) -> &'static str {
        match self {
            EngineKind::LlamaCpp => "llama.cpp",
            EngineKind::Strata => "Strata",
            EngineKind::Vllm => "vLLM",
            EngineKind::Ollama => "Ollama",
            EngineKind::Sglang => "SGLang",
            EngineKind::Custom => "Custom",
            EngineKind::Remote => "Remote",
        }
    }

    pub fn default_binary(self) -> &'static str {
        match self {
            EngineKind::LlamaCpp => "llama-server",
            EngineKind::Strata => "strata",
            EngineKind::Vllm => "vllm",
            EngineKind::Ollama => "ollama",
            EngineKind::Sglang => "python3",
            EngineKind::Custom => "",
            EngineKind::Remote => "https://",
        }
    }

    pub fn default_health(self) -> &'static str {
        match self {
            EngineKind::LlamaCpp | EngineKind::Vllm | EngineKind::Sglang => "/health",
            EngineKind::Ollama => "/api/version",
            EngineKind::Strata | EngineKind::Custom | EngineKind::Remote => "/v1/models",
        }
    }

    pub fn binary_label(self) -> &'static str {
        match self {
            EngineKind::Remote => "Base URL",
            EngineKind::Sglang => "Python interpreter",
            _ => "Executable",
        }
    }

    pub fn model_label(self) -> &'static str {
        match self {
            EngineKind::LlamaCpp => "Model file (.gguf)",
            EngineKind::Strata => "Run config (.json)",
            EngineKind::Vllm => "Model (HF id or path)",
            EngineKind::Sglang => "Model path",
            EngineKind::Ollama | EngineKind::Custom | EngineKind::Remote => "Model (optional)",
        }
    }

    pub fn is_process(self) -> bool {
        self != EngineKind::Remote
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EngineConfig {
    pub id: String,
    pub name: String,
    pub kind: EngineKind,
    /// Executable for process engines, base URL for remote ones.
    pub binary: String,
    pub model: String,
    /// Comma separated model names that the gateway routes to this engine.
    pub aliases: String,
    pub host: String,
    pub port: u16,
    /// Extra arguments. `{port}`, `{host}`, `{model}` and `{alias}` are substituted.
    pub args: String,
    /// `KEY=VALUE` per line.
    pub env: String,
    pub workdir: String,
    pub health_path: String,
    /// Credential the gateway sends to this engine instead of the client's key.
    pub upstream_key: String,
    /// JSON object merged into every JSON request body routed here.
    pub overrides: String,
    pub autostart: bool,
    /// Start automatically when a request for this engine arrives.
    pub on_demand: bool,
    /// With `on_demand`: stop after this many minutes without requests (0 = never).
    pub idle_stop_mins: u32,
    /// Routable through the gateway.
    pub enabled: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: EngineKind::LlamaCpp,
            binary: String::new(),
            model: String::new(),
            aliases: String::new(),
            host: "127.0.0.1".into(),
            port: 0,
            args: String::new(),
            env: String::new(),
            workdir: String::new(),
            health_path: String::new(),
            upstream_key: String::new(),
            overrides: String::new(),
            autostart: false,
            on_demand: false,
            idle_stop_mins: 0,
            enabled: true,
        }
    }
}

impl EngineConfig {
    pub fn alias_list(&self) -> Vec<String> {
        self.aliases
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }

    pub fn primary_alias(&self) -> String {
        self.alias_list()
            .into_iter()
            .next()
            .unwrap_or_else(|| self.id.clone())
    }

    pub fn health_path(&self) -> String {
        let p = self.health_path.trim();
        if p.is_empty() {
            self.kind.default_health().to_string()
        } else if p.starts_with('/') {
            p.to_string()
        } else {
            format!("/{p}")
        }
    }

    /// Base URL the gateway forwards to (without trailing slash).
    pub fn base_url(&self) -> String {
        if self.kind == EngineKind::Remote {
            return self.binary.trim().trim_end_matches('/').to_string();
        }
        let host = match self.host.trim() {
            "" | "0.0.0.0" | "::" => "127.0.0.1",
            h => h,
        };
        if host.contains(':') {
            format!("http://[{host}]:{}", self.port)
        } else {
            format!("http://{host}:{}", self.port)
        }
    }

    pub fn matches_model(&self, model: &str) -> bool {
        let m = model.trim();
        m.eq_ignore_ascii_case(&self.id)
            || m.eq_ignore_ascii_case(self.name.trim())
            || self.alias_list().iter().any(|a| a.eq_ignore_ascii_case(m))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ApiKey {
    pub id: String,
    pub name: String,
    pub key: String,
    pub enabled: bool,
    pub created: i64,
}

impl Default for ApiKey {
    fn default() -> Self {
        Self {
            id: short_id(),
            name: "default".into(),
            key: generate_key(),
            enabled: true,
            created: chrono::Local::now().timestamp(),
        }
    }
}

/// Characters the random part of a generated key is drawn from.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum KeyCharset {
    #[default]
    Alphanumeric,
    Lowercase,
    Hex,
    UrlSafe,
}

impl KeyCharset {
    pub const ALL: [KeyCharset; 4] = [KeyCharset::Alphanumeric, KeyCharset::Lowercase, KeyCharset::Hex, KeyCharset::UrlSafe];

    pub fn label(self) -> &'static str {
        match self {
            KeyCharset::Alphanumeric => "A–Z a–z 0–9",
            KeyCharset::Lowercase => "a–z 0–9",
            KeyCharset::Hex => "Hex",
            KeyCharset::UrlSafe => "URL-safe",
        }
    }

    fn alphabet(self) -> &'static [u8] {
        match self {
            KeyCharset::Alphanumeric => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
            KeyCharset::Lowercase => b"abcdefghijklmnopqrstuvwxyz0123456789",
            KeyCharset::Hex => b"0123456789abcdef",
            KeyCharset::UrlSafe => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_",
        }
    }

    /// A fixed sample in this alphabet, for previews.
    fn sample(self) -> &'static str {
        match self {
            KeyCharset::Alphanumeric => "x7KqR2mWv9",
            KeyCharset::Lowercase => "x7kqr2mwv9",
            KeyCharset::Hex => "3fa91c07be",
            KeyCharset::UrlSafe => "x7K-R2m_v9",
        }
    }
}

/// How new and regenerated API keys look: `prefix` + `length` random characters.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct KeyFormat {
    pub prefix: String,
    pub length: usize,
    pub charset: KeyCharset,
}

impl Default for KeyFormat {
    fn default() -> Self {
        Self {
            prefix: "meow-".into(),
            length: 40,
            charset: KeyCharset::Alphanumeric,
        }
    }
}

pub const KEY_LENGTH_RANGE: std::ops::RangeInclusive<usize> = 16..=128;

impl KeyFormat {
    pub fn generate(&self) -> String {
        let alphabet = self.charset.alphabet();
        let mut rng = rand::rng();
        let body: String = (0..self.length)
            .map(|_| alphabet[rng.random_range(0..alphabet.len())] as char)
            .collect();
        format!("{}{body}", self.prefix)
    }

    /// Entropy of the random part.
    pub fn bits(&self) -> u32 {
        (self.length as f64 * (self.charset.alphabet().len() as f64).log2()) as u32
    }

    /// e.g. `meow-x7KqR2mWv9…`.
    pub fn example(&self) -> String {
        let sample: String = self.charset.sample().chars().take(self.length).collect();
        format!("{}{sample}…", self.prefix)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.prefix.chars().count() > 32 {
            return Err("Key prefix can be at most 32 characters".into());
        }
        if !self.prefix.chars().all(is_key_char) {
            return Err("Key prefix may only use visible ASCII characters (no spaces)".into());
        }
        if !KEY_LENGTH_RANGE.contains(&self.length) {
            return Err(format!(
                "Random length must be {}–{} characters",
                KEY_LENGTH_RANGE.start(),
                KEY_LENGTH_RANGE.end()
            ));
        }
        Ok(())
    }
}

/// Keys travel in HTTP headers: visible ASCII only.
fn is_key_char(c: char) -> bool {
    c.is_ascii_graphic()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GatewayConfig {
    pub host: String,
    pub port: u16,
    pub require_key: bool,
    pub autostart: bool,
    /// Engine id used when a request names no known model.
    pub default_engine: String,
    /// Stop other process engines before starting one on demand (single GPU swap).
    pub swap_mode: bool,
    pub capture_bodies: bool,
    pub max_body_kb: usize,
    pub max_records: usize,
    pub persist_log: bool,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 8800,
            require_key: true,
            autostart: true,
            default_engine: String::new(),
            swap_mode: false,
            capture_bodies: true,
            max_body_kb: 512,
            max_records: 1000,
            persist_log: false,
        }
    }
}

/// Folders the app and its engines use; everything here is optional.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PathsConfig {
    /// Scanned for model files to suggest in the engine form.
    pub model_dirs: Vec<String>,
    /// Put in front of PATH for engines and searched for engine executables.
    pub bin_dirs: Vec<String>,
    /// Request log file for "Write to disk"; empty = `<data dir>/requests.jsonl`.
    pub request_log: String,
}

impl PathsConfig {
    pub fn model_dirs(&self) -> Vec<PathBuf> {
        expand_all(&self.model_dirs)
    }

    pub fn bin_dirs(&self) -> Vec<PathBuf> {
        expand_all(&self.bin_dirs)
    }

    pub fn default_request_log() -> PathBuf {
        data_dir().join("requests.jsonl")
    }

    pub fn request_log_path(&self) -> PathBuf {
        match self.request_log.trim() {
            "" => Self::default_request_log(),
            p => PathBuf::from(expand_home(p)),
        }
    }
}

fn expand_all(dirs: &[String]) -> Vec<PathBuf> {
    dirs.iter()
        .map(|d| d.trim())
        .filter(|d| !d.is_empty())
        .map(|d| PathBuf::from(expand_home(d)))
        .collect()
}

/// `~/x` → `$HOME/x`; anything else unchanged.
pub fn expand_home(p: &str) -> String {
    match (p.strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into_owned(),
        _ => p.to_string(),
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub theme: ThemeChoice,
    pub gateway: GatewayConfig,
    pub keys: Vec<ApiKey>,
    pub key_format: KeyFormat,
    pub engines: Vec<EngineConfig>,
    pub port_range_start: u16,
    pub port_range_end: u16,
    pub paths: PathsConfig,
    /// Seconds from SIGTERM to SIGKILL when stopping an engine.
    pub stop_grace_secs: u64,
    /// How long a request waits for an on-demand engine to become ready.
    pub start_timeout_secs: u64,
}

pub const STOP_GRACE_RANGE: std::ops::RangeInclusive<u64> = 1..=600;
pub const START_TIMEOUT_RANGE: std::ops::RangeInclusive<u64> = 10..=7200;

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            gateway: GatewayConfig::default(),
            keys: vec![ApiKey::default()],
            key_format: KeyFormat::default(),
            engines: Vec::new(),
            port_range_start: 18000,
            port_range_end: 18999,
            paths: PathsConfig::default(),
            stop_grace_secs: 15,
            start_timeout_secs: 900,
        }
    }
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("meow-provider")
}

pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("meow-provider")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

impl AppConfig {
    /// The saved config, if present and valid; never writes.
    pub fn read_file() -> Option<Self> {
        let cfg: AppConfig = serde_json::from_str(&fs::read_to_string(config_path()).ok()?).ok()?;
        Some(cfg)
    }

    pub fn load() -> Self {
        let path = config_path();
        match fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<AppConfig>(&text) {
                Ok(mut cfg) => {
                    if cfg.keys.is_empty() {
                        cfg.keys.push(ApiKey::default());
                    }
                    cfg
                }
                Err(err) => {
                    eprintln!("meow-provider: invalid config {}: {err}", path.display());
                    let backup = path.with_extension("json.broken");
                    let _ = fs::copy(&path, backup);
                    AppConfig::default()
                }
            },
            Err(_) => {
                let cfg = AppConfig::default();
                let _ = cfg.save();
                cfg
            }
        }
    }

    /// Writes atomically with owner-only permissions (the file holds API keys).
    pub fn save(&self) -> Result<()> {
        let dir = config_dir();
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        let path = config_path();
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self)?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn engine(&self, id: &str) -> Option<&EngineConfig> {
        self.engines.iter().find(|e| e.id == id)
    }

    pub fn stop_grace(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.stop_grace_secs.clamp(*STOP_GRACE_RANGE.start(), *STOP_GRACE_RANGE.end()))
    }

    pub fn start_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.start_timeout_secs.clamp(*START_TIMEOUT_RANGE.start(), *START_TIMEOUT_RANGE.end()),
        )
    }

    /// Checks a key value for the key `id` (`None` for a new one): header-safe and unique.
    pub fn check_key(&self, value: &str, id: Option<&str>) -> Result<(), String> {
        let n = value.chars().count();
        if !(8..=512).contains(&n) {
            return Err("A key must be 8–512 characters long".into());
        }
        if !value.chars().all(is_key_char) {
            return Err("A key may only use visible ASCII characters (no spaces)".into());
        }
        if self.keys.iter().any(|k| k.key == value && Some(k.id.as_str()) != id) {
            return Err("Another key already has this value".into());
        }
        Ok(())
    }
}

pub fn generate_key() -> String {
    let body: String = rand::rng()
        .sample_iter(&Alphanumeric)
        .take(40)
        .map(char::from)
        .collect();
    format!("meow-{body}")
}

pub fn short_id() -> String {
    rand::rng()
        .sample_iter(&Alphanumeric)
        .take(8)
        .map(|c| (c as char).to_ascii_lowercase())
        .collect()
}

/// Shell-like argument splitting: whitespace separated, single/double quotes, backslash escapes.
pub fn split_args(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if c == '\\' => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            Some(_) => cur.push(c),
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    has = true;
                }
                '\\' => {
                    if let Some(n) = chars.next() {
                        cur.push(n);
                        has = true;
                    }
                }
                c if c.is_whitespace() => {
                    if has {
                        out.push(std::mem::take(&mut cur));
                        has = false;
                    }
                }
                c => {
                    cur.push(c);
                    has = true;
                }
            },
        }
    }
    if has {
        out.push(cur);
    }
    out
}

pub fn parse_env(input: &str) -> Vec<(String, String)> {
    input
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let (k, v) = l.split_once('=')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_quoted_args() {
        assert_eq!(
            split_args(r#"-c 8192 --name "my model" --x='a b' \"q"#),
            vec!["-c", "8192", "--name", "my model", "--x=a b", "\"q"]
        );
        assert!(split_args("   ").is_empty());
        assert_eq!(split_args(r#"--empty """#), vec!["--empty", ""]);
    }

    #[test]
    fn parses_env_lines() {
        assert_eq!(
            parse_env("A=1\n# c\n B = x=y \nbad"),
            vec![("A".into(), "1".into()), ("B".into(), "x=y".into())]
        );
    }

    #[test]
    fn config_roundtrip_and_defaults() {
        let cfg: AppConfig = serde_json::from_str(r#"{"engines":[{"id":"a","kind":"strata"}]}"#).unwrap();
        assert_eq!(cfg.engines[0].kind, EngineKind::Strata);
        assert_eq!(cfg.engines[0].host, "127.0.0.1");
        assert!(cfg.engines[0].enabled);
        assert_eq!(cfg.gateway.port, 8800);
        assert_eq!((cfg.stop_grace_secs, cfg.start_timeout_secs), (15, 900), "older configs get the defaults");
        assert_eq!(cfg.paths.request_log_path(), PathsConfig::default_request_log());
        let text = serde_json::to_string(&cfg).unwrap();
        assert_eq!(serde_json::from_str::<AppConfig>(&text).unwrap(), cfg);
    }

    #[test]
    fn key_formats_generate_and_validate() {
        for charset in KeyCharset::ALL {
            let fmt = KeyFormat { prefix: "sk-local-".into(), length: 24, charset };
            let key = fmt.generate();
            let body = key.strip_prefix("sk-local-").unwrap();
            assert_eq!(body.len(), 24);
            assert!(body.bytes().all(|b| charset.alphabet().contains(&b)), "{charset:?}: {key}");
            assert!(fmt.validate().is_ok());
            assert!(fmt.example().starts_with("sk-local-"));
        }
        assert_eq!(KeyFormat::default().bits(), 238);
        assert_eq!(KeyFormat { charset: KeyCharset::Hex, length: 32, ..Default::default() }.bits(), 128);
        assert!(KeyFormat { length: 8, ..Default::default() }.validate().is_err());
        assert!(KeyFormat { prefix: "my key".into(), ..Default::default() }.validate().is_err());
        assert!(KeyFormat { prefix: String::new(), ..Default::default() }.validate().is_ok());

        let cfg = AppConfig::default();
        let existing = cfg.keys[0].clone();
        assert!(cfg.check_key("custom-key-123", None).is_ok());
        assert!(cfg.check_key(&existing.key, None).is_err(), "duplicate");
        assert!(cfg.check_key(&existing.key, Some(&existing.id)).is_ok(), "unchanged value of the same key");
        assert!(cfg.check_key("short", None).is_err());
        assert!(cfg.check_key("has space inside", None).is_err());
    }

    #[test]
    fn model_matching() {
        let e = EngineConfig {
            id: "abc".into(),
            name: "Qwen".into(),
            aliases: "qwen3, qwen3:30b".into(),
            ..Default::default()
        };
        assert!(e.matches_model("QWEN3:30B"));
        assert!(e.matches_model("abc"));
        assert!(e.matches_model("qwen"));
        assert!(!e.matches_model("llama"));
        assert_eq!(e.primary_alias(), "qwen3");
    }
}
