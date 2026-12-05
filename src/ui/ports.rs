use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    Sizable as _, WindowExt as _,
    button::ButtonVariants as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{AppView, page_body, scroll_page, theme::FONT_MONO, theme::Palette, widgets::*};

impl AppView {
    pub fn render_ports(&mut self, p: &Palette, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (gw_host, gw_port, engines, range) = {
            let cfg = self.shared.config.read();
            (
                cfg.gateway.host.clone(),
                cfg.gateway.port,
                cfg.engines.clone(),
                (cfg.port_range_start, cfg.port_range_end),
            )
        };
        let gw_running = self.shared.gateway.lock().running;
        // The gateway lives in the background service, not in this window's process.
        let service_pid = self.backend.state().info.map(|i| i.pid);
        let ours = |pid: u32| Some(pid) == service_pid || pid == std::process::id();
        let runtime: Vec<(Option<u32>, bool, u16)> = {
            let rt = self.shared.engines.lock();
            engines
                .iter()
                .map(|e| {
                    rt.get(&e.id)
                        .map(|r| (r.pid, r.status.is_active(), r.port))
                        .unwrap_or((None, false, 0))
                })
                .collect()
        };

        // Who (by our bookkeeping) owns a port.
        let owner_of = |port: u16, pid: Option<u32>| -> Option<String> {
            if port == gw_port && pid.is_some_and(ours) {
                return Some("Gateway".into());
            }
            engines.iter().zip(runtime.iter()).find_map(|(e, (_, active, rport))| {
                let eport = if *rport != 0 { *rport } else { e.port };
                (*active && eport == port).then(|| e.name.clone())
            })
        };

        // Managed assignments with conflict detection.
        let mut managed = v_flex();
        let mut rows: Vec<(String, String, u16, bool, &'static str)> =
            vec![("Gateway".into(), gw_host.clone(), gw_port, gw_running, "gateway")];
        for (e, (_, active, rport)) in engines.iter().zip(runtime.iter()) {
            if e.kind.is_process() {
                let port = if *rport != 0 { *rport } else { e.port };
                rows.push((e.name.clone(), e.host.clone(), port, *active, "engine"));
            }
        }
        for (i, (name, host, port, active, kind)) in rows.iter().enumerate() {
            let dupes = rows.iter().filter(|r| r.2 == *port && *port != 0).count() > 1;
            let listener = self.ports_cache.iter().find(|s| s.port == *port);
            let (color, state): (Hsla, String) = if *port == 0 {
                (p.faint, "auto-assign on start".into())
            } else if dupes {
                (p.red, "conflict: assigned twice".into())
            } else if *active {
                (p.green, "listening".into())
            } else if let Some(l) = listener {
                (
                    p.red,
                    format!(
                        "busy: {} {}",
                        l.process.clone().unwrap_or_else(|| "unknown".into()),
                        l.pid.map(|p| format!("(pid {p})")).unwrap_or_default()
                    ),
                )
            } else {
                (p.faint, "free".into())
            };
            managed = managed.child(
                h_flex()
                    .px_4()
                    .h(px(44.))
                    .gap_3()
                    .items_center()
                    .when(i > 0, |d| d.border_t_1().border_color(p.border))
                    .child(dot(color))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).child(sel(("port-name", i), name.clone())))
                    .child(tag(p, *kind))
                    .child(
                        div()
                            .w(px(150.))
                            .font_family(FONT_MONO)
                            .text_size(px(12.5))
                            .text_color(p.fg_2)
                            .child(sel(
                                ("port-addr", i),
                                if *port == 0 { format!("{host}:auto") } else { format!("{host}:{port}") },
                            )),
                    )
                    .child(
                        div()
                            .w(px(240.))
                            .truncate()
                            .text_size(px(12.))
                            .text_color(if color == p.red { p.red } else { p.muted })
                            .child(sel(("port-state", i), state)),
                    ),
            );
        }

        let mut system = v_flex();
        for (i, s) in self.ports_cache.iter().enumerate() {
            let owner = owner_of(s.port, s.pid);
            let pid = s.pid;
            let killable = owner.is_none() && pid.is_some_and(|p| !ours(p));
            let confirming = self.confirm_kill.is_some() && self.confirm_kill == pid;
            system = system.child(
                h_flex()
                    .px_4()
                    .h(px(38.))
                    .gap_3()
                    .items_center()
                    .when(i > 0, |d| d.border_t_1().border_color(p.border))
                    .child(
                        div()
                            .w(px(64.))
                            .font_family(FONT_MONO)
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(sel(("socket-port", i), s.port.to_string())),
                    )
                    .child(
                        div()
                            .w(px(150.))
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child(sel(("socket-addr", i), s.addr.clone())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .child(sel(("socket-process", i), s.process.clone().unwrap_or_else(|| "—".into()))),
                    )
                    .child(
                        div()
                            .w(px(70.))
                            .font_family(FONT_MONO)
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child(sel(("socket-pid", i), pid.map(|p| p.to_string()).unwrap_or_else(|| "—".into()))),
                    )
                    .child(
                        div()
                            .w(px(140.))
                            .flex()
                            .justify_end()
                            .child(match owner {
                                Some(o) => tag(p, format!("meow · {o}")).into_any_element(),
                                None if killable => {
                                    let pid = pid.unwrap_or(0);
                                    if confirming {
                                        button(("kill-confirm", i))
                                            .danger()
                                            .xsmall()
                                            .label("Send SIGTERM")
                                            .on_click(cx.listener(move |this, _, w, cx| {
                                                // SAFETY: plain kill(2) on a user-chosen pid.
                                                let ok = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) } == 0;
                                                w.push_notification(
                                                    if ok { format!("Sent SIGTERM to {pid}") } else { format!("Could not signal {pid}") },
                                                    cx,
                                                );
                                                this.confirm_kill = None;
                                                this.scan_ports(cx);
                                            }))
                                            .into_any_element()
                                    } else {
                                        button(("kill", i))
                                            .ghost()
                                            .xsmall()
                                            .icon(Lucide::CircleStop)
                                            .label("Stop")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.confirm_kill = Some(pid);
                                                cx.notify();
                                            }))
                                            .into_any_element()
                                    }
                                }
                                None => div().into_any_element(),
                            }),
                    ),
            );
        }
        if self.ports_cache.is_empty() {
            system = system.child(empty_state(p, Lucide::Cable, "Scanning…", "Reading /proc/net for listening sockets."));
        }

        scroll_page("ports").child(
            page_body()
                .child(page_header(
                    p,
                    "Ports",
                    format!("Engines get ports from {}–{} automatically. Conflicts are flagged before launch.", range.0, range.1),
                    button("rescan")
                        .outline()
                        .small()
                        .icon(Lucide::RotateCw)
                        .label(if self.ports_scanning { "Scanning…" } else { "Rescan" })
                        .on_click(cx.listener(|this, _, _, cx| this.scan_ports(cx))),
                ))
                .child(card(p).child(card_header(p, "Assignments")).child(managed))
                .child(
                    card(p)
                        .child(
                            card_header(p, "Listening on this machine")
                                .justify_between()
                                .child(div().text_size(px(12.)).text_color(p.faint).child(format!("{} sockets", self.ports_cache.len()))),
                        )
                        .child(
                            h_flex()
                                .px_4()
                                .h(px(30.))
                                .gap_3()
                                .items_center()
                                .bg(p.surface_2)
                                .border_b_1()
                                .border_color(p.border)
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.faint)
                                .child(div().w(px(64.)).child("PORT"))
                                .child(div().w(px(150.)).child("ADDRESS"))
                                .child(div().flex_1().child("PROCESS"))
                                .child(div().w(px(70.)).child("PID"))
                                .child(div().w(px(140.))),
                        )
                        .child(system),
                ),
        )
    }
}
