use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    Sizable as _,
    button::ButtonVariants as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{AppView, Page, page_body, scroll_page, theme::FONT_MONO, theme::Palette, widgets::*};
use crate::state::{EngineStatus, RequestState};

impl AppView {
    pub fn render_overview(&mut self, p: &Palette, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let url = self.gateway_url();
        let (key, require_key, engines) = {
            let cfg = self.shared.config.read();
            (
                cfg.keys.iter().find(|k| k.enabled).map(|k| k.key.clone()),
                cfg.gateway.require_key,
                cfg.engines.clone(),
            )
        };
        let gw = self.shared.gateway.lock().clone();
        let summaries = self.shared.request_summaries();
        let (total, errors, out_tokens) = {
            let log = self.shared.requests.lock();
            (log.total, log.errors, log.completion_tokens)
        };
        let finished: Vec<u64> = summaries
            .iter()
            .rev()
            .filter(|r| r.state == RequestState::Done)
            .filter_map(|r| r.duration_ms)
            .take(50)
            .collect();
        let avg_latency = (!finished.is_empty()).then(|| finished.iter().sum::<u64>() / finished.len() as u64);
        let statuses: Vec<(EngineStatus, u16, u64)> = {
            let rt = self.shared.engines.lock();
            engines
                .iter()
                .map(|e| {
                    rt.get(&e.id)
                        .map(|r| (r.status.clone(), if r.port != 0 { r.port } else { e.port }, r.rss_kb))
                        .unwrap_or((EngineStatus::Stopped, e.port, 0))
                })
                .collect()
        };
        let running = statuses.iter().filter(|s| s.0.is_active()).count();
        let ready = statuses.iter().filter(|s| s.0 == EngineStatus::Ready).count();
        let gpus = self.shared.gpus.lock().clone();

        let key_text = match (&key, self.key_revealed_overview) {
            (Some(k), true) => k.clone(),
            (Some(k), false) => mask_key(k),
            (None, _) => "no enabled key".into(),
        };

        // Hero: the one endpoint + key clients need.
        let hero = card(p)
            .child(
                h_flex()
                    .p_5()
                    .gap_6()
                    .items_center()
                    .justify_between()
                    .child(
                        v_flex()
                            .gap_3()
                            .min_w_0()
                            .flex_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(div().text_size(px(12.5)).text_color(p.muted).child(sel("hero-label", "Unified endpoint")))
                                    .child(if gw.running {
                                        pill(p, "Listening", p.green)
                                    } else if gw.error.is_some() {
                                        pill(p, "Error", p.red)
                                    } else {
                                        pill(p, "Stopped", p.faint)
                                    }),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(px(20.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.fg)
                                            .truncate()
                                            .child(sel("hero-url", url.clone())),
                                    )
                                    .child(
                                        button("copy-url")
                                            .ghost()
                                            .xsmall()
                                            .icon(Lucide::Copy)
                                            .tooltip("Copy base URL")
                                            .on_click(cx.listener(move |this, _, w, cx| {
                                                this.copy(url.clone(), "Base URL", w, cx)
                                            })),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(icon_sm(Lucide::Key, p.muted))
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(px(12.5))
                                            .text_color(p.fg_2)
                                            .child(sel("hero-key", key_text)),
                                    )
                                    .child(
                                        button("reveal-key")
                                            .ghost()
                                            .xsmall()
                                            .icon(if self.key_revealed_overview { Lucide::EyeOff } else { Lucide::Eye })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.key_revealed_overview = !this.key_revealed_overview;
                                                cx.notify();
                                            })),
                                    )
                                    .when_some(key.clone(), |d, k| {
                                        d.child(
                                            button("copy-key")
                                                .ghost()
                                                .xsmall()
                                                .icon(Lucide::Copy)
                                                .tooltip("Copy API key")
                                                .on_click(cx.listener(move |this, _, w, cx| {
                                                    this.copy(k.clone(), "API key", w, cx)
                                                })),
                                        )
                                    })
                                    .when(!require_key, |d| {
                                        d.child(tag(p, "auth off"))
                                    }),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .flex_shrink_0()
                            .items_end()
                            .child(div().text_size(px(12.)).text_color(p.faint).child(sel("hero-compat", "OpenAI · Anthropic compatible")))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.faint)
                                    .child(sel("hero-routes", "Routes by model name or /engines/{id}/…")),
                            )
                            .when_some(gw.error.clone(), |d, e| {
                                d.child(div().text_size(px(12.)).text_color(p.red).child(sel("hero-error", e)))
                            }),
                    ),
            );

        let stats = h_flex()
            .gap_4()
            .w_full()
            .child(stat_tile(
                p,
                Lucide::Layers,
                "Engines",
                format!("{running} / {}", engines.len()),
                format!("{ready} ready"),
            ))
            .child(stat_tile(
                p,
                Lucide::Activity,
                "Requests",
                fmt_count(total),
                if errors > 0 { format!("{errors} errors") } else { "no errors".into() },
            ))
            .child(stat_tile(
                p,
                Lucide::Sparkles,
                "Tokens generated",
                fmt_count(out_tokens),
                format!("{} prompt", fmt_count(self.shared.requests.lock().prompt_tokens)),
            ))
            .child(stat_tile(
                p,
                Lucide::Gauge,
                "Avg latency",
                avg_latency.map(fmt_ms).unwrap_or_else(|| "—".into()),
                format!("last {} requests", finished.len()),
            ));

        let mut engine_rows = v_flex();
        if engines.is_empty() {
            engine_rows = engine_rows.child(
                empty_state(p, Lucide::Layers, "No engines yet", "Add llama.cpp, Strata, vLLM or any OpenAI-compatible server.")
                    .child(
                        div().pt_2().child(
                            button("ov-add")
                                .primary()
                                .small()
                                .icon(Lucide::Plus)
                                .label("Add engine")
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.go(Page::Engines, cx);
                                    this.open_new_form(w, cx);
                                })),
                        ),
                    ),
            );
        }
        for (i, (e, (status, port, rss))) in engines.iter().zip(statuses.iter()).enumerate() {
            let id = e.id.clone();
            let id2 = e.id.clone();
            let active = status.is_active();
            engine_rows = engine_rows.child(
                h_flex()
                    .id(("ov-engine", i))
                    .px_4()
                    .h(px(52.))
                    .gap_3()
                    .items_center()
                    .when(i > 0, |d| d.border_t_1().border_color(p.border))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.surface_2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_engine = Some(id.clone());
                        this.form = None;
                        this.go(Page::Engines, cx);
                    }))
                    .child(dot(status_color(p, status)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(13.5)).font_weight(FontWeight::MEDIUM).truncate().child(e.name.clone()))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.muted)
                                    .truncate()
                                    .child(format!("{} · {}", status.label(), e.primary_alias())),
                            ),
                    )
                    .child(tag(p, e.kind.label()))
                    .when(e.kind.is_process(), |d| d.child(tag(p, format!(":{port}"))))
                    .when(*rss > 0, |d| d.child(div().w(px(64.)).text_size(px(12.)).text_color(p.muted).text_right().child(fmt_kb(*rss))))
                    .child(
                        button(("ov-toggle", i))
                            .xsmall()
                            .outline()
                            .icon(if active { Lucide::Square } else { Lucide::Play })
                            .tooltip(if active { "Stop" } else { "Start" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if active {
                                    this.backend.stop(&id2);
                                } else {
                                    this.backend.start(&id2);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }

        let recent: Vec<_> = summaries.iter().rev().take(8).cloned().collect();
        let mut recent_rows = v_flex();
        if recent.is_empty() {
            recent_rows = recent_rows.child(empty_state(
                p,
                Lucide::Inbox,
                "No traffic yet",
                "Point a client at the endpoint above and requests show up here live.",
            ));
        }
        for (i, r) in recent.iter().enumerate() {
            let id = r.id;
            recent_rows = recent_rows.child(
                h_flex()
                    .id(("ov-req", i))
                    .px_4()
                    .h(px(40.))
                    .gap_3()
                    .items_center()
                    .when(i > 0, |d| d.border_t_1().border_color(p.border))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.surface_2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_request = Some(id);
                        this.go(Page::Requests, cx);
                    }))
                    .child(dot(http_status_color(p, r.status, r.state)))
                    .child(
                        div()
                            .w(px(56.))
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(p.faint)
                            .child(r.time.format("%H:%M:%S").to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .child(r.model.clone().unwrap_or_else(|| r.path.clone())),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(p.muted)
                            .child(r.status.map(|s| s.to_string()).unwrap_or_else(|| "…".into())),
                    )
                    .child(
                        div()
                            .w(px(56.))
                            .text_right()
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(p.muted)
                            .child(r.duration_ms.map(fmt_ms).unwrap_or_default()),
                    ),
            );
        }

        let mut right = v_flex().gap_4().w(px(380.)).flex_shrink_0();
        for (i, g) in gpus.iter().enumerate() {
            let frac = if g.mem_total_mb > 0 { g.mem_used_mb as f32 / g.mem_total_mb as f32 } else { 0.0 };
            right = right.child(
                card(p).child(
                    v_flex()
                        .id(("gpu", i))
                        .p_4()
                        .gap_3()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(icon_sm(Lucide::Cpu, p.muted))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(12.5))
                                        .text_color(p.muted)
                                        .truncate()
                                        .child(sel("gpu-name", g.name.clone())),
                                )
                                .child(div().text_size(px(12.)).text_color(p.faint).child(sel("gpu-temp", format!("{}°C", g.temp_c)))),
                        )
                        .child(
                            h_flex()
                                .items_baseline()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(22.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(sel("gpu-mem", format!("{:.1} GB", g.mem_used_mb as f32 / 1024.0))),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(p.muted)
                                        .child(sel(
                                            "gpu-mem-sub",
                                            format!("of {:.0} GB VRAM · {}% util", g.mem_total_mb as f32 / 1024.0, g.util_pct),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .h(px(6.))
                                .w_full()
                                .rounded_full()
                                .bg(p.hover)
                                .child(div().h_full().rounded_full().bg(p.fg).w(relative(frac.clamp(0.0, 1.0)))),
                        ),
                ),
            );
        }
        right = right.child(
            card(p)
                .child(
                    card_header(p, "Recent requests").justify_between().child(
                        button("ov-all-req")
                            .ghost()
                            .xsmall()
                            .label("View all")
                            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Requests, cx))),
                    ),
                )
                .child(recent_rows),
        );

        scroll_page("overview").child(
            page_body()
                .child(super::widgets::page_header(
                    p,
                    "Overview",
                    "Every engine behind one key, one port, one log.",
                    button("ov-new")
                        .primary()
                        .small()
                        .icon(Lucide::Plus)
                        .label("New engine")
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.go(Page::Engines, cx);
                            this.open_new_form(w, cx);
                        })),
                ))
                .child(hero)
                .child(stats)
                .child(
                    h_flex()
                        .gap_4()
                        .items_start()
                        .w_full()
                        .child(
                            card(p)
                                .flex_1()
                                .min_w_0()
                                .child(
                                    card_header(p, "Engines").justify_between().child(
                                        button("ov-all-eng")
                                            .ghost()
                                            .xsmall()
                                            .label("Manage")
                                            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Engines, cx))),
                                    ),
                                )
                                .child(engine_rows),
                        )
                        .child(right),
                ),
        )
    }
}
