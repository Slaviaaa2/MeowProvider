use std::sync::Arc;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    Sizable as _, WindowExt as _,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{AppView, Page, page_body, scroll_page, theme, theme::FONT_MONO, theme::Palette, widgets::*};
use crate::{
    client::can_update,
    config::{
        ApiKey, AppConfig, KeyCharset, KeyFormat, PathsConfig, START_TIMEOUT_RANGE, STOP_GRACE_RANGE, ThemeChoice,
        config_path,
    },
    state::Shared,
    version::{Build, Relation},
};

/// A key action waiting for its second click.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyConfirm {
    Regenerate,
    Delete,
}

pub struct SettingsInputs {
    pub host: Entity<InputState>,
    pub port: Entity<InputState>,
    pub max_body_kb: Entity<InputState>,
    pub max_records: Entity<InputState>,
    pub range_start: Entity<InputState>,
    pub range_end: Entity<InputState>,
    pub new_key_name: Entity<InputState>,
    pub new_key_value: Entity<InputState>,
    pub key_edit_name: Entity<InputState>,
    pub key_edit_value: Entity<InputState>,
    pub key_prefix: Entity<InputState>,
    pub key_length: Entity<InputState>,
    pub model_dirs: Entity<TextareaState>,
    pub bin_dirs: Entity<TextareaState>,
    pub request_log: Entity<InputState>,
    pub stop_grace: Entity<InputState>,
    pub start_timeout: Entity<InputState>,
}

fn lines(state: &Entity<TextareaState>, cx: &App) -> Vec<String> {
    state.read(cx).value().lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
}

impl SettingsInputs {
    pub fn new(shared: &Arc<Shared>, window: &mut Window, cx: &mut Context<AppView>) -> Self {
        let cfg = shared.config.read().clone();
        let key_edit_value = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Value"));
        let mut area = |v: &[String], ph: &str| {
            let (v, ph) = (v.join("\n"), ph.to_string());
            cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8).placeholder(ph).default_value(v))
        };
        let model_dirs = area(&cfg.paths.model_dirs, "~/models");
        let bin_dirs = area(&cfg.paths.bin_dirs, "~/llama.cpp/build/bin");
        let mut mk = |v: String, ph: &str| {
            let ph = ph.to_string();
            cx.new(|cx| InputState::new(window, cx).placeholder(ph).default_value(v))
        };
        Self {
            host: mk(cfg.gateway.host.clone(), "127.0.0.1"),
            port: mk(cfg.gateway.port.to_string(), "8800"),
            max_body_kb: mk(cfg.gateway.max_body_kb.to_string(), "512"),
            max_records: mk(cfg.gateway.max_records.to_string(), "1000"),
            range_start: mk(cfg.port_range_start.to_string(), "18000"),
            range_end: mk(cfg.port_range_end.to_string(), "18999"),
            new_key_name: mk(String::new(), "Name, e.g. open-webui"),
            new_key_value: mk(String::new(), "Value — empty = generate"),
            key_edit_name: mk(String::new(), "Name"),
            key_edit_value,
            key_prefix: mk(cfg.key_format.prefix.clone(), "none"),
            key_length: mk(cfg.key_format.length.to_string(), "40"),
            model_dirs,
            bin_dirs,
            request_log: mk(cfg.paths.request_log.clone(), &PathsConfig::default_request_log().display().to_string()),
            stop_grace: mk(cfg.stop_grace_secs.to_string(), "15"),
            start_timeout: mk(cfg.start_timeout_secs.to_string(), "900"),
        }
    }
}

fn setting_row(p: &Palette, title: &str, desc: &str, control: impl IntoElement) -> Div {
    h_flex()
        .px_5()
        .py_4()
        .gap_6()
        .items_center()
        .justify_between()
        .border_t_1()
        .border_color(p.border)
        .child(
            v_flex()
                .gap_0p5()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(sel(SharedString::from(format!("{title}-title")), title.to_string())),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.muted)
                        .child(sel(SharedString::from(format!("{title}-desc")), desc.to_string())),
                ),
        )
        .child(h_flex().gap_2().items_center().flex_shrink_0().child(control))
}

/// A settings card; its id scopes the ids of the selectable texts inside it.
fn section(p: &Palette, title: &str, desc: &str) -> Stateful<Div> {
    card(p).id(SharedString::from(title.to_string())).child(
        v_flex()
            .px_5()
            .pt_4()
            .pb_3()
            .gap_0p5()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(sel("section-title", title.to_string())),
            )
            .child(div().text_size(px(12.5)).text_color(p.muted).child(sel("section-desc", desc.to_string()))),
    )
}

impl AppView {
    fn read_num<T: std::str::FromStr>(state: &Entity<InputState>, cx: &App) -> Option<T> {
        state.read(cx).value().trim().parse().ok()
    }

    fn apply_gateway_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.settings.host.read(cx).value().trim().to_string();
        let Some(port) = Self::read_num::<u16>(&self.settings.port, cx).filter(|p| *p > 0) else {
            window.push_notification("Gateway port must be 1–65535", cx);
            return;
        };
        {
            let mut cfg = self.shared.config.write();
            if let Some(e) = cfg.engines.iter().find(|e| e.port == port && e.kind.is_process()) {
                let name = e.name.clone();
                drop(cfg);
                window.push_notification(format!("Port {port} is assigned to engine '{name}'"), cx);
                return;
            }
            cfg.gateway.host = if host.is_empty() { "127.0.0.1".into() } else { host };
            cfg.gateway.port = port;
        }
        self.save_config(window, cx);
        self.backend.gateway_restart();
        window.push_notification("Gateway restarting on the new address", cx);
    }

    pub fn render_settings(&mut self, p: &Palette, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cfg = self.shared.config.read().clone();
        let gw = self.shared.gateway.lock().clone();

        // Gateway
        let mut default_pills = h_flex().gap_1p5().flex_wrap().justify_end().max_w(px(420.));
        let mut options: Vec<(String, String)> = vec![(String::new(), "Auto".into())];
        options.extend(cfg.engines.iter().map(|e| (e.id.clone(), e.name.clone())));
        for (i, (id, label)) in options.into_iter().enumerate() {
            let active = cfg.gateway.default_engine == id;
            default_pills = default_pills.child(
                div()
                    .id(("default-engine", i))
                    .h(px(26.))
                    .px_2p5()
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .border_1()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .when(active, |d| d.bg(p.inverse_bg).border_color(p.inverse_bg).text_color(p.inverse_fg))
                    .when(!active, |d| d.border_color(p.border).text_color(p.fg_2).hover(|s| s.bg(p.hover)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.shared.config.write().gateway.default_engine = id.clone();
                        this.save_config(w, cx);
                        cx.notify();
                    })),
            );
        }

        let service = self.render_service_section(p, cx);

        let gateway = section(p, "Gateway", "One OpenAI/Anthropic-compatible endpoint in front of every engine.")
            .child(setting_row(
                p,
                "Listen address",
                "Use 0.0.0.0 to accept connections from your LAN.",
                h_flex()
                    .gap_2()
                    .child(div().w(px(150.)).child(Input::new(&self.settings.host).small()))
                    .child(div().w(px(90.)).child(Input::new(&self.settings.port).small()))
                    .child(
                        button("apply-addr")
                            .small()
                            .outline()
                            .label("Apply")
                            .on_click(cx.listener(|this, _, w, cx| this.apply_gateway_address(w, cx))),
                    ),
            ))
            .child(setting_row(
                p,
                "Status",
                &match (&gw.error, gw.running) {
                    (Some(e), _) => format!("Error: {e}"),
                    (None, true) => format!("Listening on {}", gw.addr),
                    (None, false) => "Stopped".into(),
                },
                h_flex()
                    .gap_2()
                    .child(
                        button("gw-restart")
                            .small()
                            .outline()
                            .icon(Lucide::RotateCw)
                            .label(if gw.running { "Restart" } else { "Start" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.backend.gateway_restart();
                                cx.notify();
                            })),
                    )
                    .when(gw.running, |d| {
                        d.child(
                            button("gw-stop")
                                .small()
                                .ghost()
                                .icon(Lucide::Square)
                                .label("Stop")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.backend.gateway_stop();
                                    cx.notify();
                                })),
                        )
                    }),
            ))
            .child(setting_row(
                p,
                "Require API key",
                "Clients must send one of the keys below as Bearer token or x-api-key.",
                switch("sw-require").checked(cfg.gateway.require_key).on_click(cx.listener(|this, v: &bool, w, cx| {
                    this.shared.config.write().gateway.require_key = *v;
                    this.save_config(w, cx);
                    cx.notify();
                })),
            ))
            .child(setting_row(
                p,
                "Start gateway with service",
                "Listen as soon as the background service starts.",
                switch("sw-gw-auto").checked(cfg.gateway.autostart).on_click(cx.listener(|this, v: &bool, w, cx| {
                    this.shared.config.write().gateway.autostart = *v;
                    this.save_config(w, cx);
                    cx.notify();
                })),
            ))
            .child(setting_row(
                p,
                "Fallback engine",
                "Where requests go when the model name matches nothing. Auto = the only running engine.",
                default_pills,
            ))
            .child(setting_row(
                p,
                "Swap mode",
                "Starting an engine on demand stops the others first — one model in VRAM at a time.",
                switch("sw-swap").checked(cfg.gateway.swap_mode).on_click(cx.listener(|this, v: &bool, w, cx| {
                    this.shared.config.write().gateway.swap_mode = *v;
                    this.save_config(w, cx);
                    cx.notify();
                })),
            ))
            .child(setting_row(
                p,
                "Start on demand & idle stop",
                "Set per engine: Engines → Edit → Start on demand, then Idle stop (minutes). The engine stops after that long without requests and starts again on the next one.",
                button("open-engines")
                    .small()
                    .outline()
                    .icon(Lucide::Layers)
                    .label("Open Engines")
                    .on_click(cx.listener(|this, _, _, cx| this.go(Page::Engines, cx))),
            ));

        let keys = self.render_keys_section(p, &cfg, cx);

        // Capture
        let capture = section(p, "Request log", "What the gateway records about each request.")
            .child(setting_row(
                p,
                "Capture bodies",
                "Keep request and response payloads for inspection. Auth headers are always redacted.",
                switch("sw-capture").checked(cfg.gateway.capture_bodies).on_click(cx.listener(|this, v: &bool, w, cx| {
                    this.shared.config.write().gateway.capture_bodies = *v;
                    this.save_config(w, cx);
                    cx.notify();
                })),
            ))
            .child(setting_row(
                p,
                "Limits",
                "Max stored size per body (KB) and number of requests kept in memory.",
                h_flex()
                    .gap_2()
                    .child(div().w(px(80.)).child(Input::new(&self.settings.max_body_kb).small()))
                    .child(div().w(px(80.)).child(Input::new(&self.settings.max_records).small()))
                    .child(
                        button("apply-limits")
                            .small()
                            .outline()
                            .label("Apply")
                            .on_click(cx.listener(|this, _, w, cx| {
                                let kb = Self::read_num::<usize>(&this.settings.max_body_kb, cx);
                                let n = Self::read_num::<usize>(&this.settings.max_records, cx);
                                match (kb, n) {
                                    (Some(kb), Some(n)) if kb > 0 && n >= 10 => {
                                        let mut c = this.shared.config.write();
                                        c.gateway.max_body_kb = kb;
                                        c.gateway.max_records = n;
                                        drop(c);
                                        this.save_config(w, cx);
                                        w.push_notification("Limits updated", cx);
                                    }
                                    _ => w.push_notification("Body KB must be > 0 and records ≥ 10", cx),
                                }
                            })),
                    ),
            ))
            .child(setting_row(
                p,
                "Write to disk",
                &format!("Append every finished request to {}", cfg.paths.request_log_path().display()),
                switch("sw-persist").checked(cfg.gateway.persist_log).on_click(cx.listener(|this, v: &bool, w, cx| {
                    this.shared.config.write().gateway.persist_log = *v;
                    this.save_config(w, cx);
                    cx.notify();
                })),
            ));

        // Ports
        let ports = section(p, "Engines", "Defaults for every engine.").child(setting_row(
            p,
            "Auto-assign range",
            "Ports already listening are skipped.",
            h_flex()
                .gap_2()
                .child(div().w(px(80.)).child(Input::new(&self.settings.range_start).small()))
                .child(div().text_color(p.faint).child("–"))
                .child(div().w(px(80.)).child(Input::new(&self.settings.range_end).small()))
                .child(
                    button("apply-range")
                        .small()
                        .outline()
                        .label("Apply")
                        .on_click(cx.listener(|this, _, w, cx| {
                            let a = Self::read_num::<u16>(&this.settings.range_start, cx);
                            let b = Self::read_num::<u16>(&this.settings.range_end, cx);
                            match (a, b) {
                                (Some(a), Some(b)) if a >= 1024 && a <= b => {
                                    let mut c = this.shared.config.write();
                                    c.port_range_start = a;
                                    c.port_range_end = b;
                                    drop(c);
                                    this.save_config(w, cx);
                                    w.push_notification("Port range updated", cx);
                                }
                                _ => w.push_notification("Range must be 1024–65535 with start ≤ end", cx),
                            }
                        })),
                ),
        ))
        .child(setting_row(
            p,
            "Timeouts (seconds)",
            "Stop grace: SIGTERM to SIGKILL when stopping. Start: how long a request waits for an on-demand engine to be ready.",
            h_flex()
                .gap_2()
                .child(div().w(px(70.)).child(Input::new(&self.settings.stop_grace).small()))
                .child(div().w(px(80.)).child(Input::new(&self.settings.start_timeout).small()))
                .child(
                    button("apply-timeouts")
                        .small()
                        .outline()
                        .label("Apply")
                        .on_click(cx.listener(|this, _, w, cx| {
                            let grace = Self::read_num::<u64>(&this.settings.stop_grace, cx);
                            let start = Self::read_num::<u64>(&this.settings.start_timeout, cx);
                            match (grace, start) {
                                (Some(g), Some(s)) if STOP_GRACE_RANGE.contains(&g) && START_TIMEOUT_RANGE.contains(&s) => {
                                    let mut c = this.shared.config.write();
                                    c.stop_grace_secs = g;
                                    c.start_timeout_secs = s;
                                    drop(c);
                                    this.save_config(w, cx);
                                    w.push_notification("Timeouts updated", cx);
                                }
                                _ => w.push_notification(
                                    format!(
                                        "Stop grace {}–{} s, start timeout {}–{} s",
                                        STOP_GRACE_RANGE.start(),
                                        STOP_GRACE_RANGE.end(),
                                        START_TIMEOUT_RANGE.start(),
                                        START_TIMEOUT_RANGE.end()
                                    ),
                                    cx,
                                ),
                            }
                        })),
                ),
        ));

        let paths = self.render_paths_section(p, cx);

        // Appearance
        let mut seg = h_flex().p_0p5().gap_0p5().rounded(px(9.)).bg(p.hover);
        for (i, (choice, label, ico)) in [
            (ThemeChoice::System, "System", Lucide::Monitor),
            (ThemeChoice::Light, "Light", Lucide::Sun),
            (ThemeChoice::Dark, "Dark", Lucide::Moon),
        ]
        .into_iter()
        .enumerate()
        {
            let active = cfg.theme == choice;
            seg = seg.child(
                h_flex()
                    .id(("theme-seg", i))
                    .h(px(28.))
                    .px_3()
                    .gap_1p5()
                    .items_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .when(active, |d| d.bg(p.surface).text_color(p.fg).font_weight(FontWeight::MEDIUM).border_1().border_color(p.border))
                    .when(!active, |d| d.text_color(p.muted))
                    .child(icon_sm(ico, if active { p.fg } else { p.muted }))
                    .child(label)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.shared.config.write().theme = choice;
                        this.save_config(w, cx);
                        theme::apply(choice, Some(w), cx);
                        cx.notify();
                    })),
            );
        }
        let appearance = section(p, "Appearance", "Monochrome, in light or dark.").child(setting_row(
            p,
            "Theme",
            "System follows your desktop setting.",
            seg,
        ));

        let cfg_path = config_path().display().to_string();
        let cfg_path_label = cfg_path.clone();
        let about = section(p, "About", "MeowProvider keeps everything local.").child(setting_row(
            p,
            "Config file",
            &cfg_path_label,
            button("copy-cfg-path")
                .small()
                .ghost()
                .icon(Lucide::Copy)
                .on_click(cx.listener(move |this, _, w, cx| this.copy(cfg_path.clone(), "Path", w, cx))),
        ));

        scroll_page("settings").child(
            page_body()
                .max_w(px(920.))
                .child(page_header(p, "Settings", "Service, gateway, keys, logging and look.", div()))
                .child(service)
                .child(gateway)
                .child(keys)
                .child(capture)
                .child(ports)
                .child(paths)
                .child(appearance)
                .child(about),
        )
    }
}

impl AppView {
    fn render_service_section(&self, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let svc = self.backend.state();
        let status = match (&svc.busy, &svc.info) {
            (Some(busy), _) => busy.to_string(),
            (None, Some(info)) if svc.connected => format!(
                "Running · PID {} · up {} · {}",
                info.pid,
                fmt_uptime(info.uptime_secs + svc.since.map_or(0, |t| t.elapsed().as_secs())),
                if info.systemd { "systemd user unit meow-provider.service" } else { "detached process" },
            ),
            _ => "Not running — the gateway and engines are down".into(),
        };
        let controls = if svc.busy.is_some() {
            h_flex()
        } else if svc.connected {
            h_flex()
                .gap_2()
                .child(
                    button("svc-restart")
                        .small()
                        .outline()
                        .icon(Lucide::RotateCw)
                        .label("Restart")
                        .tooltip("Restarts on the newest build; engines that were running start again")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.backend.restart_service();
                            cx.notify();
                        })),
                )
                .child(
                    button("svc-stop")
                        .small()
                        .ghost()
                        .icon(Lucide::Square)
                        .label("Stop")
                        .tooltip("Stops the gateway and every engine")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.backend.stop_service();
                            cx.notify();
                        })),
                )
        } else {
            h_flex().child(
                button("svc-start")
                    .small()
                    .primary()
                    .icon(Lucide::Play)
                    .label("Start")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.backend.start_service();
                        cx.notify();
                    })),
            )
        };

        let mut section = section(
            p,
            "Service",
            "The gateway and engines run in a background service, so closing this window keeps them serving.",
        )
        .child(setting_row(p, "Status", &status, controls));
        if let Some(info) = svc.info.as_ref().filter(|_| svc.connected) {
            let (svc_build, ours) = (info.build_label(), Build::current().label());
            let (desc, control) = match svc.relation {
                Some(Relation::Same) => (format!("{svc_build} · {}", info.exe), pill(p, "Up to date", p.green).into_any_element()),
                Some(Relation::ServiceOlder) if can_update() => (
                    format!("Service runs {svc_build} · this window is {ours}"),
                    button("svc-update")
                        .small()
                        .primary()
                        .icon(Lucide::CircleArrowUp)
                        .label("Update")
                        .tooltip("Restarts the service on this build; running engines start again")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.backend.restart_service();
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
                Some(Relation::ServiceOlder) => (
                    format!("Service runs {svc_build} · this development build ({ours}) does not install itself"),
                    pill(p, "Different build", p.amber).into_any_element(),
                ),
                _ => (
                    format!("Service runs {svc_build}, newer than this window ({ours}). Open the newest MeowProvider."),
                    pill(p, "Window is older", p.amber).into_any_element(),
                ),
            };
            section = section.child(setting_row(p, "Build", &desc, control));
        }
        if let Some(err) = svc.error {
            section = section.child(
                div()
                    .px_5()
                    .py_3()
                    .border_t_1()
                    .border_color(p.border)
                    .text_size(px(12.5))
                    .text_color(p.red)
                    .child(sel("error", err)),
            );
        }
        section
    }
}

impl AppView {
    fn render_keys_section(&self, p: &Palette, cfg: &AppConfig, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut keys = section(p, "API keys", "Issue a key per client, revoke any time. Engines never see these.");
        for (i, k) in cfg.keys.iter().enumerate() {
            if self.key_edit.as_deref() == Some(k.id.as_str()) {
                keys = keys.child(self.render_key_editor(p, &k.id, cx));
                continue;
            }
            let revealed = self.revealed_keys.contains(&k.id);
            let confirm = self.key_confirm.as_ref().filter(|(id, _)| *id == k.id).map(|(_, c)| *c);
            let id = k.id.clone();
            let key_copy = k.key.clone();
            let regen = if confirm == Some(KeyConfirm::Regenerate) {
                let id = id.clone();
                button(("key-regen-confirm", i))
                    .danger()
                    .xsmall()
                    .icon(Lucide::RefreshCw)
                    .label("Replace value")
                    .tooltip("Clients using the old value stop working")
                    .on_click(cx.listener(move |this, _, w, cx| this.regenerate_key(&id, w, cx)))
            } else {
                let id = id.clone();
                button(("key-regen", i))
                    .ghost()
                    .xsmall()
                    .icon(Lucide::RefreshCw)
                    .tooltip("Regenerate value")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.key_confirm = Some((id.clone(), KeyConfirm::Regenerate));
                        cx.notify();
                    }))
            };
            let delete = if confirm == Some(KeyConfirm::Delete) {
                let id = id.clone();
                button(("key-del-confirm", i))
                    .danger()
                    .xsmall()
                    .icon(Lucide::Trash)
                    .label("Delete key")
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.key_confirm = None;
                        this.shared.config.write().keys.retain(|k| k.id != id);
                        this.save_config(w, cx);
                        w.push_notification("Key deleted", cx);
                        cx.notify();
                    }))
            } else {
                let id = id.clone();
                button(("key-del", i))
                    .ghost()
                    .xsmall()
                    .icon(Lucide::Trash)
                    .tooltip("Revoke and delete")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.key_confirm = Some((id.clone(), KeyConfirm::Delete));
                        cx.notify();
                    }))
            };
            keys = keys.child(
                h_flex()
                    .px_5()
                    .py_3()
                    .gap_4()
                    .items_center()
                    .border_t_1()
                    .border_color(p.border)
                    .child({
                        let id = id.clone();
                        switch(("key-enabled", i)).small().checked(k.enabled).on_click(cx.listener(
                            move |this, v: &bool, w, cx| {
                                if let Some(k) = this.shared.config.write().keys.iter_mut().find(|k| k.id == id) {
                                    k.enabled = *v;
                                }
                                this.save_config(w, cx);
                                cx.notify();
                            },
                        ))
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(sel(("key-name", i), k.name.clone())),
                                    )
                                    .child(
                                        div().text_size(px(11.5)).text_color(p.faint).child(sel(
                                            ("key-created", i),
                                            chrono::DateTime::from_timestamp(k.created, 0)
                                                .map(|d| format!("created {}", d.with_timezone(&chrono::Local).format("%Y-%m-%d")))
                                                .unwrap_or_default(),
                                        )),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(12.))
                                    .text_color(if k.enabled { p.fg_2 } else { p.faint })
                                    .truncate()
                                    .child(sel(("key-value", i), if revealed { k.key.clone() } else { mask_key(&k.key) })),
                            ),
                    )
                    .child({
                        let id = id.clone();
                        button(("key-reveal", i))
                            .ghost()
                            .xsmall()
                            .icon(if revealed { Lucide::EyeOff } else { Lucide::Eye })
                            .tooltip(if revealed { "Hide" } else { "Reveal" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.revealed_keys.remove(&id) {
                                    this.revealed_keys.insert(id.clone());
                                }
                                cx.notify();
                            }))
                    })
                    .child(
                        button(("key-copy", i))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Copy)
                            .tooltip("Copy")
                            .on_click(cx.listener(move |this, _, w, cx| this.copy(key_copy.clone(), "API key", w, cx))),
                    )
                    .child({
                        let id = id.clone();
                        button(("key-edit", i))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Pencil)
                            .tooltip("Rename or set a value")
                            .on_click(cx.listener(move |this, _, w, cx| this.start_key_edit(&id, w, cx)))
                    })
                    .child(regen)
                    .child(delete),
            );
        }

        let fmt = &cfg.key_format;
        let mut seg = h_flex().p_0p5().gap_0p5().rounded(px(9.)).bg(p.hover);
        for (i, charset) in KeyCharset::ALL.into_iter().enumerate() {
            let active = fmt.charset == charset;
            seg = seg.child(
                div()
                    .id(("key-charset", i))
                    .h(px(28.))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .when(active, |d| d.bg(p.surface).text_color(p.fg).font_weight(FontWeight::MEDIUM).border_1().border_color(p.border))
                    .when(!active, |d| d.text_color(p.muted))
                    .child(charset.label())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.shared.config.write().key_format.charset = charset;
                        this.save_config(w, cx);
                        cx.notify();
                    })),
            );
        }

        keys.child(
            h_flex()
                .px_5()
                .py_3()
                .gap_2()
                .border_t_1()
                .border_color(p.border)
                .bg(p.surface_2)
                .child(div().w(px(200.)).child(Input::new(&self.settings.new_key_name).small()))
                .child(div().flex_1().min_w_0().child(Input::new(&self.settings.new_key_value).small()))
                .child(
                    button("key-add")
                        .primary()
                        .small()
                        .icon(Lucide::Plus)
                        .label("Add key")
                        .on_click(cx.listener(|this, _, w, cx| this.add_key(w, cx))),
                ),
        )
        .child(setting_row(
            p,
            "Generated key format",
            "Prefix and random length used for new and regenerated keys. Existing keys keep their value.",
            h_flex()
                .gap_2()
                .child(div().w(px(110.)).child(Input::new(&self.settings.key_prefix).small()))
                .child(div().text_color(p.faint).child("+"))
                .child(div().w(px(64.)).child(Input::new(&self.settings.key_length).small()))
                .child(
                    button("apply-key-format")
                        .small()
                        .outline()
                        .label("Apply")
                        .on_click(cx.listener(|this, _, w, cx| this.apply_key_format(w, cx))),
                ),
        ))
        .child(setting_row(
            p,
            "Characters",
            &format!("e.g. {} · {} random characters · ~{} bits", fmt.example(), fmt.length, fmt.bits()),
            seg,
        ))
    }

    fn render_key_editor(&self, p: &Palette, id: &str, cx: &mut Context<Self>) -> Div {
        let id = id.to_string();
        v_flex()
            .px_5()
            .py_4()
            .gap_3()
            .border_t_1()
            .border_color(p.border)
            .bg(p.surface_2)
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .gap_1p5()
                            .w(px(200.))
                            .child(field_label(p, "Name", None))
                            .child(Input::new(&self.settings.key_edit_name).small()),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .flex_1()
                            .min_w_0()
                            .child(field_label(p, "Value", Some("what clients send as Bearer token or x-api-key")))
                            .child(Input::new(&self.settings.key_edit_value).small().mask_toggle()),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(button("key-edit-cancel").ghost().small().label("Cancel").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.key_edit = None;
                            cx.notify();
                        },
                    )))
                    .child(
                        button("key-edit-save")
                            .primary()
                            .small()
                            .icon(Lucide::Check)
                            .label("Save")
                            .on_click(cx.listener(move |this, _, w, cx| this.save_key_edit(&id, w, cx))),
                    ),
            )
    }

    fn start_key_edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.shared.config.read().keys.iter().find(|k| k.id == id).cloned() else {
            return;
        };
        self.settings.key_edit_name.update(cx, |s, cx| s.set_value(key.name, window, cx));
        self.settings.key_edit_value.update(cx, |s, cx| s.set_value(key.key, window, cx));
        self.key_edit = Some(id.to_string());
        self.key_confirm = None;
        cx.notify();
    }

    fn save_key_edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.settings.key_edit_name.read(cx).value().trim().to_string();
        let value = self.settings.key_edit_value.read(cx).value().trim().to_string();
        if name.is_empty() {
            window.push_notification("Give the key a name", cx);
            return;
        }
        {
            let mut cfg = self.shared.config.write();
            if let Err(err) = cfg.check_key(&value, Some(id)) {
                drop(cfg);
                window.push_notification(err, cx);
                return;
            }
            if let Some(k) = cfg.keys.iter_mut().find(|k| k.id == id) {
                k.name = name;
                k.key = value;
            }
        }
        self.key_edit = None;
        self.save_config(window, cx);
        window.push_notification("Key saved", cx);
        cx.notify();
    }

    fn regenerate_key(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.key_confirm = None;
        let secret = {
            let mut cfg = self.shared.config.write();
            let value = cfg.key_format.generate();
            let Some(k) = cfg.keys.iter_mut().find(|k| k.id == id) else { return };
            k.key = value.clone();
            value
        };
        self.save_config(window, cx);
        self.revealed_keys.insert(id.to_string());
        self.copy(secret, "New key value", window, cx);
        cx.notify();
    }

    fn add_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.settings.new_key_name.read(cx).value().trim().to_string();
        let value = self.settings.new_key_value.read(cx).value().trim().to_string();
        let key = {
            let cfg = self.shared.config.read();
            let value = if value.is_empty() { cfg.key_format.generate() } else { value };
            if let Err(err) = cfg.check_key(&value, None) {
                drop(cfg);
                window.push_notification(err, cx);
                return;
            }
            ApiKey {
                name: if name.is_empty() { format!("key-{}", cfg.keys.len() + 1) } else { name },
                key: value,
                ..Default::default()
            }
        };
        let (id, secret) = (key.id.clone(), key.key.clone());
        self.shared.config.write().keys.push(key);
        self.save_config(window, cx);
        self.revealed_keys.insert(id);
        for input in [&self.settings.new_key_name, &self.settings.new_key_value] {
            input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        }
        self.copy(secret, "New key", window, cx);
        cx.notify();
    }

    fn apply_key_format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prefix = self.settings.key_prefix.read(cx).value().trim().to_string();
        let Some(length) = Self::read_num::<usize>(&self.settings.key_length, cx) else {
            window.push_notification("Random length must be a number", cx);
            return;
        };
        let fmt = KeyFormat { prefix, length, charset: self.shared.config.read().key_format.charset };
        if let Err(err) = fmt.validate() {
            window.push_notification(err, cx);
            return;
        }
        self.shared.config.write().key_format = fmt;
        self.save_config(window, cx);
        window.push_notification("Key format updated", cx);
        cx.notify();
    }
}

impl AppView {
    fn render_paths_section(&self, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let apply = |id: &'static str, cx: &mut Context<Self>, f: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            button(id).small().outline().label("Apply").on_click(cx.listener(move |this, _, w, cx| f(this, w, cx)))
        };
        section(p, "Paths", "Folders the app and its engines use. One per line; ~/ is expanded.")
            .child(setting_row(
                p,
                "Model folders",
                "Scanned for .gguf files (llama.cpp) and model folders with a config.json (vLLM, SGLang), offered as suggestions in the engine form.",
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(div().w(px(320.)).child(Textarea::new(&self.settings.model_dirs)))
                    .child(apply("apply-model-dirs", cx, |this, w, cx| {
                        let dirs = lines(&this.settings.model_dirs, cx);
                        this.shared.config.write().paths.model_dirs = dirs;
                        this.save_paths(w, cx);
                    })),
            ))
            .child(setting_row(
                p,
                "Executable folders",
                "Put in front of PATH for every engine — the service does not see your shell's PATH — and searched for engine executables.",
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(div().w(px(320.)).child(Textarea::new(&self.settings.bin_dirs)))
                    .child(apply("apply-bin-dirs", cx, |this, w, cx| {
                        let dirs = lines(&this.settings.bin_dirs, cx);
                        this.shared.config.write().paths.bin_dirs = dirs;
                        this.save_paths(w, cx);
                    })),
            ))
            .child(setting_row(
                p,
                "Request log file",
                "Where Write to disk appends finished requests. Empty = the default shown.",
                h_flex()
                    .gap_2()
                    .child(div().w(px(320.)).child(Input::new(&self.settings.request_log).small()))
                    .child(apply("apply-request-log", cx, |this, w, cx| {
                        let path = this.settings.request_log.read(cx).value().trim().to_string();
                        if !path.is_empty() && !(path.starts_with('/') || path.starts_with("~/")) {
                            w.push_notification("Use an absolute path or one starting with ~/", cx);
                            return;
                        }
                        this.shared.config.write().paths.request_log = path;
                        this.save_paths(w, cx);
                    })),
            ))
    }

    /// Saves the paths and points out folders that do not exist (they may be on an unmounted drive).
    fn save_paths(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let missing: Vec<String> = {
            let cfg = self.shared.config.read();
            cfg.paths
                .model_dirs()
                .into_iter()
                .chain(cfg.paths.bin_dirs())
                .filter(|d| !d.is_dir())
                .map(|d| d.display().to_string())
                .collect()
        };
        self.save_config(window, cx);
        if missing.is_empty() {
            window.push_notification("Paths saved", cx);
        } else {
            window.push_notification(format!("Saved — not found: {}", missing.join(", ")), cx);
        }
        cx.notify();
    }
}
