//! The gateway: one OpenAI-compatible endpoint with one set of keys in front of every engine.
//! It authenticates, picks an engine by model name (or `/engines/{id}/…`), applies per-engine
//! overrides, forwards with streaming, and records what was sent and received.

use std::{
    io::Write as _,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::Response,
};
use futures_util::StreamExt as _;
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::{net::TcpListener, runtime::Handle, task::JoinHandle};

use crate::{
    config::EngineConfig,
    state::{EngineActivity, EngineStatus, GatewayStatus, RequestState, Shared},
    supervisor::Supervisor,
};

const MAX_REQUEST_BYTES: usize = 256 * 1024 * 1024;
const MAX_PARSE_BYTES: usize = 16 * 1024 * 1024;

pub struct Gateway {
    shared: Arc<Shared>,
    sup: Supervisor,
    rt: Handle,
    http: reqwest::Client,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Gateway {
    pub fn new(shared: Arc<Shared>, sup: Supervisor, rt: Handle) -> Arc<Self> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(30))
            .build()
            .expect("http client");
        Arc::new(Self {
            shared,
            sup,
            rt,
            http,
            task: Mutex::new(None),
        })
    }

    /// (Re)binds the listener with the current config.
    pub fn restart(self: &Arc<Self>) {
        let this = self.clone();
        let old = self.task.lock().take();
        self.rt.spawn(async move {
            if let Some(old) = old {
                old.abort();
                let _ = old.await;
            }
            let (host, port) = {
                let cfg = this.shared.config.read();
                (cfg.gateway.host.clone(), cfg.gateway.port)
            };
            let addr = if host.contains(':') {
                format!("[{host}]:{port}")
            } else {
                format!("{host}:{port}")
            };
            let listener = match TcpListener::bind(&addr).await {
                Ok(l) => l,
                Err(err) => {
                    *this.shared.gateway.lock() = GatewayStatus {
                        running: false,
                        addr,
                        error: Some(err.to_string()),
                    };
                    this.shared.bump();
                    return;
                }
            };
            *this.shared.gateway.lock() = GatewayStatus {
                running: true,
                addr: addr.clone(),
                error: None,
            };
            this.shared.bump();
            let inner = this.clone();
            let handle = tokio::spawn(async move {
                let app = Router::new().fallback(handle).with_state(inner.clone());
                let res = axum::serve(
                    listener,
                    app.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .await;
                let mut st = inner.shared.gateway.lock();
                st.running = false;
                st.error = res.err().map(|e| e.to_string());
                drop(st);
                inner.shared.bump();
            });
            *this.task.lock() = Some(handle);
        });
    }

    pub fn stop(&self) {
        if let Some(task) = self.task.lock().take() {
            task.abort();
        }
        let mut st = self.shared.gateway.lock();
        st.running = false;
        st.error = None;
        drop(st);
        self.shared.bump();
    }
}

fn error_response(status: StatusCode, message: impl Into<String>) -> Response {
    let body = json!({
        "error": {
            "message": message.into(),
            "type": "meow_provider_error",
            "code": status.as_u16(),
        }
    });
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("valid response")
}

fn json_response(value: Value) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(value.to_string()))
        .expect("valid response")
}

pub fn truncate(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… ({} more bytes)", &text[..end], text.len() - end)
}

fn redact(name: &str, value: &str) -> String {
    let n = name.to_ascii_lowercase();
    if n == "authorization" || n == "x-api-key" || n == "api-key" || n == "proxy-authorization" {
        let (scheme, secret) = value.split_once(' ').unwrap_or(("", value));
        let head: String = secret.chars().take(9).collect();
        if scheme.is_empty() {
            format!("{head}… (redacted)")
        } else {
            format!("{scheme} {head}… (redacted)")
        }
    } else {
        value.to_string()
    }
}

fn presented_key(headers: &HeaderMap) -> Option<String> {
    if let Some(v) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        let v = v.trim();
        let token = v
            .strip_prefix("Bearer ")
            .or_else(|| v.strip_prefix("bearer "))
            .unwrap_or(v);
        return Some(token.trim().to_string());
    }
    ["x-api-key", "api-key"]
        .iter()
        .find_map(|h| headers.get(*h).and_then(|v| v.to_str().ok()))
        .map(|v| v.trim().to_string())
}

/// Recursively merges `patch` into `target` (objects merge, everything else replaces).
pub fn merge_json(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(t), Value::Object(p)) => {
            for (k, v) in p {
                if v.is_null() {
                    t.remove(k);
                } else {
                    merge_json(t.entry(k.clone()).or_insert(Value::Null), v);
                }
            }
        }
        (t, p) => *t = p.clone(),
    }
}

const HOP_BY_HOP: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "content-length",
    "host",
];

fn forward_request_headers(src: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in src {
        let n = name.as_str();
        if HOP_BY_HOP.contains(&n)
            || n == "authorization"
            || n == "x-api-key"
            || n == "api-key"
            || n == "accept-encoding"
        {
            continue;
        }
        out.append(name.clone(), value.clone());
    }
    out
}

enum Target {
    Engine(EngineConfig, String),
    Models,
    Health,
}

impl Gateway {
    fn resolve(&self, path: &str, model: Option<&str>) -> Result<Target, (StatusCode, String)> {
        let cfg = self.shared.config.read();
        if let Some(rest) = path.strip_prefix("/engines/") {
            let (id, tail) = rest.split_once('/').unwrap_or((rest, ""));
            let engine = cfg
                .engines
                .iter()
                .find(|e| e.id == id || e.name.eq_ignore_ascii_case(id))
                .ok_or((StatusCode::NOT_FOUND, format!("unknown engine '{id}'")))?;
            return Ok(Target::Engine(engine.clone(), format!("/{tail}")));
        }
        if matches!(path, "/v1/models" | "/models") && model.is_none() {
            return Ok(Target::Models);
        }
        if matches!(path, "/" | "/health" | "/healthz") {
            return Ok(Target::Health);
        }
        let routable = |e: &&EngineConfig| e.enabled;
        if let Some(m) = model {
            if let Some(e) = cfg.engines.iter().filter(routable).find(|e| e.matches_model(m)) {
                return Ok(Target::Engine(e.clone(), path.to_string()));
            }
        }
        if let Some(e) = cfg
            .engines
            .iter()
            .filter(routable)
            .find(|e| !cfg.gateway.default_engine.is_empty() && e.id == cfg.gateway.default_engine)
        {
            return Ok(Target::Engine(e.clone(), path.to_string()));
        }
        // Single running engine: route everything there.
        let engines = self.shared.engines.lock();
        let running: Vec<&EngineConfig> = cfg
            .engines
            .iter()
            .filter(routable)
            .filter(|e| engines.get(&e.id).is_some_and(|r| r.status.is_active()))
            .collect();
        if running.len() == 1 {
            return Ok(Target::Engine(running[0].clone(), path.to_string()));
        }
        Err((
            StatusCode::NOT_FOUND,
            match model {
                Some(m) => format!("no engine serves model '{m}'"),
                None => "request names no model and no default engine is set".into(),
            },
        ))
    }

    fn models_payload(&self) -> Value {
        let cfg = self.shared.config.read();
        let engines = self.shared.engines.lock();
        let created = chrono::Local::now().timestamp();
        let mut data = Vec::new();
        for e in cfg.engines.iter().filter(|e| e.enabled) {
            let status = engines
                .get(&e.id)
                .map(|r| r.status.label())
                .unwrap_or_else(|| "Stopped".into());
            let mut names = e.alias_list();
            if names.is_empty() {
                names.push(e.id.clone());
            }
            for name in names {
                data.push(json!({
                    "id": name,
                    "object": "model",
                    "created": created,
                    "owned_by": format!("meow-provider/{}", e.kind.label()),
                    "meta": { "engine": e.name, "engine_id": e.id, "status": status, "on_demand": e.on_demand },
                }));
            }
        }
        json!({ "object": "list", "data": data })
    }
}

async fn handle(
    State(gw): State<Arc<Gateway>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let started = Instant::now();
    let (parts, body) = req.into_parts();
    let path = parts.uri.path().to_string();
    let query = parts.uri.query().map(|q| format!("?{q}")).unwrap_or_default();
    let (require_key, capture, limit, keys) = {
        let cfg = gw.shared.config.read();
        (
            cfg.gateway.require_key,
            cfg.gateway.capture_bodies,
            cfg.gateway.max_body_kb.max(1) * 1024,
            cfg.keys.clone(),
        )
    };

    // Unauthenticated liveness probe.
    if parts.method == Method::GET && matches!(path.as_str(), "/health" | "/healthz") {
        return json_response(json!({ "status": "ok", "service": "meow-provider" }));
    }

    let id = gw
        .shared
        .new_request(parts.method.to_string(), format!("{path}{query}"), peer.ip().to_string());
    let fail = |status: StatusCode, msg: String| {
        let elapsed = started.elapsed().as_millis() as u64;
        gw.shared.update_request(id, |r| {
            r.state = RequestState::Error;
            r.status = Some(status.as_u16());
            r.duration_ms = Some(elapsed);
            r.error = Some(msg.clone());
        });
        gw.shared.requests.lock().errors += 1;
        error_response(status, msg)
    };

    let key_name = match presented_key(&parts.headers) {
        Some(k) => keys.iter().find(|x| x.enabled && x.key == k).map(|x| x.name.clone()),
        None => None,
    };
    gw.shared.update_request(id, |r| {
        r.key_name = key_name.clone();
        r.req_headers = parts
            .headers
            .iter()
            .map(|(k, v)| (k.to_string(), redact(k.as_str(), &String::from_utf8_lossy(v.as_bytes()))))
            .collect();
    });
    if require_key && key_name.is_none() {
        return fail(StatusCode::UNAUTHORIZED, "invalid or missing API key".into());
    }

    let body = match axum::body::to_bytes(body, MAX_REQUEST_BYTES).await {
        Ok(b) => b,
        Err(e) => return fail(StatusCode::BAD_REQUEST, format!("cannot read body: {e}")),
    };
    let is_json = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("json"))
        || body.first() == Some(&b'{');
    let mut parsed: Option<Value> = if is_json && !body.is_empty() {
        serde_json::from_slice(&body).ok()
    } else {
        None
    };
    let model = parsed
        .as_ref()
        .and_then(|v| v.get("model"))
        .and_then(|m| m.as_str())
        .map(str::to_string);
    let wants_stream = parsed
        .as_ref()
        .and_then(|v| v.get("stream"))
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    gw.shared.update_request(id, |r| {
        r.model = model.clone();
        r.stream = wants_stream;
        r.req_bytes = body.len();
        if capture {
            r.req_body = match &parsed {
                Some(v) => truncate(&serde_json::to_string_pretty(v).unwrap_or_default(), limit),
                None => truncate(&String::from_utf8_lossy(&body), limit),
            };
        }
    });

    let (engine, upstream_path) = match gw.resolve(&path, model.as_deref()) {
        Ok(Target::Engine(e, p)) => (e, p),
        Ok(Target::Models) => {
            let payload = gw.models_payload();
            let text = serde_json::to_string_pretty(&payload).unwrap_or_default();
            gw.shared.update_request(id, |r| {
                r.state = RequestState::Done;
                r.status = Some(200);
                r.duration_ms = Some(started.elapsed().as_millis() as u64);
                r.resp_bytes = text.len();
                r.resp_body = truncate(&text, limit);
                r.engine_name = Some("gateway".into());
            });
            return json_response(payload);
        }
        Ok(Target::Health) => {
            gw.shared.update_request(id, |r| {
                r.state = RequestState::Done;
                r.status = Some(200);
                r.duration_ms = Some(0);
            });
            return json_response(json!({ "status": "ok", "service": "meow-provider" }));
        }
        Err((status, msg)) => return fail(status, msg),
    };
    gw.shared.update_request(id, |r| {
        r.engine_id = Some(engine.id.clone());
        r.engine_name = Some(engine.name.clone());
    });
    // Keeps the engine from idling out until the response has fully streamed (or failed).
    let activity = gw.shared.begin_engine_request(&engine.id);

    if !engine.enabled {
        return fail(StatusCode::SERVICE_UNAVAILABLE, format!("engine '{}' is disabled", engine.name));
    }
    match gw.shared.engine_status(&engine.id) {
        EngineStatus::Ready | EngineStatus::Unhealthy => {}
        _ if engine.on_demand => {
            if let Err(e) = gw.sup.ensure_ready(&engine.id).await {
                gw.shared.with_engine(&engine.id, |rt| rt.errors += 1);
                return fail(StatusCode::SERVICE_UNAVAILABLE, format!("engine '{}': {e}", engine.name));
            }
        }
        EngineStatus::Starting => {
            return fail(StatusCode::SERVICE_UNAVAILABLE, format!("engine '{}' is still starting", engine.name));
        }
        _ => {
            return fail(StatusCode::SERVICE_UNAVAILABLE, format!("engine '{}' is not running", engine.name));
        }
    }

    // Per-engine overrides on JSON bodies.
    let mut out_body: Bytes = body.clone();
    if let (Some(v), Ok(patch)) = (
        parsed.as_mut(),
        serde_json::from_str::<Value>(engine.overrides.trim()),
    ) {
        if patch.is_object() && v.is_object() {
            merge_json(v, &patch);
            out_body = Bytes::from(serde_json::to_vec(v).unwrap_or_default());
            if capture {
                let text = truncate(&serde_json::to_string_pretty(v).unwrap_or_default(), limit);
                gw.shared.update_request(id, |r| r.req_body = text);
            }
        }
    }

    // Port comes from the runtime when the engine picked one at start.
    let mut target = engine.clone();
    if let Some(port) = gw.shared.engines.lock().get(&engine.id).map(|r| r.port).filter(|p| *p != 0) {
        target.port = port;
    }
    let url = format!("{}{}{}", target.base_url(), upstream_path, query);
    gw.shared.update_request(id, |r| r.upstream = Some(url.clone()));

    let mut headers = forward_request_headers(&parts.headers);
    if !engine.upstream_key.trim().is_empty() {
        if let Ok(v) = HeaderValue::from_str(&format!("Bearer {}", engine.upstream_key.trim())) {
            headers.insert(header::AUTHORIZATION, v);
        }
    }
    let upstream = gw
        .http
        .request(parts.method.clone(), &url)
        .headers(headers)
        .body(out_body)
        .send()
        .await;
    let resp = match upstream {
        Ok(r) => r,
        Err(e) => {
            gw.shared.with_engine(&engine.id, |rt| rt.errors += 1);
            return fail(StatusCode::BAD_GATEWAY, format!("upstream error: {e}"));
        }
    };

    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let sse = resp_headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("event-stream"));
    gw.shared.update_request(id, |r| {
        r.status = Some(status.as_u16());
        r.state = RequestState::Streaming;
        r.stream = r.stream || sse;
        r.resp_headers = resp_headers
            .iter()
            .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
            .collect();
    });
    if status.is_client_error() || status.is_server_error() {
        gw.shared.with_engine(&engine.id, |rt| rt.errors += 1);
    }

    let capture_state = Capture {
        shared: gw.shared.clone(),
        id,
        started,
        first_byte: None,
        buf: Vec::new(),
        total: 0,
        limit,
        capture,
        sse,
        complete: false,
        error: None,
        finished: false,
        persist: {
            let cfg = gw.shared.config.read();
            cfg.gateway.persist_log.then(|| cfg.paths.request_log_path())
        },
        _activity: activity,
    };
    let stream = futures_util::stream::unfold(
        (resp.bytes_stream(), capture_state),
        |(mut inner, mut cap)| async move {
            match inner.next().await {
                Some(Ok(chunk)) => {
                    cap.push(&chunk);
                    Some((Ok::<Bytes, std::io::Error>(chunk), (inner, cap)))
                }
                Some(Err(e)) => {
                    cap.error = Some(format!("upstream stream error: {e}"));
                    cap.finish();
                    Some((Err(std::io::Error::other(e)), (inner, cap)))
                }
                None => {
                    cap.complete = true;
                    cap.finish();
                    None
                }
            }
        },
    );

    let mut builder = Response::builder().status(status);
    for (name, value) in resp_headers.iter() {
        if HOP_BY_HOP.contains(&name.as_str()) {
            continue;
        }
        builder = builder.header(name, value);
    }
    builder = builder.header(HeaderName::from_static("x-meow-engine"), engine.id.as_str());
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|e| error_response(StatusCode::BAD_GATEWAY, e.to_string()))
}

struct Capture {
    shared: Arc<Shared>,
    id: u64,
    started: Instant,
    first_byte: Option<Duration>,
    buf: Vec<u8>,
    total: usize,
    limit: usize,
    capture: bool,
    sse: bool,
    complete: bool,
    error: Option<String>,
    finished: bool,
    /// Request log file, when writing to disk is on.
    persist: Option<std::path::PathBuf>,
    _activity: EngineActivity,
}

impl Capture {
    fn push(&mut self, chunk: &[u8]) {
        if self.first_byte.is_none() {
            let ttfb = self.started.elapsed();
            self.first_byte = Some(ttfb);
            self.shared
                .update_request(self.id, |r| r.ttfb_ms = Some(ttfb.as_millis() as u64));
        }
        self.total += chunk.len();
        let room = MAX_PARSE_BYTES.saturating_sub(self.buf.len());
        self.buf.extend_from_slice(&chunk[..chunk.len().min(room)]);
    }

    fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        let text = String::from_utf8_lossy(&self.buf).into_owned();
        let parsed = if self.sse { parse_sse(&text) } else { parse_json_body(&text) };
        let elapsed = self.started.elapsed().as_millis() as u64;
        let error = self.error.take().or_else(|| {
            (!self.complete).then(|| "client disconnected before the response finished".to_string())
        });
        let (capture, limit, total) = (self.capture, self.limit, self.total);
        let record = self.shared.update_request(self.id, |r| {
            r.duration_ms = Some(elapsed);
            r.resp_bytes = total;
            if capture {
                r.resp_body = match (self.sse, serde_json::from_str::<Value>(&text)) {
                    (false, Ok(v)) => truncate(&serde_json::to_string_pretty(&v).unwrap_or(text.clone()), limit),
                    _ => truncate(&text, limit),
                };
                r.resp_text = parsed.text.clone().map(|t| truncate(&t, limit));
            }
            r.prompt_tokens = parsed.prompt_tokens;
            r.completion_tokens = parsed.completion_tokens;
            let failed = error.is_some() || r.status.is_some_and(|s| s >= 400);
            r.state = if failed { RequestState::Error } else { RequestState::Done };
            r.error = error.clone();
            r.clone()
        });
        let mut log = self.shared.requests.lock();
        log.prompt_tokens += parsed.prompt_tokens.unwrap_or(0);
        log.completion_tokens += parsed.completion_tokens.unwrap_or(0);
        if record.as_ref().is_some_and(|r| r.is_error()) {
            log.errors += 1;
        }
        drop(log);
        if let (Some(path), Some(r)) = (&self.persist, record) {
            persist(&r, path);
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.finish();
    }
}

fn persist(r: &crate::state::RequestRecord, path: &std::path::Path) {
    let line = json!({
        "id": r.id,
        "time": r.time.to_rfc3339(),
        "method": r.method,
        "path": r.path,
        "client": r.client,
        "key": r.key_name,
        "model": r.model,
        "engine": r.engine_name,
        "upstream": r.upstream,
        "status": r.status,
        "stream": r.stream,
        "ttfb_ms": r.ttfb_ms,
        "duration_ms": r.duration_ms,
        "prompt_tokens": r.prompt_tokens,
        "completion_tokens": r.completion_tokens,
        "error": r.error,
        "request": r.req_body,
        "response_text": r.resp_text,
        "response": r.resp_body,
    });
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(f, "{line}");
    }
}

#[derive(Default, Debug, PartialEq)]
pub struct ParsedResponse {
    pub text: Option<String>,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
}

fn read_usage(v: &Value, out: &mut ParsedResponse) {
    let usage = v
        .get("usage")
        .or_else(|| v.get("message").and_then(|m| m.get("usage")));
    if let Some(u) = usage {
        if let Some(p) = u.get("prompt_tokens").or_else(|| u.get("input_tokens")).and_then(Value::as_u64) {
            out.prompt_tokens = Some(out.prompt_tokens.unwrap_or(0).max(p));
        }
        if let Some(c) = u
            .get("completion_tokens")
            .or_else(|| u.get("output_tokens"))
            .and_then(Value::as_u64)
        {
            out.completion_tokens = Some(out.completion_tokens.unwrap_or(0).max(c));
        }
    }
    // Ollama native API.
    if let Some(p) = v.get("prompt_eval_count").and_then(Value::as_u64) {
        out.prompt_tokens = Some(p);
    }
    if let Some(c) = v.get("eval_count").and_then(Value::as_u64) {
        out.completion_tokens = Some(c);
    }
}

pub fn parse_json_body(text: &str) -> ParsedResponse {
    let mut out = ParsedResponse::default();
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        read_usage(&v, &mut out);
        let msg = v
            .pointer("/choices/0/message/content")
            .or_else(|| v.pointer("/choices/0/text"))
            .or_else(|| v.pointer("/content/0/text"))
            .or_else(|| v.pointer("/message/content"))
            .and_then(Value::as_str);
        out.text = msg.map(str::to_string);
    }
    out
}

pub fn parse_sse(text: &str) -> ParsedResponse {
    let mut out = ParsedResponse::default();
    let mut content = String::new();
    let mut reasoning = String::new();
    for line in text.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        read_usage(&v, &mut out);
        for ptr in ["/choices/0/delta/content", "/choices/0/text", "/delta/text", "/message/content"] {
            if let Some(s) = v.pointer(ptr).and_then(Value::as_str) {
                content.push_str(s);
            }
        }
        for ptr in ["/choices/0/delta/reasoning_content", "/choices/0/delta/reasoning", "/delta/thinking"] {
            if let Some(s) = v.pointer(ptr).and_then(Value::as_str) {
                reasoning.push_str(s);
            }
        }
    }
    out.text = match (reasoning.is_empty(), content.is_empty()) {
        (true, true) => None,
        (true, false) => Some(content),
        (false, _) => Some(format!("<think>\n{reasoning}\n</think>\n\n{content}")),
    };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_overrides() {
        let mut v = json!({"model": "a", "temperature": 1.0, "extra": {"x": 1, "y": 2}, "drop": true});
        merge_json(&mut v, &json!({"temperature": 0.6, "extra": {"y": 3}, "drop": null}));
        assert_eq!(v, json!({"model": "a", "temperature": 0.6, "extra": {"x": 1, "y": 3}}));
    }

    #[test]
    fn parses_openai_sse() {
        let s = "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n\
                 data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n\
                 data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":2}}\n\n\
                 data: [DONE]\n\n";
        let p = parse_sse(s);
        assert_eq!(p.text.as_deref(), Some("Hello"));
        assert_eq!((p.prompt_tokens, p.completion_tokens), (Some(7), Some(2)));
    }

    #[test]
    fn parses_anthropic_sse() {
        let s = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"output_tokens\":1}}}\n\n\
                 event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n\
                 event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n\n";
        let p = parse_sse(s);
        assert_eq!(p.text.as_deref(), Some("Hi"));
        assert_eq!((p.prompt_tokens, p.completion_tokens), (Some(12), Some(5)));
    }

    #[test]
    fn parses_json_completion() {
        let p = parse_json_body(
            r#"{"choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#,
        );
        assert_eq!(p.text.as_deref(), Some("ok"));
        assert_eq!(p.completion_tokens, Some(1));
    }

    #[test]
    fn redacts_secrets() {
        assert_eq!(redact("Authorization", "Bearer meow-abcdefghijkl"), "Bearer meow-abcd… (redacted)");
        assert_eq!(redact("content-type", "application/json"), "application/json");
    }

    #[test]
    fn truncates_on_char_boundary() {
        let t = truncate("あいうえお", 4);
        assert!(t.starts_with("あ\n…"));
    }
}

#[cfg(test)]
mod integration {
    use super::*;
    use crate::config::{ApiKey, AppConfig, EngineKind, GatewayConfig};
    use axum::routing::post;

    async fn mock_upstream() -> u16 {
        async fn chat(headers: HeaderMap, body: Bytes) -> Response {
            let v: Value = serde_json::from_slice(&body).unwrap();
            let auth = headers
                .get("authorization")
                .and_then(|h| h.to_str().ok())
                .unwrap_or("")
                .to_string();
            if v["stream"].as_bool() == Some(true) {
                let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n\
                           data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n\
                           data: {\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2}}\n\n\
                           data: [DONE]\n\n";
                return Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap();
            }
            json_response(json!({
                "choices": [{"message": {"content": format!("t={} auth={auth}", v["temperature"])}}],
                "usage": {"prompt_tokens": 3, "completion_tokens": 1}
            }))
        }
        let app = Router::new().route("/v1/chat/completions", post(chat));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        port
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn routes_authenticates_overrides_and_records() {
        let up = mock_upstream().await;
        let gw_port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let key = "meow-test-key".to_string();
        let shared = Shared::new(AppConfig {
            gateway: GatewayConfig { port: gw_port, ..Default::default() },
            keys: vec![ApiKey { key: key.clone(), name: "tester".into(), ..Default::default() }],
            engines: vec![EngineConfig {
                id: "m1".into(),
                name: "Mock".into(),
                kind: EngineKind::Remote,
                binary: format!("http://127.0.0.1:{up}"),
                aliases: "mock, mock-2".into(),
                overrides: r#"{"temperature": 0.25}"#.into(),
                upstream_key: "up-secret".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        shared.with_engine("m1", |rt| rt.status = EngineStatus::Ready);
        let sup = Supervisor::new(shared.clone(), Handle::current());
        let gw = Gateway::new(shared.clone(), sup, Handle::current());
        gw.restart();
        for _ in 0..50 {
            if shared.gateway.lock().running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let base = format!("http://127.0.0.1:{gw_port}");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let chat = |body: Value, key: Option<&str>| {
            let mut r = client.post(format!("{base}/v1/chat/completions")).json(&body);
            if let Some(k) = key {
                r = r.bearer_auth(k);
            }
            r.send()
        };

        let r = chat(json!({"model": "mock"}), None).await.unwrap();
        assert_eq!(r.status(), 401);

        let r = chat(json!({"model": "MOCK-2", "temperature": 0.9}), Some(&key)).await.unwrap();
        assert_eq!(r.status(), 200);
        assert_eq!(r.headers()["x-meow-engine"], "m1");
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["choices"][0]["message"]["content"], "t=0.25 auth=Bearer up-secret");

        let r = chat(json!({"model": "mock", "stream": true}), Some(&key)).await.unwrap();
        assert_eq!(r.status(), 200);
        let text = r.text().await.unwrap();
        assert!(text.contains("[DONE]"));

        // Unknown model with exactly one running engine falls through to it.
        let r = chat(json!({"model": "nope"}), Some(&key)).await.unwrap();
        assert_eq!(r.status(), 200);

        let r = client
            .post(format!("{base}/engines/missing/v1/chat/completions"))
            .bearer_auth(&key)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404);

        let r = client
            .get(format!("{base}/v1/models"))
            .header("x-api-key", &key)
            .send()
            .await
            .unwrap();
        let v: Value = r.json().await.unwrap();
        let ids: Vec<&str> = v["data"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["mock", "mock-2"]);

        tokio::time::sleep(Duration::from_millis(100)).await;
        let recs = shared.request_summaries();
        assert_eq!(recs.len(), 6);
        assert_eq!(recs[0].status, Some(401));
        let streamed = shared.request(recs[2].id).unwrap();
        assert_eq!(streamed.resp_text.as_deref(), Some("Hello"));
        assert_eq!(streamed.completion_tokens, Some(2));
        assert_eq!(streamed.key_name.as_deref(), Some("tester"));
        assert!(streamed.req_body.contains("0.25"), "override visible in recorded body");
        assert!(streamed.ttfb_ms.is_some());
        assert_eq!(streamed.state, RequestState::Done);
        let log = shared.requests.lock();
        assert_eq!(log.completion_tokens, 4);
        assert_eq!(log.errors, 2);
        drop(log);
        {
            let engines = shared.engines.lock();
            let m1 = &engines["m1"];
            assert_eq!((m1.requests, m1.inflight), (3, 0), "finished requests leave nothing in flight");
            assert!(m1.last_active.is_some());
        }
        gw.stop();
    }
}
