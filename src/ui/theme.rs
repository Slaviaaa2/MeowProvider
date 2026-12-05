//! Monochrome design tokens layered on the GPUI Kit theme.

use std::borrow::Cow;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

use crate::config::ThemeChoice;

pub const FONT_SANS: &str = "Geist";
pub const FONT_MONO: &str = "Geist Mono";

pub fn load_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../../assets/fonts/Geist-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../../assets/fonts/Geist-Medium.ttf")),
        Cow::Borrowed(include_bytes!("../../assets/fonts/Geist-SemiBold.ttf")),
        Cow::Borrowed(include_bytes!("../../assets/fonts/Geist-Bold.ttf")),
        Cow::Borrowed(include_bytes!("../../assets/fonts/GeistMono-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../../assets/fonts/GeistMono-Medium.ttf")),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("meow-provider: font load failed: {err}");
    }
}

fn hex(v: u32) -> Hsla {
    rgb(v).into()
}

/// Colors for custom surfaces; component colors are synced from these in [`apply`].
#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Hsla,
    pub surface: Hsla,
    pub surface_2: Hsla,
    pub sidebar: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub fg: Hsla,
    pub fg_2: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub inverse_bg: Hsla,
    pub inverse_fg: Hsla,
    pub green: Hsla,
    pub amber: Hsla,
    pub red: Hsla,
    pub blue: Hsla,
}

impl Palette {
    pub fn light() -> Self {
        Self {
            bg: hex(0xffffff),
            surface: hex(0xffffff),
            surface_2: hex(0xfafafa),
            sidebar: hex(0xfafafa),
            border: hex(0xebebeb),
            border_strong: hex(0xd4d4d4),
            fg: hex(0x0a0a0a),
            fg_2: hex(0x262626),
            muted: hex(0x737373),
            faint: hex(0xa3a3a3),
            hover: hex(0xf4f4f4),
            selected: hex(0xefefef),
            inverse_bg: hex(0x0a0a0a),
            inverse_fg: hex(0xffffff),
            green: hex(0x16a34a),
            amber: hex(0xd97706),
            red: hex(0xdc2626),
            blue: hex(0x2563eb),
        }
    }

    pub fn dark() -> Self {
        Self {
            bg: hex(0x000000),
            surface: hex(0x0a0a0a),
            surface_2: hex(0x111111),
            sidebar: hex(0x050505),
            border: hex(0x1f1f1f),
            border_strong: hex(0x2e2e2e),
            fg: hex(0xededed),
            fg_2: hex(0xd4d4d4),
            muted: hex(0x8f8f8f),
            faint: hex(0x5c5c5c),
            hover: hex(0x161616),
            selected: hex(0x1c1c1c),
            inverse_bg: hex(0xededed),
            inverse_fg: hex(0x0a0a0a),
            green: hex(0x22c55e),
            amber: hex(0xf59e0b),
            red: hex(0xef4444),
            blue: hex(0x60a5fa),
        }
    }
}

impl Global for Palette {}

pub fn palette(cx: &App) -> Palette {
    *cx.global::<Palette>()
}

pub fn apply(choice: ThemeChoice, window: Option<&mut Window>, cx: &mut App) {
    let dark = match choice {
        ThemeChoice::Light => false,
        ThemeChoice::Dark => true,
        ThemeChoice::System => {
            let appearance = window
                .as_ref()
                .map(|w| w.appearance())
                .unwrap_or_else(|| cx.window_appearance());
            matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark)
        }
    };
    let p = if dark { Palette::dark() } else { Palette::light() };
    cx.set_global(p);
    Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
    Theme::update(cx, |t| {
        t.font_family = FONT_SANS.into();
        t.mono_font_family = FONT_MONO.into();
        t.font_size = px(14.);
        t.mono_font_size = px(12.5);
        t.radius = px(8.);
        t.radius_lg = px(12.);
        t.shadow = false;
        t.notification.placement = Anchor::BottomRight;
        t.notification.width = px(340.);
        t.colors.background = p.bg;
        t.colors.foreground = p.fg;
        t.colors.border = p.border;
        t.colors.input = p.border_strong;
        t.colors.muted = p.hover;
        t.colors.muted_foreground = p.muted;
        t.colors.accent = p.hover;
        t.colors.accent_foreground = p.fg;
        t.colors.popover = p.surface;
        t.colors.popover_foreground = p.fg;
        t.colors.primary = p.inverse_bg;
        t.colors.primary_foreground = p.inverse_fg;
        t.colors.primary_hover = p.inverse_bg.opacity(0.88);
        t.colors.primary_active = p.inverse_bg.opacity(0.8);
        t.colors.title_bar = p.sidebar;
        t.colors.title_bar_border = p.border;
        t.colors.sidebar = p.sidebar;
        t.colors.sidebar_border = p.border;
        t.colors.ring = p.faint;
        t.colors.switch = p.border_strong;
        t.colors.selection = p.blue.opacity(0.28);
        t.colors.scrollbar = gpui_kit::transparent_black();
        t.colors.scrollbar_thumb = p.faint.opacity(0.5);
        t.colors.scrollbar_thumb_hover = p.faint;
    });
}
