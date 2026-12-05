use std::ops::Range;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, Textarea},
    v_flex,
};
use gpui_kit::base::TextSelection;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{
    AppView,
    engine_form::EngineForm,
    theme::{FONT_MONO, Palette, palette},
    widgets::*,
};
use crate::{
    config::{EngineConfig, EngineKind},
    state::{EngineStatus, LogStream},
    supervisor::build_command,
};

const LOG_ROW_H: f32 = 20.;

impl AppView {
    pub fn open_new_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_delete = None;
        let paths = self.shared.config.read().paths.clone();
        self.form = Some(EngineForm::new(None, None, paths, window, cx));
        cx.notify();
    }

    fn open_edit_form(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (cfg, paths) = {
            let c = self.shared.config.read();
            (c.engine(id).cloned(), c.paths.clone())
        };
        if let Some(e) = cfg {
            self.form = Some(EngineForm::new(Some(&e), Some(e.id.clone()), paths, window, cx));
            cx.notify();
        }
    }

    fn duplicate_engine(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (cfg, paths) = {
            let c = self.shared.config.read();
            (c.engine(id).cloned(), c.paths.clone())
        };
        if let Some(mut e) = cfg {
            e.name = format!("{} copy", e.name);
            e.port = 0;
            e.autostart = false;
            self.form = Some(EngineForm::new(Some(&e), None, paths, window, cx));
            cx.notify();
        }
    }

    fn save_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else { return };
        let result = form.validate(&self.shared.config.read(), cx);
        let engine = match result {
            Ok(e) => e,
            Err(err) => {
                form.error = Some(err);
                cx.notify();
                return;
            }
        };
        let mut engine = engine;
        if engine.kind.is_process() && engine.port == 0 {
            let cfg = self.shared.config.read();
            let taken: Vec<u16> = cfg
                .engines
                .iter()
                .filter(|e| e.id != engine.id)
                .map(|e| e.port)
                .chain([cfg.gateway.port])
                .collect();
            if let Some(port) = crate::ports::find_free_port(cfg.port_range_start, cfg.port_range_end, &taken) {
                engine.port = port;
            }
        }
        let id = engine.id.clone();
        let was_running = self.shared.engine_status(&id).is_active();
        let changed_cmd;
        {
            let mut cfg = self.shared.config.write();
            match cfg.engines.iter_mut().find(|e| e.id == id) {
                Some(slot) => {
                    changed_cmd = build_command(slot).display() != build_command(&engine).display()
                        || slot.base_url() != engine.base_url();
                    *slot = engine;
                }
                None => {
                    changed_cmd = false;
                    cfg.engines.push(engine);
                }
            }
        }
        self.save_config(window, cx);
        self.form = None;
        self.selected_engine = Some(id);
        self.log_len_seen = 0;
        if was_running && changed_cmd {
            window.push_notification("Saved — restart the engine to apply the new command", cx);
        } else {
            window.push_notification("Engine saved", cx);
        }
        cx.notify();
    }

    fn delete_engine(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.backend.stop(id);
        {
            let mut cfg = self.shared.config.write();
            cfg.engines.retain(|e| e.id != id);
            if cfg.gateway.default_engine == id {
                cfg.gateway.default_engine.clear();
            }
        }
        // Keep the runtime entry until the process is gone; the watcher clears it.
        self.save_config(window, cx);
        self.confirm_delete = None;
        self.selected_engine = self.shared.config.read().engines.first().map(|e| e.id.clone());
        window.push_notification("Engine removed", cx);
        cx.notify();
    }

    pub fn render_engines(&mut self, p: &Palette, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let engines = self.shared.config.read().engines.clone();
        if self.selected_engine.as_ref().is_none_or(|id| !engines.iter().any(|e| &e.id == id)) {
            self.selected_engine = engines.first().map(|e| e.id.clone());
        }

        let mut list = v_flex().gap_1().p_2();
        for (i, e) in engines.iter().enumerate() {
            let (status, port) = {
                let rt = self.shared.engines.lock();
                rt.get(&e.id)
                    .map(|r| (r.status.clone(), if r.port != 0 { r.port } else { e.port }))
                    .unwrap_or((EngineStatus::Stopped, e.port))
            };
            let selected = self.form.as_ref().is_none_or(|f| f.editing.is_some())
                && self.selected_engine.as_deref() == Some(&e.id);
            let id = e.id.clone();
            let sub = if e.kind.is_process() {
                format!("{} · :{}", e.kind.label(), if port == 0 { "auto".into() } else { port.to_string() })
            } else {
                format!("{} · {}", e.kind.label(), e.base_url().trim_start_matches("https://").trim_start_matches("http://"))
            };
            list = list.child(
                h_flex()
                    .id(("engine-item", i))
                    .px_3()
                    .py_2p5()
                    .gap_3()
                    .rounded(px(9.))
                    .items_center()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.selected))
                    .when(!selected, |d| d.hover(|s| s.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_engine = Some(id.clone());
                        this.form = None;
                        this.confirm_delete = None;
                        this.log_len_seen = 0;
                        this.log_follow = true;
                        cx.notify();
                    }))
                    .child(dot(status_color(p, &status)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if e.enabled { p.fg } else { p.muted })
                                    .truncate()
                                    .child(e.name.clone()),
                            )
                            .child(div().text_size(px(12.)).text_color(p.muted).truncate().child(sub)),
                    )
                    .when(e.on_demand, |d| d.child(icon_sm(Lucide::Zap, p.faint)))
                    .when(e.autostart, |d| d.child(icon_sm(Lucide::Power, p.faint))),
            );
        }
        if engines.is_empty() {
            list = list.child(
                div()
                    .p_3()
                    .text_size(px(12.5))
                    .text_color(p.muted)
                    .child("No engines. Add one to get started."),
            );
        }

        let left = v_flex()
            .w(px(288.))
            .h_full()
            .flex_shrink_0()
            .border_r_1()
            .border_color(p.border)
            .child(
                h_flex()
                    .h(px(56.))
                    .px_4()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_baseline()
                            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Engines"))
                            .child(div().text_size(px(12.)).text_color(p.faint).child(engines.len().to_string())),
                    )
                    .child(
                        button("new-engine")
                            .primary()
                            .xsmall()
                            .icon(Lucide::Plus)
                            .label("New")
                            .on_click(cx.listener(|this, _, w, cx| this.open_new_form(w, cx))),
                    ),
            )
            .child(div().id("engine-list").flex_1().min_h_0().overflow_y_scroll().child(list));

        let right: AnyElement = if self.form.is_some() {
            self.render_form(p, window, cx).into_any_element()
        } else if let Some(e) = self
            .selected_engine
            .clone()
            .and_then(|id| engines.iter().find(|e| e.id == id).cloned())
        {
            self.render_engine_detail(p, &e, cx).into_any_element()
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    empty_state(
                        p,
                        Lucide::Layers,
                        "Bring your engines",
                        "llama.cpp, Strata, vLLM, SGLang, Ollama, any command line server — or a remote OpenAI-compatible API.",
                    )
                    .child(
                        div().pt_2().child(
                            button("empty-new")
                                .primary()
                                .small()
                                .icon(Lucide::Plus)
                                .label("Add engine")
                                .on_click(cx.listener(|this, _, w, cx| this.open_new_form(w, cx))),
                        ),
                    ),
                )
                .into_any_element()
        };

        h_flex()
            .size_full()
            .child(left)
            .child(div().flex_1().min_w_0().h_full().child(right))
    }

    fn render_engine_detail(&mut self, p: &Palette, e: &EngineConfig, cx: &mut Context<Self>) -> impl IntoElement {
        let (status, pid, uptime, rss, requests, errors, command, log_len, log_total, port) = {
            let rt = self.shared.engines.lock();
            match rt.get(&e.id) {
                Some(r) => (
                    r.status.clone(),
                    r.pid,
                    r.started_at.filter(|_| r.status.is_active()).map(|t| t.elapsed().as_secs()),
                    r.rss_kb,
                    r.requests,
                    r.errors,
                    r.command.clone(),
                    r.logs.len(),
                    r.log_total,
                    if r.port != 0 { r.port } else { e.port },
                ),
                None => (EngineStatus::Stopped, None, None, 0, 0, 0, String::new(), 0, 0, e.port),
            }
        };
        let active = status.is_active();
        let command = if command.is_empty() || !e.kind.is_process() {
            if e.kind.is_process() { build_command(e).display() } else { e.base_url() }
        } else {
            command
        };

        if self.log_follow && log_len != self.log_len_seen && log_len > 0 {
            self.log_scroll.scroll_to_item(log_len - 1, ScrollStrategy::Bottom);
        }
        self.log_len_seen = log_len;
        // Past the line cap, old lines drop off the top; a paused view stays on the same lines.
        let first = log_total.saturating_sub(log_len as u64);
        if let Some((id, seen)) = &self.log_first
            && *id == e.id
            && first > *seen
            && !self.log_follow
        {
            let scroll = &self.log_scroll.0.borrow().base_handle;
            let mut offset = scroll.offset();
            offset.y = (offset.y + px(LOG_ROW_H) * (first - seen) as f32).min(px(0.));
            scroll.set_offset(offset);
        }
        self.log_first = Some((e.id.clone(), first));

        let id = e.id.clone();
        let confirm = self.confirm_delete.as_deref() == Some(&e.id);
        let actions = h_flex()
            .gap_2()
            .child({
                let id = id.clone();
                if active {
                    button("stop")
                        .outline()
                        .small()
                        .icon(Lucide::Square)
                        .label(if status == EngineStatus::Stopping { "Stopping…" } else { "Stop" })
                        .disabled(status == EngineStatus::Stopping)
                        .when(status == EngineStatus::Stopping, |b| b.cursor_not_allowed())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.backend.stop(&id);
                            cx.notify();
                        }))
                } else {
                    button("start")
                        .primary()
                        .small()
                        .icon(Lucide::Play)
                        .label("Start")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.backend.start(&id);
                            cx.notify();
                        }))
                }
            })
            .child({
                let id = id.clone();
                button("restart")
                    .outline()
                    .small()
                    .icon(Lucide::RotateCw)
                    .tooltip("Restart")
                    .disabled(!active)
                    .when(!active, |b| b.cursor_not_allowed())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.backend.restart(&id);
                        cx.notify();
                    }))
            })
            .child({
                let id = id.clone();
                button("edit")
                    .outline()
                    .small()
                    .icon(Lucide::Pencil)
                    .label("Edit")
                    .on_click(cx.listener(move |this, _, w, cx| this.open_edit_form(&id, w, cx)))
            })
            .child({
                let id = id.clone();
                button("dup")
                    .ghost()
                    .small()
                    .icon(Lucide::CopyPlus)
                    .tooltip("Duplicate")
                    .on_click(cx.listener(move |this, _, w, cx| this.duplicate_engine(&id, w, cx)))
            })
            .child({
                let id = id.clone();
                if confirm {
                    button("delete-confirm")
                        .danger()
                        .small()
                        .icon(Lucide::Trash)
                        .label("Confirm delete")
                        .on_click(cx.listener(move |this, _, w, cx| this.delete_engine(&id, w, cx)))
                } else {
                    button("delete")
                        .ghost()
                        .small()
                        .icon(Lucide::Trash)
                        .tooltip("Delete")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.confirm_delete = Some(id.clone());
                            cx.notify();
                        }))
                }
            });

        let endpoint = if e.kind.is_process() {
            format!("http://{}:{}", if e.host == "0.0.0.0" { "127.0.0.1" } else { &e.host }, port)
        } else {
            e.base_url()
        };
        let aliases = {
            let a = e.alias_list();
            if a.is_empty() { e.id.clone() } else { a.join(", ") }
        };
        let routed_via = format!("{}/engines/{}", self.gateway_url().trim_end_matches("/v1"), e.id);
        let info = card(p).child(
            v_flex()
                .p_5()
                .gap_5()
                .child(
                    h_flex()
                        .gap_6()
                        .child(kv(p, "Gateway model", div().font_family(FONT_MONO).text_size(px(12.5)).truncate().child(sel("aliases", aliases))).flex_1())
                        .child(kv(p, "Direct endpoint", div().font_family(FONT_MONO).text_size(px(12.5)).truncate().child(sel("endpoint", endpoint))).flex_1())
                        .child(kv(p, "Uptime", sel("uptime", uptime.map(fmt_uptime).unwrap_or_else(|| "—".into()))).w(px(110.))),
                )
                .child(
                    h_flex()
                        .gap_6()
                        .child(kv(p, "PID", sel("pid", pid.map(|p| p.to_string()).unwrap_or_else(|| "—".into()))).flex_1())
                        .child(kv(p, "Memory", sel("memory", if rss > 0 { fmt_kb(rss) } else { "—".into() })).flex_1())
                        .child(
                            kv(
                                p,
                                "Requests",
                                sel(
                                    "requests",
                                    format!("{requests}{}", if errors > 0 { format!(" · {errors} err") } else { String::new() }),
                                ),
                            )
                            .flex_1(),
                        )
                        .child(
                            kv(
                                p,
                                "Gateway",
                                h_flex()
                                    .gap_1p5()
                                    .child(sel("routable", if e.enabled { "Routable" } else { "Disabled" }))
                                    .when(e.on_demand, |d| d.child(tag(p, "on-demand")))
                                    .when(e.on_demand && e.idle_stop_mins > 0, |d| {
                                        d.child(tag(p, format!("idle stop {}m", e.idle_stop_mins)))
                                    })
                                    .when(e.autostart, |d| d.child(tag(p, "autostart"))),
                            )
                            .w(px(220.)),
                        ),
                )
                .child(
                    v_flex()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(div().text_size(px(11.5)).text_color(p.faint).font_weight(FontWeight::MEDIUM).child(if e.kind.is_process() { "COMMAND" } else { "UPSTREAM" }))
                                .child({
                                    let c = command.clone();
                                    button("copy-cmd")
                                        .ghost()
                                        .xsmall()
                                        .icon(Lucide::Copy)
                                        .on_click(cx.listener(move |this, _, w, cx| this.copy(c.clone(), "Command", w, cx)))
                                }),
                        )
                        .child(
                            div()
                                .p_3()
                                .rounded(px(8.))
                                .bg(p.surface_2)
                                .border_1()
                                .border_color(p.border)
                                .font_family(FONT_MONO)
                                .text_size(px(12.))
                                .text_color(p.fg_2)
                                .child(sel("command", command)),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.faint)
                                .child(sel("routed-via", format!("Also reachable at {routed_via}/…"))),
                        ),
                ),
        );

        let failure = match &status {
            EngineStatus::Failed(msg) => Some(msg.clone()),
            _ => None,
        };

        let log_id = e.id.clone();
        let logs = card(p)
            .flex_1()
            .min_h(px(220.))
            .child(
                card_header(p, "Logs")
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(div().text_size(px(11.5)).text_color(p.faint).mr_2().child(format!("{log_len} lines")))
                            .child(
                                button("follow")
                                    .ghost()
                                    .xsmall()
                                    .icon(if self.log_follow { Lucide::Pause } else { Lucide::Play })
                                    .label(if self.log_follow { "Following" } else { "Paused" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.log_follow = !this.log_follow;
                                        this.log_len_seen = 0;
                                        cx.notify();
                                    })),
                            )
                            .child({
                                let id = log_id.clone();
                                button("copy-logs")
                                    .ghost()
                                    .xsmall()
                                    .icon(Lucide::Copy)
                                    .tooltip("Copy all")
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        let text = this
                                            .shared
                                            .engines
                                            .lock()
                                            .get(&id)
                                            .map(|r| {
                                                r.logs
                                                    .iter()
                                                    .map(|l| format!("{} {}", l.time.format("%H:%M:%S"), l.text))
                                                    .collect::<Vec<_>>()
                                                    .join("\n")
                                            })
                                            .unwrap_or_default();
                                        this.copy(text, "Logs", w, cx);
                                    }))
                            })
                            .child({
                                let id = log_id.clone();
                                button("clear-logs")
                                    .ghost()
                                    .xsmall()
                                    .icon(Lucide::Eraser)
                                    .tooltip("Clear")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.backend.clear_logs(&id);
                                        this.log_len_seen = 0;
                                        cx.notify();
                                    }))
                            }),
                    ),
            )
            .child(if log_len == 0 {
                div()
                    .flex_1()
                    .p_4()
                    .font_family(FONT_MONO)
                    .text_size(px(12.))
                    .text_color(p.faint)
                    .child("No output yet. Start the engine to stream its stdout and stderr here.")
                    .into_any_element()
            } else {
                // Touching the log holds it still, so following never scrolls lines out from under a
                // selection or a line being read; scrolling back to the end follows again.
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.log_follow {
                                this.log_follow = false;
                                cx.notify();
                            }
                        }),
                    )
                    // Runs after the list applied the scroll.
                    .on_scroll(cx.listener(|this, _, window, cx| {
                        let follow = this.log_scroll.is_scrolled_to_end().unwrap_or(true)
                            && !TextSelection::has_selection(window, cx);
                        if follow != this.log_follow {
                            this.log_follow = follow;
                            this.log_len_seen = 0;
                            cx.notify();
                        }
                    }))
                    .child(
                        uniform_list(
                            "engine-logs",
                            log_len,
                            cx.processor(move |this, range: Range<usize>, _w, cx| this.render_log_rows(&log_id, range, cx)),
                        )
                        .track_scroll(&self.log_scroll)
                        .flex_1()
                        .py_2(),
                    )
                    .into_any_element()
            });

        // Scopes the selectable texts' ids to this engine, so a selection never carries over.
        v_flex()
            .id(SharedString::from(format!("engine-detail-{}", e.id)))
            .size_full()
            .px_8()
            .pt_6()
            .pb_6()
            .gap_4()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_4()
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(sel("name", e.name.clone())),
                            )
                            .child(tag(p, e.kind.label()))
                            .child(status_pill(p, &status)),
                    )
                    .child(actions),
            )
            .when_some(failure, |d, msg| {
                d.child(
                    h_flex()
                        .p_3()
                        .gap_2()
                        .items_start()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(p.red.opacity(0.4))
                        .bg(p.red.opacity(0.06))
                        .child(icon_sm(Lucide::CircleAlert, p.red))
                        .child(div().text_size(px(12.5)).text_color(p.red).child(sel("failure", msg))),
                )
            })
            .child(info)
            .child(logs)
    }

    fn render_log_rows(&mut self, id: &str, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette(cx);
        let rt = self.shared.engines.lock();
        let Some(r) = rt.get(id) else { return Vec::new() };
        // Ids follow the line, not the row, so a selection stays put as old lines drop off.
        let first = r.log_total.saturating_sub(r.logs.len() as u64);
        range
            .filter_map(|i| r.logs.get(i).map(|l| (first + i as u64, l)))
            .map(|(n, l)| {
                let lower_err = l.stream != LogStream::System
                    && (l.text.contains("error") || l.text.contains("ERROR") || l.text.contains("Error"));
                let color = match l.stream {
                    LogStream::System => p.fg,
                    _ if lower_err => p.red,
                    _ => p.fg_2,
                };
                // One text per line, so a selection copies "time  message" lines; the
                // fixed-width time keeps the messages aligned.
                let time = l.time.format("%H:%M:%S").to_string();
                let marker = if l.stream == LogStream::System { "▸ " } else { "" };
                let line = format!("{time}  {marker}{}", l.text);
                let dim = HighlightStyle { color: Some(p.faint), font_weight: Some(FontWeight::NORMAL), ..Default::default() };
                div()
                    .w_full()
                    .h(px(LOG_ROW_H))
                    .px_4()
                    .font_family(FONT_MONO)
                    .text_size(px(12.))
                    .truncate()
                    .text_color(color)
                    .when(l.stream == LogStream::System, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(sel(("log", n), line).highlights([(0..time.len(), dim)]))
                    .into_any_element()
            })
            .collect()
    }

    fn render_form(&mut self, p: &Palette, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = self.form.as_ref().expect("form open");
        let kind = form.kind;
        let editing = form.editing.is_some();
        let preview = match form.to_config(cx) {
            Ok(c) if c.kind.is_process() => {
                let text = build_command(&c).display();
                if c.port == 0 { text.replace("--port 0", "--port <auto>") } else { text }
            }
            Ok(c) => format!("{} (proxied, no local process)", c.base_url()),
            Err(e) => e,
        };

        let mut kinds = h_flex().gap_1p5().flex_wrap();
        for (i, k) in EngineKind::ALL.iter().copied().enumerate() {
            let active = k == kind;
            kinds = kinds.child(
                div()
                    .id(("kind", i))
                    .h(px(30.))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .border_1()
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .when(active, |d| {
                        d.bg(p.inverse_bg)
                            .border_color(p.inverse_bg)
                            .text_color(p.inverse_fg)
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!active, |d| {
                        d.border_color(p.border).text_color(p.fg_2).hover(|s| s.bg(p.hover))
                    })
                    .child(k.label())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if let Some(f) = this.form.as_mut() {
                            f.set_kind(k, w, cx);
                        }
                        cx.notify();
                    })),
            );
        }

        let field = |label: &str, hint: Option<&str>, el: AnyElement| {
            v_flex().gap_1p5().flex_1().min_w_0().child(field_label(p, label, hint)).child(el)
        };

        let chips = |items: Vec<(String, String)>, target: &'static str, cx: &mut Context<Self>| {
            let mut row = h_flex().gap_1p5().flex_wrap();
            for (i, (label, value)) in items.into_iter().enumerate() {
                row = row.child(
                    div()
                        .id((target, i))
                        .h(px(24.))
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(p.border)
                        .bg(p.surface_2)
                        .cursor_pointer()
                        .hover(|s| s.border_color(p.border_strong))
                        .max_w_full()
                        .overflow_hidden()
                        .font_family(FONT_MONO)
                        .text_size(px(11.))
                        .text_color(p.muted)
                        .child(div().min_w_0().truncate().child(label))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            if let Some(f) = this.form.as_ref() {
                                let state = if target == "bin-chip" { f.binary.clone() } else { f.model.clone() };
                                let v = value.clone();
                                state.update(cx, |s, cx| s.set_value(v, w, cx));
                            }
                            cx.notify();
                        })),
                );
            }
            row
        };
        let bin_chips: Vec<(String, String)> = form.detected_bins.iter().map(|b| (format!("found {b}"), b.clone())).collect();
        let model_chips = form.detected_models.clone();

        let toggle = |id: &'static str, label: &'static str, desc: &'static str, on: bool, cx: &mut Context<Self>| {
            h_flex()
                .gap_3()
                .items_center()
                .flex_1()
                .child(
                    switch(id).checked(on).small().on_click(cx.listener(move |this, v: &bool, _, cx| {
                        if let Some(f) = this.form.as_mut() {
                            match id {
                                "sw-enabled" => f.enabled = *v,
                                "sw-autostart" => f.autostart = *v,
                                _ => f.on_demand = *v,
                            }
                        }
                        cx.notify();
                    })),
                )
                .child(
                    v_flex()
                        .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(label))
                        .child(div().text_size(px(11.5)).text_color(p.muted).child(desc)),
                )
        };

        let is_process = kind.is_process();
        let body = v_flex()
            .gap_5()
            .child(v_flex().gap_2().child(field_label(p, "Engine type", None)).child(kinds))
            .child(
                h_flex()
                    .gap_4()
                    .child(field("Name", None, Input::new(&form.name).into_any_element()))
                    .child(field(
                        "Model names",
                        Some("comma separated · how clients address it"),
                        Input::new(&form.aliases).into_any_element(),
                    )),
            )
            .child(
                v_flex()
                    .gap_1p5()
                    .child(field(kind.binary_label(), None, Input::new(&form.binary).into_any_element()))
                    .when(!bin_chips.is_empty(), |d| d.child(chips(bin_chips, "bin-chip", cx))),
            )
            .child(
                v_flex()
                    .gap_1p5()
                    .child(field(kind.model_label(), None, Input::new(&form.model).into_any_element()))
                    .when(!model_chips.is_empty(), |d| d.child(chips(model_chips, "model-chip", cx))),
            )
            .when(is_process, |d| {
                d.child(
                    h_flex()
                        .gap_4()
                        .child(field("Host", None, Input::new(&form.host).into_any_element()))
                        .child(field("Port", Some("empty = auto-assign"), Input::new(&form.port).into_any_element())),
                )
                .child(field(
                    "Extra arguments",
                    Some("{port} {host} {model} {alias} are substituted"),
                    Textarea::new(&form.args).into_any_element(),
                ))
            })
            .child(
                h_flex()
                    .gap_4()
                    .child(toggle("sw-enabled", "Routable", "Gateway may send traffic here", form.enabled, cx))
                    .when(is_process, |d| {
                        d.child(toggle("sw-autostart", "Start with app", "Launch when MeowProvider opens", form.autostart, cx))
                    })
                    .when(is_process, |d| {
                        d.child(toggle("sw-ondemand", "Start on demand", "Boot on first request", form.on_demand, cx))
                    }),
            )
            .when(is_process, |d| {
                let hint = if form.on_demand {
                    "minutes without requests, then stop until the next one · empty = never"
                } else {
                    "needs Start on demand, so the next request can wake it"
                };
                d.child(
                    h_flex()
                        .gap_4()
                        .child(field(
                            "Idle stop",
                            Some(hint),
                            Input::new(&form.idle_stop).disabled(!form.on_demand).into_any_element(),
                        ))
                        .child(div().flex_1()),
                )
            })
            .child(
                h_flex()
                    .id("adv-toggle")
                    .gap_1p5()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .text_color(p.muted)
                    .hover(|s| s.text_color(p.fg))
                    .child(
                        icon_sm(Lucide::ChevronRight, p.muted)
                            .when(form.show_advanced, |i| i.rotate(gpui_kit::percentage(0.25))),
                    )
                    .child("Advanced — environment, health check, upstream key, request overrides")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(f) = this.form.as_mut() {
                            f.show_advanced = !f.show_advanced;
                        }
                        cx.notify();
                    })),
            )
            .when(form.show_advanced, |d| {
                d.child(
                    v_flex()
                        .gap_4()
                        .pl_4()
                        .border_l_1()
                        .border_color(p.border)
                        .when(is_process, |d| {
                            d.child(field("Environment", Some("KEY=VALUE per line"), Textarea::new(&form.env).into_any_element()))
                                .child(
                                    h_flex()
                                        .gap_4()
                                        .child(field("Working directory", None, Input::new(&form.workdir).into_any_element()))
                                        .child(field("Health path", None, Input::new(&form.health).into_any_element())),
                                )
                        })
                        .when(!is_process, |d| {
                            d.child(field("Health path", None, Input::new(&form.health).into_any_element()))
                        })
                        .child(field(
                            "Upstream API key",
                            Some("sent to the engine instead of the client's key"),
                            Input::new(&form.upstream_key).mask_toggle().into_any_element(),
                        ))
                        .child(field(
                            "Request overrides",
                            Some("JSON merged into every request body · null removes a field"),
                            Textarea::new(&form.overrides).into_any_element(),
                        )),
                )
            })
            .child(
                v_flex()
                    .gap_1p5()
                    .child(field_label(p, if is_process { "Command preview" } else { "Upstream" }, None))
                    .child(
                        div()
                            .p_3()
                            .rounded(px(8.))
                            .bg(p.surface_2)
                            .border_1()
                            .border_color(p.border)
                            .font_family(FONT_MONO)
                            .text_size(px(12.))
                            .text_color(p.fg_2)
                            .child(sel("preview", preview)),
                    ),
            )
            .when_some(form.error.clone(), |d, err| {
                d.child(
                    h_flex()
                        .p_3()
                        .gap_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.red.opacity(0.4))
                        .bg(p.red.opacity(0.06))
                        .child(icon_sm(Lucide::CircleAlert, p.red))
                        .child(div().text_size(px(12.5)).text_color(p.red).child(sel("form-error", err))),
                )
            });

        v_flex()
            .size_full()
            .child(
                h_flex()
                    .h(px(56.))
                    .px_8()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if editing { "Edit engine" } else { "New engine" }),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                button("form-cancel")
                                    .ghost()
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.form = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button("form-save")
                                    .primary()
                                    .small()
                                    .icon(Lucide::Check)
                                    .label(if editing { "Save changes" } else { "Create engine" })
                                    .on_click(cx.listener(|this, _, w, cx| this.save_form(w, cx))),
                            ),
                    ),
            )
            .child(
                div()
                    .id("form-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(div().max_w(px(860.)).px_8().py_6().child(body)),
            )
    }
}
