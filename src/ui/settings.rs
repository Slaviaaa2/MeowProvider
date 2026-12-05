use std::sync::Arc;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    Sizable as _, WindowExt as _,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{AppView, page_body, scroll_page, theme, theme::FONT_MONO, theme::Palette, widgets::*};
use crate::{
    config::{ApiKey, ThemeChoice, config_path, data_dir},
    state::Shared,
};

pub struct SettingsInputs {
    pub host: Entity<InputState>,
    pub port: Entity<InputState>,
    pub max_body_kb: Entity<InputState>,
    pub max_records: Entity<InputState>,
    pub range_start: Entity<InputState>,
    pub range_end: Entity<InputState>,
    pub new_key_name: Entity<InputState>,
}

impl SettingsInputs {
    pub fn new(shared: &Arc<Shared>, window: &mut Window, cx: &mut Context<AppView>) -> Self {
        let cfg = shared.config.read().clone();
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
            new_key_name: mk(String::new(), "Key name, e.g. open-webui"),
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
            ));

        // Keys
        let mut keys = section(p, "API keys", "Issue a key per client, revoke any time. Engines never see these.");
        for (i, k) in cfg.keys.iter().enumerate() {
            let revealed = self.revealed_keys.contains(&k.id);
            let (id_reveal, id_toggle, id_del, key_copy) = (k.id.clone(), k.id.clone(), k.id.clone(), k.key.clone());
            keys = keys.child(
                h_flex()
                    .px_5()
                    .py_3()
                    .gap_4()
                    .items_center()
                    .border_t_1()
                    .border_color(p.border)
                    .child(
                        switch(("key-enabled", i)).small().checked(k.enabled).on_click(cx.listener(
                            move |this, v: &bool, w, cx| {
                                if let Some(k) = this.shared.config.write().keys.iter_mut().find(|k| k.id == id_toggle) {
                                    k.enabled = *v;
                                }
                                this.save_config(w, cx);
                                cx.notify();
                            },
                        )),
                    )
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
                    .child(
                        button(("key-reveal", i))
                            .ghost()
                            .xsmall()
                            .icon(if revealed { Lucide::EyeOff } else { Lucide::Eye })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.revealed_keys.remove(&id_reveal) {
                                    this.revealed_keys.insert(id_reveal.clone());
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        button(("key-copy", i))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Copy)
                            .on_click(cx.listener(move |this, _, w, cx| this.copy(key_copy.clone(), "API key", w, cx))),
                    )
                    .child(
                        button(("key-del", i))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Trash)
                            .tooltip("Revoke and delete")
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.shared.config.write().keys.retain(|k| k.id != id_del);
                                this.save_config(w, cx);
                                w.push_notification("Key deleted", cx);
                                cx.notify();
                            })),
                    ),
            );
        }
        keys = keys.child(
            h_flex()
                .px_5()
                .py_3()
                .gap_2()
                .border_t_1()
                .border_color(p.border)
                .bg(p.surface_2)
                .child(div().flex_1().child(Input::new(&self.settings.new_key_name).small()))
                .child(
                    button("key-add")
                        .primary()
                        .small()
                        .icon(Lucide::Plus)
                        .label("Generate key")
                        .on_click(cx.listener(|this, _, w, cx| {
                            let name = this.settings.new_key_name.read(cx).value().trim().to_string();
                            let key = ApiKey {
                                name: if name.is_empty() { format!("key-{}", this.shared.config.read().keys.len() + 1) } else { name },
                                ..Default::default()
                            };
                            let (id, secret) = (key.id.clone(), key.key.clone());
                            this.shared.config.write().keys.push(key);
                            this.save_config(w, cx);
                            this.revealed_keys.insert(id);
                            this.settings.new_key_name.update(cx, |s, cx| s.set_value(String::new(), w, cx));
                            this.copy(secret, "New key", w, cx);
                            cx.notify();
                        })),
                ),
        );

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
                &format!("Append every finished request to {}", data_dir().join("requests.jsonl").display()),
                switch("sw-persist").checked(cfg.gateway.persist_log).on_click(cx.listener(|this, v: &bool, w, cx| {
                    this.shared.config.write().gateway.persist_log = *v;
                    this.save_config(w, cx);
                    cx.notify();
                })),
            ));

        // Ports
        let ports = section(p, "Engine ports", "Range used when an engine has no fixed port.").child(setting_row(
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
        ));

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
                        .tooltip("Stops every engine, then starts the newest build")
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
            let outdated = crate::service::is_outdated(info.pid);
            let desc = if outdated {
                format!("{} (v{}) — a newer build is installed; restart to switch", info.exe, info.version)
            } else {
                format!("{} (v{})", info.exe, info.version)
            };
            section = section.child(setting_row(
                p,
                "Build",
                &desc,
                if outdated { pill(p, "Update on restart", p.amber) } else { div() },
            ));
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
