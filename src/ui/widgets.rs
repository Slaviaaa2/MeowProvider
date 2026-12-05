//! Small presentational building blocks shared by every page.

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{Icon, button::Button, h_flex, switch::Switch, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::base::SelectableText;

use super::theme::{FONT_MONO, Palette};
use crate::state::{EngineStatus, RequestState};

gpui_kit::assets::icon_assets!(
    pub ExtraIcons,
    [
        Key, Server, Activity, Pencil, Trash, Plug, Gauge, Zap, Cat, Terminal, List, ScrollText,
        ArrowRightLeft, Cable, ShieldCheck, Power, Monitor, Eraser, CircleStop, Copy, Eye, EyeOff,
        RotateCw, Play, Plus, Search, Sun, Moon, Square, Pause, LayoutDashboard, Network,
        Settings, Cpu, MemoryStick, Check, X, ChevronRight, CircleAlert, Inbox, FileText,
        ExternalLink, Layers, Sparkles, Route, Hash, Clock, CopyPlus
    ]
);

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// A button with the pointing-hand cursor (gpui-component buttons keep the arrow). Disabled
/// ones should add `.cursor_not_allowed()`.
pub fn button(id: impl Into<ElementId>) -> Button {
    Button::new(id).cursor_pointer()
}

/// A switch with the pointing-hand cursor; disabled switches already show "not allowed".
pub fn switch(id: impl Into<ElementId>) -> Switch {
    Switch::new(id).cursor_pointer()
}

/// Text that can be drag-selected and copied with Ctrl+C; it takes its look from the parent.
pub fn sel(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Sel {
    let (id, content) = (id.into(), text.into());
    Sel { text: Some(SelectableText::new(id.clone(), content.clone())), id, content }
}

/// [`SelectableText`] ordered by its place on screen: a drag across several texts selects and
/// copies them top to bottom, left to right. (Their default order is all 0, which makes a
/// multi-text selection pull in every text on the page.)
pub struct Sel {
    text: Option<SelectableText>,
    id: ElementId,
    content: SharedString,
}

impl Sel {
    pub fn highlights(mut self, highlights: impl IntoIterator<Item = (std::ops::Range<usize>, HighlightStyle)>) -> Self {
        self.text = self.text.map(|t| t.highlights(highlights));
        self
    }

    fn inner(&mut self) -> &mut SelectableText {
        self.text.as_mut().expect("present outside prepaint")
    }

    /// Where the glyphs are, for the I-beam: the element stretches to its parent, so a short
    /// line is narrower than its bounds. Multi-line, wrapped or truncated text keeps the bounds.
    fn glyph_bounds(&self, bounds: Bounds<Pixels>, window: &mut Window) -> Bounds<Pixels> {
        if self.content.contains('\n') || self.content.len() > 1024 {
            return bounds;
        }
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let run = style.to_run(self.content.len());
        let width = window.text_system().shape_line(self.content.clone(), font_size, &[run], None).width;
        if width >= bounds.size.width {
            return bounds;
        }
        let left = match style.text_align {
            TextAlign::Left => bounds.left(),
            TextAlign::Center => bounds.center().x - width / 2.,
            TextAlign::Right => bounds.right() - width,
        };
        Bounds::new(point(left, bounds.top()), size(width, bounds.size.height))
    }
}

impl Element for Sel {
    type RequestLayoutState = <SelectableText as Element>::RequestLayoutState;
    /// The text's own hitbox, and the one showing the I-beam.
    type PrepaintState = (<SelectableText as Element>::PrepaintState, Hitbox);

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.inner().request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // Rows (offset so text scrolled above the window stays ordered), then columns.
        let row = (bounds.top().as_f32().round() as i64 + (1 << 31)).max(0) as u64;
        let col = bounds.left().as_f32().round().max(0.) as u64;
        let order = (row << 24) | col.min((1 << 24) - 1);
        let text = self.text.take().expect("prepaint runs once").document_order(order);
        let hitbox = self.text.insert(text).prepaint(id, inspector_id, bounds, state, window, cx);
        let glyphs = self.glyph_bounds(bounds, window);
        let ibeam = window.insert_hitbox(glyphs, HitboxBehavior::Normal);
        (hitbox, ibeam)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        (hitbox, ibeam): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner().paint(id, inspector_id, bounds, layout, hitbox, window, cx);
        window.set_cursor_style(CursorStyle::IBeam, ibeam);
    }
}

pub fn icon(name: Lucide, color: Hsla) -> Icon {
    Icon::new(name).size_4().text_color(color)
}

pub fn icon_sm(name: Lucide, color: Hsla) -> Icon {
    Icon::new(name).size_3p5().text_color(color)
}

pub fn card(p: &Palette) -> Div {
    v_flex()
        .bg(p.surface)
        .border_1()
        .border_color(p.border)
        .rounded(px(12.))
        .overflow_hidden()
}

pub fn card_header(p: &Palette, title: impl Into<SharedString>) -> Div {
    let title = title.into();
    h_flex()
        .h(px(44.))
        .px_4()
        .gap_2()
        .items_center()
        .border_b_1()
        .border_color(p.border)
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.fg)
                .child(sel(SharedString::from(format!("card-{title}")), title)),
        )
}

pub fn page_header(
    p: &Palette,
    title: impl Into<SharedString>,
    desc: impl Into<SharedString>,
    actions: impl IntoElement,
) -> Div {
    h_flex()
        .w_full()
        .items_end()
        .justify_between()
        .gap_4()
        .pb_5()
        .child(
            v_flex()
                .gap_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(24.))
                        .line_height(px(30.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.fg)
                        .child(sel("page-title", title.into())),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(p.muted)
                        .child(sel("page-desc", desc.into())),
                ),
        )
        .child(h_flex().gap_2().flex_shrink_0().child(actions))
}

pub fn dot(color: Hsla) -> Div {
    div().size(px(7.)).rounded_full().bg(color).flex_shrink_0()
}

pub fn status_color(p: &Palette, status: &EngineStatus) -> Hsla {
    match status {
        EngineStatus::Ready => p.green,
        EngineStatus::Starting | EngineStatus::Stopping => p.amber,
        EngineStatus::Unhealthy | EngineStatus::Failed(_) => p.red,
        EngineStatus::Exited(Some(0)) | EngineStatus::Stopped => p.faint,
        EngineStatus::Exited(_) => p.red,
    }
}

pub fn status_pill(p: &Palette, status: &EngineStatus) -> Div {
    pill(p, status.label(), status_color(p, status))
}

pub fn pill(p: &Palette, text: impl Into<SharedString>, color: Hsla) -> Div {
    h_flex()
        .h(px(22.))
        .px_2()
        .gap_1p5()
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(p.border)
        .bg(p.surface_2)
        .child(dot(color))
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.fg_2)
                .whitespace_nowrap()
                .child(text.into()),
        )
}

pub fn tag(p: &Palette, text: impl Into<SharedString>) -> Div {
    div()
        .h(px(20.))
        .px_1p5()
        .flex()
        .items_center()
        .rounded(px(5.))
        .border_1()
        .border_color(p.border)
        .bg(p.surface_2)
        .text_size(px(11.))
        .font_family(FONT_MONO)
        .text_color(p.muted)
        .whitespace_nowrap()
        .child(text.into())
}

pub fn http_status_color(p: &Palette, status: Option<u16>, state: RequestState) -> Hsla {
    match (status, state) {
        (_, RequestState::Pending) | (_, RequestState::Streaming) => p.amber,
        (Some(s), _) if s < 300 => p.green,
        (Some(s), _) if s < 400 => p.blue,
        _ => p.red,
    }
}

pub fn stat_tile(p: &Palette, ico: Lucide, label: &str, value: String, sub: String) -> Div {
    let id = |part: &str| SharedString::from(format!("stat-{label}-{part}"));
    v_flex()
        .flex_1()
        .min_w_0()
        .p_4()
        .gap_3()
        .bg(p.surface)
        .border_1()
        .border_color(p.border)
        .rounded(px(12.))
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(icon_sm(ico, p.muted))
                .child(div().text_size(px(12.5)).text_color(p.muted).child(sel(id("label"), label.to_string()))),
        )
        .child(
            div()
                .text_size(px(26.))
                .line_height(px(30.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg)
                .child(sel(id("value"), value)),
        )
        .child(div().text_size(px(12.)).text_color(p.faint).truncate().child(sel(id("sub"), sub)))
}

pub fn kv(p: &Palette, key: &str, value: impl IntoElement) -> Div {
    v_flex()
        .gap_1()
        .min_w_0()
        .child(
            div()
                .text_size(px(11.5))
                .text_color(p.faint)
                .font_weight(FontWeight::MEDIUM)
                .child(sel(SharedString::from(format!("kv-{key}")), key.to_uppercase())),
        )
        .child(div().text_size(px(13.)).text_color(p.fg).min_w_0().child(value))
}

pub fn empty_state(p: &Palette, ico: Lucide, title: &str, desc: &str) -> Div {
    v_flex()
        .w_full()
        .py_10()
        .px_6()
        .gap_2()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(40.))
                .rounded(px(10.))
                .border_1()
                .border_color(p.border)
                .bg(p.surface_2)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(ico, p.muted)),
        )
        .child(
            div()
                .pt_1()
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.fg)
                .child(sel(SharedString::from(format!("empty-{title}")), title.to_string())),
        )
        .child(
            div()
                .max_w(px(360.))
                .text_size(px(12.5))
                .text_color(p.muted)
                .text_center()
                .child(sel(SharedString::from(format!("empty-{title}-desc")), desc.to_string())),
        )
}

pub fn field_label(p: &Palette, label: &str, hint: Option<&str>) -> Div {
    h_flex()
        .gap_2()
        .items_baseline()
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.fg_2)
                .child(label.to_string()),
        )
        .when_some(hint, |d, h| {
            d.child(div().text_size(px(11.5)).text_color(p.faint).child(h.to_string()))
        })
}

pub fn fmt_count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.2}M", n as f64 / 1e6),
    }
}

pub fn fmt_kb(kb: u64) -> String {
    if kb >= 1024 * 1024 {
        format!("{:.2} GB", kb as f64 / 1024.0 / 1024.0)
    } else if kb >= 1024 {
        format!("{:.0} MB", kb as f64 / 1024.0)
    } else {
        format!("{kb} KB")
    }
}

pub fn fmt_uptime(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

pub fn fmt_ms(ms: u64) -> String {
    if ms >= 10_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else if ms >= 1000 {
        format!("{:.2}s", ms as f64 / 1000.0)
    } else {
        format!("{ms}ms")
    }
}

pub fn mask_key(key: &str) -> String {
    let n = key.chars().count();
    if n <= 12 {
        return "•".repeat(n);
    }
    let head: String = key.chars().take(5).collect();
    let tail: String = key.chars().skip(n - 4).collect();
    format!("{head}{}{tail}", "•".repeat(12))
}
