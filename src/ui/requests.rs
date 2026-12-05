use std::ops::Range;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    Sizable as _,
    button::ButtonVariants as _,
    h_flex,
    input::Input,
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{
    AppView, DetailTab,
    theme::{FONT_MONO, Palette, palette},
    widgets::*,
};
use crate::state::{RequestRecord, RequestState, RequestSummary};

const ROW_H: f32 = 40.;
const MAX_RENDER_BYTES: usize = 96 * 1024;

impl AppView {
    fn visible_requests(&self, cx: &App) -> Vec<RequestSummary> {
        let all = match &self.frozen {
            Some(f) => f.clone(),
            None => self.shared.request_summaries(),
        };
        let q = self.request_search.read(cx).value().trim().to_lowercase();
        all.into_iter()
            .rev()
            .filter(|r| !self.errors_only || r.is_error)
            .filter(|r| {
                q.is_empty()
                    || r.path.to_lowercase().contains(&q)
                    || r.model.as_deref().is_some_and(|m| m.to_lowercase().contains(&q))
                    || r.engine_name.as_deref().is_some_and(|m| m.to_lowercase().contains(&q))
                    || r.key_name.as_deref().is_some_and(|m| m.to_lowercase().contains(&q))
                    || r.status.is_some_and(|s| s.to_string() == q)
            })
            .collect()
    }

    pub fn render_requests(&mut self, p: &Palette, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.visible_requests(cx);
        let count = rows.len();
        let paused = self.frozen.is_some();

        let toolbar = h_flex()
            .h(px(56.))
            .px_4()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(p.border)
            .child(
                div().w(px(320.)).child(
                    Input::new(&self.request_search)
                        .small()
                        .prefix(icon_sm(Lucide::Search, p.faint))
                        .cleanable(true),
                ),
            )
            .child(
                button("errors-only")
                    .small()
                    .when(self.errors_only, |b| b.primary())
                    .when(!self.errors_only, |b| b.outline())
                    .icon(Lucide::CircleAlert)
                    .label("Errors")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.errors_only = !this.errors_only;
                        cx.notify();
                    })),
            )
            .child(
                button("pause")
                    .small()
                    .outline()
                    .icon(if paused { Lucide::Play } else { Lucide::Pause })
                    .label(if paused { "Resume" } else { "Pause" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.frozen = match this.frozen {
                            Some(_) => None,
                            None => Some(this.shared.request_summaries()),
                        };
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(div().text_size(px(12.)).text_color(p.faint).child(format!("{count} shown")))
            .child(
                button("clear-req")
                    .small()
                    .ghost()
                    .icon(Lucide::Eraser)
                    .label("Clear")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.backend.clear_requests();
                        this.frozen = None;
                        this.selected_request = None;
                        cx.notify();
                    })),
            );

        let narrow = self.selected_request.is_some();
        let header = h_flex()
            .h(px(32.))
            .px_4()
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(p.border)
            .bg(p.surface_2)
            .text_size(px(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.faint)
            .child(div().w(px(10.)))
            .child(div().w(px(62.)).child("TIME"))
            .child(div().flex_1().child("REQUEST"))
            .when(!narrow, |d| d.child(div().w(px(120.)).child("ENGINE")))
            .child(div().w(px(44.)).child("CODE"))
            .child(div().w(px(64.)).text_right().child("LATENCY"))
            .child(div().w(px(56.)).text_right().child("TOKENS"));

        let list: AnyElement = if rows.is_empty() {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(empty_state(
                    p,
                    Lucide::Inbox,
                    if self.shared.requests.lock().records.is_empty() { "Waiting for traffic" } else { "Nothing matches" },
                    "Every request through the gateway is captured here with its body, response and timing.",
                ))
                .into_any_element()
        } else {
            let rows = std::rc::Rc::new(rows);
            uniform_list(
                "request-list",
                count,
                cx.processor(move |this, range: Range<usize>, _w, cx| this.render_request_rows(&rows, range, narrow, cx)),
            )
            .track_scroll(&self.req_scroll)
            .flex_1()
            .into_any_element()
        };

        let detail = self
            .selected_request
            .and_then(|id| self.shared.request(id))
            .map(|r| self.render_request_detail(p, r, cx).into_any_element());

        v_flex()
            .size_full()
            .child(toolbar)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(v_flex().flex_1().min_w_0().h_full().child(header).child(list))
                    .when_some(detail, |d, detail| {
                        d.child(
                            div()
                                .w(relative(0.46))
                                .max_w(px(720.))
                                .h_full()
                                .flex_shrink_0()
                                .border_l_1()
                                .border_color(p.border)
                                .child(detail),
                        )
                    }),
            )
    }

    fn render_request_rows(
        &mut self,
        rows: &[RequestSummary],
        range: Range<usize>,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = palette(cx);
        range
            .filter_map(|i| rows.get(i).map(|r| (i, r)))
            .map(|(i, r)| {
                let id = r.id;
                let selected = self.selected_request == Some(id);
                let stream_tag = r.stream;
                h_flex()
                    .id(("req-row", i))
                    .w_full()
                    .h(px(ROW_H))
                    .px_4()
                    .gap_3()
                    .items_center()
                    .border_b_1()
                    .border_color(p.border)
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.selected))
                    .when(!selected, |d| d.hover(|s| s.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_request = if this.selected_request == Some(id) { None } else { Some(id) };
                        cx.notify();
                    }))
                    .child(div().w(px(10.)).child(dot(http_status_color(&p, r.status, r.state))))
                    .child(
                        div()
                            .w(px(62.))
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(p.faint)
                            .child(r.time.format("%H:%M:%S").to_string()),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.muted)
                                    .child(r.method.clone()),
                            )
                            .child(
                                div()
                                    .min_w(px(96.))
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(12.))
                                    .text_color(p.fg_2)
                                    .child(r.path.clone()),
                            )
                            .when_some(r.model.clone(), |d, m| d.child(tag(&p, m)))
                            .when(stream_tag, |d| d.child(tag(&p, "stream"))),
                    )
                    .when(!narrow, |d| {
                        d.child(
                            div()
                                .w(px(120.))
                                .flex_shrink_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(p.muted)
                                .child(r.engine_name.clone().unwrap_or_else(|| "—".into())),
                        )
                    })
                    .child(
                        div()
                            .w(px(44.))
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .text_size(px(12.))
                            .text_color(if r.is_error { p.red } else { p.fg_2 })
                            .child(match (r.status, r.state) {
                                (_, RequestState::Pending) => "…".to_string(),
                                (Some(s), _) => s.to_string(),
                                (None, _) => "ERR".into(),
                            }),
                    )
                    .child(
                        div()
                            .w(px(64.))
                            .flex_shrink_0()
                            .text_right()
                            .font_family(FONT_MONO)
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child(match (r.duration_ms, r.state) {
                                (_, RequestState::Streaming) => "live".to_string(),
                                (Some(ms), _) => fmt_ms(ms),
                                _ => String::new(),
                            }),
                    )
                    .child(
                        div()
                            .w(px(56.))
                            .flex_shrink_0()
                            .text_right()
                            .font_family(FONT_MONO)
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child(r.completion_tokens.map(fmt_count).unwrap_or_default()),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn render_request_detail(&mut self, p: &Palette, r: RequestRecord, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.detail_tab;
        let tps = match (r.completion_tokens, r.duration_ms, r.ttfb_ms) {
            // Below ~100ms of generation the rate is noise (cached or mocked responses).
            (Some(t), Some(d), Some(f)) if d >= f + 100 && t > 0 => Some(t as f64 / ((d - f) as f64 / 1000.0)),
            _ => None,
        };
        let tabs = [
            (DetailTab::Request, "Request"),
            (DetailTab::Response, "Response"),
            (DetailTab::Text, "Output text"),
            (DetailTab::Headers, "Headers"),
        ];
        let mut tab_row = h_flex().gap_1();
        for (i, (t, label)) in tabs.into_iter().enumerate() {
            let active = t == tab;
            tab_row = tab_row.child(
                div()
                    .id(("dtab", i))
                    .h(px(28.))
                    .px_2p5()
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .when(active, |d| d.bg(p.selected).text_color(p.fg).font_weight(FontWeight::MEDIUM))
                    .when(!active, |d| d.text_color(p.muted).hover(|s| s.bg(p.hover)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.detail_tab = t;
                        cx.notify();
                    })),
            );
        }

        let body_text = match tab {
            DetailTab::Request => {
                if r.req_body.is_empty() {
                    if r.req_bytes == 0 { "(empty body)".to_string() } else { format!("({} bytes, capture disabled)", r.req_bytes) }
                } else {
                    r.req_body.clone()
                }
            }
            DetailTab::Response => {
                if r.resp_body.is_empty() {
                    match r.state {
                        RequestState::Pending | RequestState::Streaming => "(waiting for the response to finish…)".into(),
                        _ => r.error.clone().unwrap_or_else(|| "(empty)".into()),
                    }
                } else {
                    r.resp_body.clone()
                }
            }
            DetailTab::Text => r.resp_text.clone().unwrap_or_else(|| "(no assistant text found in the response)".into()),
            DetailTab::Headers => {
                let mut s = String::from("# request\n");
                for (k, v) in &r.req_headers {
                    s.push_str(&format!("{k}: {v}\n"));
                }
                if let Some(u) = &r.upstream {
                    s.push_str(&format!("\n# forwarded to\n{u}\n"));
                }
                s.push_str("\n# response\n");
                for (k, v) in &r.resp_headers {
                    s.push_str(&format!("{k}: {v}\n"));
                }
                s
            }
        };
        let copy_text = body_text.clone();
        let shown = if body_text.len() > MAX_RENDER_BYTES {
            crate::gateway::truncate(&body_text, MAX_RENDER_BYTES)
        } else {
            body_text
        };

        let status_label = match (r.status, r.state) {
            (_, RequestState::Pending) => "pending".to_string(),
            (_, RequestState::Streaming) => format!("{} streaming", r.status.unwrap_or(0)),
            (Some(s), _) => s.to_string(),
            (None, _) => "failed".into(),
        };

        let metric = |label: &str, value: String| {
            let id = |part: &str| SharedString::from(format!("metric-{label}-{part}"));
            v_flex()
                .gap_0p5()
                .min_w(px(80.))
                .child(div().text_size(px(11.)).text_color(p.faint).child(sel(id("label"), label.to_uppercase())))
                .child(div().font_family(FONT_MONO).text_size(px(12.5)).text_color(p.fg).child(sel(id("value"), value)))
        };

        // Scopes the selectable texts' ids to this request, so a selection never carries over.
        v_flex()
            .id(("request-detail", r.id))
            .size_full()
            .child(
                v_flex()
                    .p_5()
                    .gap_4()
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_3()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .min_w_0()
                                    .child(pill(p, status_label, http_status_color(p, r.status, r.state)))
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .truncate()
                                            .child(sel("title", format!("{} {}", r.method, r.path))),
                                    ),
                            )
                            .child(
                                button("close-detail")
                                    .ghost()
                                    .xsmall()
                                    .icon(Lucide::X)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.selected_request = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_5()
                            .flex_wrap()
                            .child(metric("Model", r.model.clone().unwrap_or_else(|| "—".into())))
                            .child(metric("Engine", r.engine_name.clone().unwrap_or_else(|| "—".into())))
                            .child(metric("Key", r.key_name.clone().unwrap_or_else(|| "none".into())))
                            .child(metric("Client", r.client.clone()))
                            .child(metric("TTFB", r.ttfb_ms.map(fmt_ms).unwrap_or_else(|| "—".into())))
                            .child(metric("Total", r.duration_ms.map(fmt_ms).unwrap_or_else(|| "—".into())))
                            .child(metric(
                                "Tokens",
                                match (r.prompt_tokens, r.completion_tokens) {
                                    (None, None) => "—".into(),
                                    (a, b) => format!("{} → {}", a.map(|v| v.to_string()).unwrap_or("?".into()), b.map(|v| v.to_string()).unwrap_or("?".into())),
                                },
                            ))
                            .child(metric("Speed", tps.map(|t| format!("{t:.1} tok/s")).unwrap_or_else(|| "—".into())))
                            .child(metric("Size", format!("{} ↑ {} ↓", fmt_bytes(r.req_bytes), fmt_bytes(r.resp_bytes)))),
                    )
                    .when_some(r.error.clone(), |d, e| {
                        d.child(
                            h_flex()
                                .gap_2()
                                .child(icon_sm(Lucide::CircleAlert, p.red))
                                .child(div().text_size(px(12.5)).text_color(p.red).child(sel("error", e))),
                        )
                    }),
            )
            .child(
                h_flex()
                    .px_4()
                    .h(px(44.))
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(p.border)
                    .child(tab_row)
                    .child(
                        button("copy-body")
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Copy)
                            .label("Copy")
                            .on_click(cx.listener(move |this, _, w, cx| this.copy(copy_text.clone(), "Content", w, cx))),
                    ),
            )
            .child(
                div()
                    .id("detail-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .p_4()
                            .font_family(FONT_MONO)
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(p.fg_2)
                            .child(sel(SharedString::from(format!("body-{tab:?}")), shown)),
                    ),
            )
    }
}

fn fmt_bytes(n: usize) -> String {
    if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / 1048576.0)
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}
