mod engine_form;
mod engines;
mod overview;
mod ports;
mod requests;
mod settings;
pub mod theme;
pub mod widgets;

use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, TitleBar, WindowExt as _,
    button::ButtonVariants as _,
    h_flex,
    input::InputState,
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    client::{Backend, can_update},
    config::ThemeChoice,
    ports::ListenSocket,
    state::{RequestSummary, Shared},
    version::{Build, Relation},
};
use engine_form::EngineForm;
use settings::{KeyConfirm, SettingsInputs};
use theme::{FONT_MONO, FONT_SANS, Palette, palette};
use widgets::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Overview,
    Engines,
    Requests,
    Ports,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DetailTab {
    Request,
    Response,
    Text,
    Headers,
}

pub struct AppView {
    /// Local mirror of the service's state.
    pub shared: Arc<Shared>,
    pub backend: Backend,
    pub page: Page,
    seen_version: u64,
    last_tick: Instant,

    pub selected_engine: Option<String>,
    pub form: Option<EngineForm>,
    pub confirm_delete: Option<String>,
    pub log_scroll: UniformListScrollHandle,
    pub log_follow: bool,
    pub log_len_seen: usize,
    /// Engine and absolute index of the first log line at the last render.
    pub log_first: Option<(String, u64)>,

    pub selected_request: Option<u64>,
    pub request_search: Entity<InputState>,
    pub errors_only: bool,
    pub frozen: Option<Vec<RequestSummary>>,
    pub detail_tab: DetailTab,
    pub req_scroll: UniformListScrollHandle,

    pub ports_cache: Vec<ListenSocket>,
    pub ports_scanned: Option<Instant>,
    pub ports_scanning: bool,
    pub confirm_kill: Option<u32>,

    pub settings: SettingsInputs,
    pub revealed_keys: HashSet<String>,
    pub key_revealed_overview: bool,
    /// Key being renamed / given a custom value.
    pub key_edit: Option<String>,
    pub key_confirm: Option<(String, KeyConfirm)>,

    /// Keeps keyboard focus inside the window so Ctrl+C reaches the text-selection copy.
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl AppView {
    pub fn new(shared: Arc<Shared>, backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let request_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Filter by path, model, engine or key…")
        });
        let settings = SettingsInputs::new(&shared, window, cx);
        let mut subs = vec![cx.subscribe(&request_search, |_, _, _: &component::input::InputEvent, cx| {
            cx.notify()
        })];
        subs.push(cx.observe_window_appearance(window, |this, window, cx| {
            let choice = this.shared.config.read().theme;
            if choice == ThemeChoice::System {
                theme::apply(choice, Some(window), cx);
                cx.notify();
            }
        }));

        // UI refresh: poll the shared version counter; tick once per second for uptimes.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let alive = this.update(cx, |this, cx| this.tick(cx)).is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();

        let first_engine = shared.config.read().engines.first().map(|e| e.id.clone());
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            shared,
            backend,
            page: Page::Overview,
            seen_version: 0,
            last_tick: Instant::now(),
            selected_engine: first_engine,
            form: None,
            confirm_delete: None,
            log_scroll: UniformListScrollHandle::new(),
            log_follow: true,
            log_len_seen: 0,
            log_first: None,
            selected_request: None,
            request_search,
            errors_only: false,
            frozen: None,
            detail_tab: DetailTab::Request,
            req_scroll: UniformListScrollHandle::new(),
            ports_cache: Vec::new(),
            ports_scanned: None,
            ports_scanning: false,
            confirm_kill: None,
            settings,
            revealed_keys: HashSet::new(),
            key_revealed_overview: false,
            key_edit: None,
            key_confirm: None,
            focus,
            _subs: subs,
        }
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        self.backend.select_request(self.selected_request);
        let v = self.shared.version();
        let second = self.last_tick.elapsed() >= Duration::from_secs(1);
        if self.page == Page::Ports
            && !self.ports_scanning
            && self.ports_scanned.is_none_or(|t| t.elapsed() > Duration::from_secs(3))
        {
            self.scan_ports(cx);
        }
        if v != self.seen_version || second {
            self.seen_version = v;
            if second {
                self.last_tick = Instant::now();
            }
            cx.notify();
        }
    }

    pub fn scan_ports(&mut self, cx: &mut Context<Self>) {
        self.ports_scanning = true;
        let task = cx.background_executor().spawn(async { crate::ports::listening_sockets() });
        cx.spawn(async move |this, cx| {
            let list = task.await;
            let _ = this.update(cx, |this, cx| {
                this.ports_cache = list;
                this.ports_scanned = Some(Instant::now());
                this.ports_scanning = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        if page == Page::Ports {
            self.scan_ports(cx);
        }
        cx.notify();
    }

    /// Sends the edited mirror config to the service, which applies and saves it.
    pub fn save_config(&self, window: &mut Window, cx: &mut App) {
        let svc = self.backend.state();
        if !svc.connected {
            window.push_notification("The service is not running — change not saved", cx);
        } else if !svc.config_writable() {
            window.push_notification("Not saved — the service runs a different build. Update it first.", cx);
        }
        self.backend.set_config(self.shared.config.read().clone());
        self.shared.bump();
    }

    pub fn copy(&self, text: String, what: &str, window: &mut Window, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        window.push_notification(format!("{what} copied"), cx);
    }

    pub fn gateway_url(&self) -> String {
        let cfg = self.shared.config.read();
        let host = match cfg.gateway.host.as_str() {
            "0.0.0.0" | "" => "127.0.0.1",
            "::" => "[::1]",
            h => h,
        };
        format!("http://{host}:{}/v1", cfg.gateway.port)
    }

    fn render_titlebar(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = self.shared.config.read().theme;
        let (next, ico, tip) = match choice {
            ThemeChoice::System => (ThemeChoice::Light, Lucide::Monitor, "Theme: system"),
            ThemeChoice::Light => (ThemeChoice::Dark, Lucide::Sun, "Theme: light"),
            ThemeChoice::Dark => (ThemeChoice::System, Lucide::Moon, "Theme: dark"),
        };
        TitleBar::new().child(
            h_flex()
                .w_full()
                .pr_2()
                .justify_between()
                .items_center()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .size(px(18.))
                                .rounded(px(5.))
                                .bg(p.inverse_bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon_sm(Lucide::Cat, p.inverse_fg).size(px(12.))),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.fg)
                                .child("MeowProvider"),
                        )
                        .child(div().text_size(px(12.)).text_color(p.faint).child(Build::current().label())),
                )
                .child(
                    button("theme-toggle")
                        .ghost()
                        .xsmall()
                        .icon(ico)
                        .tooltip(tip)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.shared.config.write().theme = next;
                            this.save_config(window, cx);
                            theme::apply(next, Some(window), cx);
                            cx.notify();
                        })),
                ),
        )
    }

    fn nav_item(
        &self,
        p: &Palette,
        page: Page,
        ico: Lucide,
        label: &'static str,
        badge: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.page == page;
        h_flex()
            .id(label)
            .h(px(32.))
            .px_2p5()
            .gap_2p5()
            .items_center()
            .rounded(px(7.))
            .cursor_pointer()
            .text_size(px(13.5))
            .when(active, |d| d.bg(p.selected).text_color(p.fg).font_weight(FontWeight::MEDIUM))
            .when(!active, |d| d.text_color(p.muted).hover(|s| s.bg(p.hover)))
            .child(icon(ico, if active { p.fg } else { p.muted }))
            .child(div().flex_1().child(label))
            .when_some(badge, |d, b| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .font_family(FONT_MONO)
                        .text_color(p.faint)
                        .child(b),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| this.go(page, cx)))
    }

    /// A strip above every page while the service and this window run different builds.
    fn render_update_banner(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let svc = self.backend.state();
        if svc.busy.is_some() || !svc.connected {
            return None;
        }
        let ours = Build::current().label();
        let svc_build = svc.info.as_ref().map(|i| i.build_label()).unwrap_or_default();
        let running = self.shared.engines.lock().values().filter(|e| e.status.is_active()).count();
        let (color, title, desc, action) = match svc.relation? {
            Relation::Same => {
                svc.updated_at.filter(|t| t.elapsed() < Duration::from_secs(10))?;
                (p.green, "Service updated".to_string(), format!("Now running {ours}."), false)
            }
            Relation::ServiceOlder if can_update() => (
                p.amber,
                "The service runs an older build".to_string(),
                format!(
                    "Service {svc_build} → this window {ours}. Updating restarts the gateway{}. Settings are read-only until then.",
                    match running {
                        0 => String::new(),
                        1 => "; the running engine starts again".into(),
                        n => format!("; the {n} running engines start again"),
                    }
                ),
                true,
            ),
            Relation::ServiceOlder => (
                p.amber,
                "The service runs a different build".to_string(),
                format!("Service {svc_build}, this development build {ours} does not install itself. Settings are read-only."),
                false,
            ),
            Relation::ServiceNewer => (
                p.amber,
                "This window is older than the service".to_string(),
                format!("Service {svc_build}, this window {ours}. Open the newest MeowProvider; settings are read-only here."),
                false,
            ),
        };
        Some(
            h_flex()
                .id("update-banner")
                .px_6()
                .py_2p5()
                .gap_3()
                .items_center()
                .border_b_1()
                .border_color(p.border)
                .bg(p.surface)
                .child(dot(color))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(sel("banner-title", title)))
                        .child(div().text_size(px(12.)).text_color(p.muted).child(sel("banner-desc", desc))),
                )
                .when(action, |d| {
                    d.child(
                        button("banner-update")
                            .primary()
                            .small()
                            .icon(Lucide::CircleArrowUp)
                            .label("Update service")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.backend.restart_service();
                                cx.notify();
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    fn render_sidebar(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let (running, total) = {
            let cfg = self.shared.config.read();
            let engines = self.shared.engines.lock();
            let running = cfg
                .engines
                .iter()
                .filter(|e| engines.get(&e.id).is_some_and(|r| r.status.is_active()))
                .count();
            (running, cfg.engines.len())
        };
        let total_requests = self.shared.requests.lock().total;
        let gw = self.shared.gateway.lock().clone();
        let svc = self.backend.state();
        let (gw_color, gw_label) = if let Some(busy) = svc.busy {
            (p.amber, busy.trim_end_matches('…').trim_end_matches(" service").to_string())
        } else if !svc.connected {
            (p.red, "Service offline".to_string())
        } else if gw.running {
            (p.green, "Listening".to_string())
        } else if gw.error.is_some() {
            (p.red, "Error".to_string())
        } else {
            (p.faint, "Stopped".to_string())
        };
        let gw_url = self.gateway_url();
        let note = svc.error.clone().or(gw.error.clone()).or_else(|| {
            (!svc.connected && svc.busy.is_none()).then(|| "Click to start the service".to_string())
        });
        let offline = !svc.connected && svc.busy.is_none();

        v_flex()
            .w(px(232.))
            .h_full()
            .flex_shrink_0()
            .bg(p.sidebar)
            .border_r_1()
            .border_color(p.border)
            .px_3()
            .py_4()
            .gap_1()
            .child(
                div()
                    .px_2p5()
                    .pb_2()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.faint)
                    .child("WORKSPACE"),
            )
            .child(self.nav_item(p, Page::Overview, Lucide::LayoutDashboard, "Overview", None, cx))
            .child(self.nav_item(
                p,
                Page::Engines,
                Lucide::Layers,
                "Engines",
                Some(format!("{running}/{total}")),
                cx,
            ))
            .child(self.nav_item(
                p,
                Page::Requests,
                Lucide::Activity,
                "Requests",
                (total_requests > 0).then(|| fmt_count(total_requests)),
                cx,
            ))
            .child(self.nav_item(p, Page::Ports, Lucide::Cable, "Ports", None, cx))
            .child(self.nav_item(p, Page::Settings, Lucide::Settings, "Settings", None, cx))
            .child(div().flex_1())
            .child(
                v_flex()
                    .id("gw-card")
                    .p_3()
                    .gap_2()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.surface)
                    .cursor_pointer()
                    .hover(|s| s.border_color(p.border_strong))
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.fg)
                                    .child("Gateway"),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(dot(gw_color))
                                    .child(div().text_size(px(11.5)).text_color(p.muted).child(gw_label)),
                            ),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(11.))
                            .text_color(p.muted)
                            .truncate()
                            .child(gw_url.clone()),
                    )
                    .when_some(note, |d, e| {
                        d.child(div().text_size(px(11.)).text_color(p.red).line_clamp(2).child(e))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if offline {
                            this.backend.start_service();
                            cx.notify();
                        } else {
                            this.copy(gw_url.clone(), "Endpoint", window, cx)
                        }
                    })),
            )
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let content: AnyElement = match self.page {
            Page::Overview => self.render_overview(&p, window, cx).into_any_element(),
            Page::Engines => self.render_engines(&p, window, cx).into_any_element(),
            Page::Requests => self.render_requests(&p, window, cx).into_any_element(),
            Page::Ports => self.render_ports(&p, window, cx).into_any_element(),
            Page::Settings => self.render_settings(&p, window, cx).into_any_element(),
        };
        let banner = self.render_update_banner(&p, cx);
        v_flex()
            .track_focus(&self.focus)
            .size_full()
            .bg(p.bg)
            .text_color(p.fg)
            .font_family(FONT_SANS)
            .text_size(px(13.5))
            .child(self.render_titlebar(&p, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.render_sidebar(&p, cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .bg(cx.theme().background)
                            .children(banner)
                            .child(div().flex_1().min_h_0().child(content)),
                    ),
            )
    }
}

/// Standard scrolling page body with consistent padding.
pub fn scroll_page(id: &'static str) -> Stateful<Div> {
    div().id(id).size_full().overflow_y_scroll()
}

pub fn page_body() -> Div {
    v_flex().w_full().max_w(px(1180.)).mx_auto().px_8().pt_7().pb_10().gap_5()
}
