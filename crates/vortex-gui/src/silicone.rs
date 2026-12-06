use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Margin, Painter, Pos2, Rect, Response,
    ScrollArea, Sense, Shadow, Stroke, StrokeKind, Ui, Vec2,
};
use vortex_core::manager::SpeedSample;
use vortex_core::model::ThemeConfig;

use crate::format::format_speed;
use crate::glass::WindowControlKind;
use crate::theme::to_c32;

/// Dynamic matte-elastomer color tokens derived from the active `ThemeConfig`.
/// When `mint_clay` is active, preserves the exact reference styleguide palette;
/// for all other themes, softens colors into comfortable creamy matte tones.
#[derive(Debug, Clone, Copy)]
pub struct SiliconePalette {
    pub dark_mode: bool,
    pub bg: Color32,
    pub bg_sidebar: Color32,
    pub surface: Color32,
    pub surface_elevated: Color32,
    pub recessed: Color32,
    pub accent: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub outer_shadow: Color32,
    pub outer_shadow_mid: Color32,
    pub outer_shadow_near: Color32,
    pub focus_ring: Color32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiliconeIcon {
    All,
    Active,
    Completed,
    MultiPart,
    Media,
    Torrent,
    Grabber,
    Plugins,
    Browser,
    Theme,
    Settings,
    Link,
    Compress,
    Pause,
    Play,
    Folder,
    Open,
    Remove,
    Trash,
    Search,
    DownloadArrow,
    UploadArrow,
    CollapseLeft,
    ExpandRight,
    FileGeneric,
    FileVideo,
    FileAudio,
    FileArchive,
    FileApp,
    FileDoc,
    Update,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiliconeAlertKind {
    Success,
    Warning,
    Error,
}

impl SiliconePalette {
    pub fn from_theme(theme: &ThemeConfig) -> Self {
        let dark = theme.dark_mode;
        let is_mint_clay = theme.preset_id == "mint_clay";

        let (
            bg,
            bg_sidebar,
            surface,
            surface_elevated,
            recessed,
            accent,
            success,
            warning,
            danger,
            text_primary,
            text_secondary,
            text_muted,
        ) = if is_mint_clay {
            (
                Color32::from_rgb(238, 234, 226), // #EEEAE2 warm oat canvas
                Color32::from_rgb(225, 220, 211), // #E1DCD3 warm latte sidebar
                Color32::from_rgb(249, 246, 240), // #F9F6F0 subtle coffee-cream surface
                Color32::from_rgb(252, 249, 244), // #FCF9F4
                Color32::from_rgb(217, 212, 203), // #D9D4CB warm debossed stone
                Color32::from_rgb(158, 228, 200), // #9EE4C8
                Color32::from_rgb(158, 228, 200), // #9EE4C8
                Color32::from_rgb(246, 226, 153), // #F6E299
                Color32::from_rgb(243, 166, 166), // #F3A6A6
                Color32::from_rgb(38, 35, 32),    // #262320 warm espresso charcoal
                Color32::from_rgb(99, 94, 88),    // #635E58
                Color32::from_rgb(114, 108, 101), // #726C65
            )
        } else {
            let raw_bg = to_c32(theme.bg_primary);
            let raw_sidebar = to_c32(theme.bg_secondary);
            let raw_surface = to_c32(theme.bg_card);
            let raw_accent = to_c32(theme.accent);
            let raw_success = to_c32(theme.success);
            let raw_warning = to_c32(theme.warning);
            let raw_danger = to_c32(theme.error);
            let raw_text_primary = to_c32(theme.text_primary);
            let raw_text_muted = to_c32(theme.text_muted);
            let raw_text_secondary = mix(raw_text_primary, raw_text_muted, 0.45);

            let neutral_anchor = if dark {
                Color32::from_rgb(36, 38, 46)
            } else {
                Color32::from_rgb(236, 239, 244)
            };
            let bg = mix(raw_bg, neutral_anchor, if dark { 0.14 } else { 0.18 });
            let bg_sidebar = mix(raw_sidebar, bg, 0.25);

            let surface = if dark {
                mix(raw_surface, Color32::WHITE, 0.08)
            } else {
                mix(raw_surface, Color32::WHITE, 0.14)
            };
            let surface_elevated = if dark {
                mix(surface, Color32::WHITE, 0.06)
            } else {
                mix(surface, Color32::WHITE, 0.22)
            };
            let recessed = if dark {
                mix(bg, Color32::BLACK, 0.28)
            } else {
                mix(bg, Color32::BLACK, 0.10)
            };

            let accent = mix(raw_accent, surface, 0.22);
            let success = mix(raw_success, surface, 0.22);
            let warning = mix(raw_warning, surface, 0.22);
            let danger = mix(raw_danger, surface, 0.22);

            let dark_ink = Color32::from_rgb(28, 32, 42);
            let light_ink = Color32::from_rgb(240, 243, 248);

            let text_primary = ensure_contrast(raw_text_primary, bg, 4.5, dark_ink, light_ink);
            let text_secondary = ensure_contrast(raw_text_secondary, bg, 3.2, dark_ink, light_ink);
            let text_muted = ensure_contrast(raw_text_muted, bg, 2.3, dark_ink, light_ink);

            (
                bg,
                bg_sidebar,
                surface,
                surface_elevated,
                recessed,
                accent,
                success,
                warning,
                danger,
                text_primary,
                text_secondary,
                text_muted,
            )
        };

        let outer_shadow = if dark {
            Color32::from_rgba_unmultiplied(0, 0, 0, 38)
        } else {
            Color32::from_rgba_unmultiplied(24, 30, 28, 13)
        };
        let outer_shadow_mid = if dark {
            Color32::from_rgba_unmultiplied(0, 0, 0, 56)
        } else {
            Color32::from_rgba_unmultiplied(24, 30, 28, 20)
        };
        let outer_shadow_near = if dark {
            Color32::from_rgba_unmultiplied(0, 0, 0, 76)
        } else {
            Color32::from_rgba_unmultiplied(24, 30, 28, 27)
        };
        let focus_ring = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 155);

        Self {
            dark_mode: dark,
            bg,
            bg_sidebar,
            surface,
            surface_elevated,
            recessed,
            accent,
            success,
            warning,
            danger,
            text_primary,
            text_secondary,
            text_muted,
            outer_shadow,
            outer_shadow_mid,
            outer_shadow_near,
            focus_ring,
        }
    }

    pub fn contrast_ink(&self, background: Color32) -> Color32 {
        let dark_ink = Color32::from_rgb(30, 38, 35); // #1E2623
        let light_ink = Color32::from_rgb(248, 250, 253);
        if contrast_ratio(dark_ink, background) >= contrast_ratio(light_ink, background) {
            dark_ink
        } else {
            light_ink
        }
    }
}

#[inline]
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 * inv + b.r() as f32 * t).round() as u8,
        (a.g() as f32 * inv + b.g() as f32 * t).round() as u8,
        (a.b() as f32 * inv + b.b() as f32 * t).round() as u8,
        (a.a() as f32 * inv + b.a() as f32 * t).round() as u8,
    )
}

#[inline]
fn srgb_channel(c: u8) -> f32 {
    let v = c as f32 / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

pub fn relative_luminance(c: Color32) -> f32 {
    0.2126 * srgb_channel(c.r()) + 0.7152 * srgb_channel(c.g()) + 0.0722 * srgb_channel(c.b())
}

pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn ensure_contrast(
    fg: Color32,
    bg: Color32,
    min_ratio: f32,
    dark_fallback: Color32,
    light_fallback: Color32,
) -> Color32 {
    if contrast_ratio(fg, bg) >= min_ratio {
        return fg;
    }
    let target = if relative_luminance(bg) > 0.45 {
        dark_fallback
    } else {
        light_fallback
    };
    for step in 1..=10 {
        let candidate = mix(fg, target, step as f32 / 10.0);
        if contrast_ratio(candidate, bg) >= min_ratio {
            return candidate;
        }
    }
    target
}

#[inline]
fn shrink_corner_radius(cr: CornerRadius, delta: u8) -> CornerRadius {
    CornerRadius {
        nw: cr.nw.saturating_sub(delta),
        ne: cr.ne.saturating_sub(delta),
        sw: cr.sw.saturating_sub(delta),
        se: cr.se.saturating_sub(delta),
    }
}

/// Paints an anti-aliased strictly matte Lambertian 3D silicone piece
/// (zero specular white arc or glossy highlight), with 3 diffused outer shadow layers,
/// matte bottom elastomer thickness, hover lift, press sink, disabled state, and 3px focus ring.
pub fn paint_silicone_piece(
    painter: &Painter,
    rect: Rect,
    cr: CornerRadius,
    base_fill: Color32,
    pal: &SiliconePalette,
    hovered: bool,
    pressed: bool,
    focused: bool,
) {
    paint_silicone_piece_ex(painter, rect, cr, base_fill, pal, hovered, pressed, focused, true);
}

pub fn paint_silicone_piece_ex(
    painter: &Painter,
    rect: Rect,
    cr: CornerRadius,
    base_fill: Color32,
    pal: &SiliconePalette,
    hovered: bool,
    pressed: bool,
    focused: bool,
    enabled: bool,
) {
    if !enabled {
        painter.add(
            Shadow {
                offset: [0, 2],
                blur: 5,
                spread: 0,
                color: pal.outer_shadow,
            }
            .as_shape(rect, cr),
        );
        let depth_fill = mix(
            pal.recessed,
            Color32::BLACK,
            if pal.dark_mode { 0.22 } else { 0.10 },
        );
        painter.rect_filled(rect, cr, depth_fill);
        let top_face = Rect::from_min_max(
            rect.min,
            Pos2::new(rect.max.x, (rect.max.y - 2.0).max(rect.min.y + 4.0)),
        );
        painter.rect_filled(top_face, cr, pal.recessed);
        return;
    }

    let y_shift = if pressed {
        1.5
    } else if hovered {
        -1.0
    } else {
        0.0
    };
    let draw_rect = rect.translate(Vec2::new(0.0, y_shift));

    if !pressed {
        // 3 ultra-soft, low-opacity diffused outer drop shadows
        let (near_y, near_blur, mid_y, mid_blur, far_y, far_blur) = if hovered {
            (3, 6, 6, 14, 11, 26)
        } else {
            (2, 5, 5, 12, 9, 22)
        };
        painter.add(
            Shadow {
                offset: [2, far_y],
                blur: far_blur,
                spread: 0,
                color: pal.outer_shadow,
            }
            .as_shape(draw_rect, cr),
        );
        painter.add(
            Shadow {
                offset: [2, mid_y],
                blur: mid_blur,
                spread: 0,
                color: pal.outer_shadow_mid,
            }
            .as_shape(draw_rect, cr),
        );
        painter.add(
            Shadow {
                offset: [1, near_y],
                blur: near_blur,
                spread: 0,
                color: pal.outer_shadow_near,
            }
            .as_shape(draw_rect, cr),
        );

        // Matte bottom elastomer thickness ONLY (no bright top white arc)
        let rim_dark = mix(
            base_fill,
            Color32::BLACK,
            if pal.dark_mode { 0.28 } else { 0.13 },
        );
        painter.rect_filled(draw_rect, cr, rim_dark);

        let fill = if hovered {
            mix(base_fill, Color32::WHITE, if pal.dark_mode { 0.04 } else { 0.05 })
        } else {
            base_fill
        };
        let face_rect = Rect::from_min_max(
            draw_rect.min,
            Pos2::new(
                draw_rect.max.x,
                (draw_rect.max.y - 2.6).max(draw_rect.min.y + 4.0),
            ),
        );
        painter.rect_filled(face_rect, cr, fill);
    } else {
        // Concave sink when pressed (matte top shade, no outer shadow)
        let top_shade = mix(
            base_fill,
            Color32::BLACK,
            if pal.dark_mode { 0.30 } else { 0.15 },
        );
        painter.rect_filled(draw_rect, cr, top_shade);
        let fill = mix(base_fill, Color32::BLACK, if pal.dark_mode { 0.08 } else { 0.05 });
        let face_rect = Rect::from_min_max(
            Pos2::new(draw_rect.min.x, (draw_rect.min.y + 2.0).min(draw_rect.max.y)),
            draw_rect.max,
        );
        painter.rect_filled(face_rect, cr, fill);
    }

    if focused {
        painter.add(
            Shadow {
                offset: [0, 0],
                blur: 8,
                spread: 1,
                color: pal.focus_ring,
            }
            .as_shape(draw_rect, cr),
        );
        painter.rect_stroke(
            draw_rect.expand(1.5),
            cr,
            Stroke::new(3.0, pal.focus_ring),
            StrokeKind::Outside,
        );
    }
}

/// Paints a molded strictly matte debossed (recessed) silicone cavity
/// (zero bright outer rim), with soft upper inset shade and optional 3px focus ring.
pub fn paint_silicone_cavity(
    painter: &Painter,
    rect: Rect,
    cr: CornerRadius,
    pal: &SiliconePalette,
    fill_override: Option<Color32>,
    focused: bool,
) {
    let cavity_fill = fill_override.unwrap_or(pal.recessed);
    let outer_bezel = mix(
        cavity_fill,
        Color32::BLACK,
        if pal.dark_mode { 0.22 } else { 0.09 },
    );
    let inner_shade = mix(
        cavity_fill,
        Color32::BLACK,
        if pal.dark_mode { 0.12 } else { 0.04 },
    );

    painter.rect_filled(rect, cr, outer_bezel);
    painter.rect_filled(rect.shrink(1.0), shrink_corner_radius(cr, 1), inner_shade);
    let inner_face = Rect::from_min_max(
        Pos2::new(rect.min.x + 1.5, (rect.min.y + 2.2).min(rect.max.y)),
        Pos2::new(
            (rect.max.x - 1.5).max(rect.min.x + 2.0),
            (rect.max.y - 1.0).max(rect.min.y + 2.5),
        ),
    );
    painter.rect_filled(inner_face, shrink_corner_radius(cr, 2), cavity_fill);

    if focused {
        painter.add(
            Shadow {
                offset: [0, 0],
                blur: 8,
                spread: 1,
                color: pal.focus_ring,
            }
            .as_shape(rect, cr),
        );
        painter.rect_stroke(
            rect.expand(1.5),
            cr,
            Stroke::new(3.0, pal.focus_ring),
            StrokeKind::Outside,
        );
    }
}

pub fn silicone_card_frame(theme: &ThemeConfig, margin: Margin) -> Frame {
    let pal = SiliconePalette::from_theme(theme);
    Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(18))
        .shadow(Shadow {
            offset: [1, 6],
            blur: 16,
            spread: 0,
            color: pal.outer_shadow_mid,
        })
        .inner_margin(margin)
}

pub fn silicone_panel_frame(theme: &ThemeConfig, margin: Margin) -> Frame {
    let pal = SiliconePalette::from_theme(theme);
    Frame::new()
        .fill(pal.surface_elevated)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(16))
        .shadow(Shadow {
            offset: [2, 8],
            blur: 22,
            spread: 0,
            color: pal.outer_shadow_mid,
        })
        .inner_margin(margin)
}

pub fn silicone_selected_card_fill(theme: &ThemeConfig) -> Color32 {
    let pal = SiliconePalette::from_theme(theme);
    mix(pal.surface, pal.accent, if pal.dark_mode { 0.18 } else { 0.18 })
}

pub fn silicone_pill_button(
    ui: &mut Ui,
    pal: &SiliconePalette,
    label: &str,
    icon: Option<SiliconeIcon>,
    active: bool,
    accent_override: Option<Color32>,
) -> Response {
    silicone_pill_button_sized(ui, pal, label, icon, active, accent_override, 32.0, 44.0)
}

pub fn silicone_small_pill_button(
    ui: &mut Ui,
    pal: &SiliconePalette,
    label: &str,
) -> Response {
    silicone_pill_button_sized(ui, pal, label, None, false, None, 26.0, 38.0)
}

pub fn silicone_pill_button_sized(
    ui: &mut Ui,
    pal: &SiliconePalette,
    label: &str,
    icon: Option<SiliconeIcon>,
    active: bool,
    accent_override: Option<Color32>,
    height: f32,
    min_w: f32,
) -> Response {
    let enabled = ui.is_enabled();
    let font_size = if height <= 27.0 { 12.0 } else { 13.0 };
    let font = FontId::proportional(font_size);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), pal.text_primary);
    let icon_space = if icon.is_some() { 22.0 } else { 0.0 };
    let pad_x = if height <= 27.0 { 20.0 } else { 26.0 };
    let desired = Vec2::new((galley.size().x + icon_space + pad_x).max(min_w), height);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let hovered = enabled && response.hovered();
        let pressed = enabled && response.is_pointer_button_down_on();
        let focused = enabled && response.has_focus();
        let cr = CornerRadius::same((height * 0.5).round() as u8);

        let fill = if !enabled {
            pal.recessed
        } else if let Some(ov) = accent_override {
            ov
        } else if active {
            pal.accent
        } else {
            pal.surface
        };
        let ink = if !enabled {
            pal.text_muted
        } else if active || accent_override.is_some() {
            pal.contrast_ink(fill)
        } else {
            pal.text_primary
        };

        paint_silicone_piece_ex(ui.painter(), rect, cr, fill, pal, hovered, pressed, focused, enabled);

        let y_shift = if pressed {
            1.5
        } else if hovered {
            -1.0
        } else {
            0.0
        };
        let content_center_y = rect.center().y + y_shift - 1.0;
        if let Some(ic) = icon {
            let total_w = icon_space + galley.size().x;
            let start_x = rect.center().x - total_w * 0.5;
            let icon_center = Pos2::new(start_x + 7.5, content_center_y);
            paint_icon(ui.painter(), icon_center, 13.5, ic, ink);
            ui.painter().text(
                Pos2::new(start_x + icon_space, content_center_y),
                Align2::LEFT_CENTER,
                label,
                font,
                ink,
            );
        } else {
            ui.painter().text(
                Pos2::new(rect.center().x, content_center_y),
                Align2::CENTER_CENTER,
                label,
                font,
                ink,
            );
        }
    }

    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

pub fn silicone_icon_button(
    ui: &mut Ui,
    pal: &SiliconePalette,
    icon: SiliconeIcon,
    size: f32,
    active: bool,
    tint_bg: Option<Color32>,
    tooltip: &str,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let pressed = response.is_pointer_button_down_on();
        let focused = response.has_focus();
        let cr = CornerRadius::same((size * 0.5).round() as u8);
        let fill = if let Some(bg) = tint_bg {
            bg
        } else if active {
            pal.accent
        } else {
            pal.surface
        };
        let ink = if active || tint_bg.is_some() {
            pal.contrast_ink(fill)
        } else {
            pal.text_primary
        };

        paint_silicone_piece(ui.painter(), rect, cr, fill, pal, hovered, pressed, focused);
        let y_shift = if pressed {
            1.5
        } else if hovered {
            -1.0
        } else {
            0.0
        };
        paint_icon(
            ui.painter(),
            Pos2::new(rect.center().x, rect.center().y + y_shift),
            size * 0.46,
            icon,
            ink,
        );
    }
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

pub fn silicone_segmented_tab(
    ui: &mut Ui,
    pal: &SiliconePalette,
    label: &str,
    selected: bool,
) -> Response {
    let font = FontId::proportional(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), pal.text_secondary);
    let desired = Vec2::new((galley.size().x + 22.0).max(48.0), 26.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let pressed = response.is_pointer_button_down_on();
        let focused = response.has_focus();
        let cr = CornerRadius::same(13);

        if selected {
            paint_silicone_piece(
                ui.painter(),
                rect,
                cr,
                pal.accent,
                pal,
                hovered,
                pressed,
                focused,
            );
            let y_shift = if pressed { 1.5 } else if hovered { -1.0 } else { 0.0 };
            ui.painter().text(
                Pos2::new(rect.center().x, rect.center().y + y_shift),
                Align2::CENTER_CENTER,
                label,
                font,
                pal.contrast_ink(pal.accent),
            );
        } else {
            if hovered {
                ui.painter().rect_filled(
                    rect.shrink(1.5),
                    cr,
                    mix(pal.recessed, pal.surface, 0.55),
                );
            }
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                label,
                font,
                if hovered { pal.text_primary } else { pal.text_secondary },
            );
        }
    }

    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Tactile sliding pill switch (42x24 debossed track + elevated circular 3D knob).
pub fn silicone_switch(
    ui: &mut Ui,
    pal: &SiliconePalette,
    checked: &mut bool,
    label: &str,
) -> Response {
    let font = FontId::proportional(13.0);
    let galley = if label.is_empty() {
        None
    } else {
        Some(
            ui.painter()
                .layout_no_wrap(label.to_owned(), font.clone(), pal.text_primary),
        )
    };
    let track_w: f32 = 42.0;
    let track_h: f32 = 24.0;
    let label_w = galley.as_ref().map_or(0.0, |g| g.size().x + 8.0);
    let total_w = track_w + label_w;
    let total_h = track_h.max(galley.as_ref().map_or(0.0, |g| g.size().y + 4.0));

    let (rect, mut response) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::click());
    if response.clicked() {
        *checked = !*checked;
        response.mark_changed();
    }

    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(response.id, *checked);
        let track_rect = Rect::from_min_size(
            Pos2::new(rect.min.x, rect.center().y - track_h * 0.5),
            Vec2::new(track_w, track_h),
        );
        let track_fill = mix(pal.recessed, pal.accent, t);
        paint_silicone_cavity(
            ui.painter(),
            track_rect,
            CornerRadius::same(12),
            pal,
            Some(track_fill),
            response.has_focus(),
        );

        let knob_size = 18.0;
        let min_x = track_rect.min.x + 3.0;
        let max_x = track_rect.max.x - 3.0 - knob_size;
        let knob_x = min_x + (max_x - min_x) * t;
        let knob_rect = Rect::from_min_size(
            Pos2::new(knob_x, track_rect.center().y - knob_size * 0.5),
            Vec2::splat(knob_size),
        );
        paint_silicone_piece(
            ui.painter(),
            knob_rect,
            CornerRadius::same(9),
            pal.surface_elevated,
            pal,
            response.hovered(),
            response.is_pointer_button_down_on(),
            false,
        );

        if let Some(g) = galley {
            ui.painter().galley(
                Pos2::new(
                    track_rect.max.x + 8.0,
                    rect.center().y - g.size().y * 0.5,
                ),
                g,
                pal.text_primary,
            );
        }
    }

    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Compact 20x20 rounded-square silicone checkbox for table/list selection rows.
pub fn silicone_checkbox(ui: &mut Ui, pal: &SiliconePalette, checked: &mut bool) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
    if response.clicked() {
        *checked = !*checked;
        response.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let cr = CornerRadius::same(7);
        if *checked {
            paint_silicone_piece(
                ui.painter(),
                rect,
                cr,
                pal.accent,
                pal,
                response.hovered(),
                response.is_pointer_button_down_on(),
                response.has_focus(),
            );
            let ink = pal.contrast_ink(pal.accent);
            let c = rect.center();
            let s = Stroke::new(1.8, ink);
            ui.painter().line_segment(
                [Pos2::new(c.x - 4.0, c.y + 0.3), Pos2::new(c.x - 1.0, c.y + 3.4)],
                s,
            );
            ui.painter().line_segment(
                [Pos2::new(c.x - 1.0, c.y + 3.4), Pos2::new(c.x + 4.4, c.y - 3.2)],
                s,
            );
        } else {
            paint_silicone_cavity(ui.painter(), rect, cr, pal, None, response.has_focus());
        }
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Tactile 8px debossed slider with creamy accent fill, 20px 3D knob, and numeric pill.
pub fn silicone_slider<Num: egui::emath::Numeric>(
    ui: &mut Ui,
    pal: &SiliconePalette,
    value: &mut Num,
    range: std::ops::RangeInclusive<Num>,
    label: &str,
    suffix: &str,
) -> Response {
    let min_f = range.start().to_f64();
    let max_f = range.end().to_f64();
    let span = (max_f - min_f).max(1e-9);
    let cur_f = value.to_f64().clamp(min_f, max_f);

    let font = FontId::proportional(12.5);
    let val_str = if Num::INTEGRAL {
        format!("{}{}", value.to_f64().round() as i64, suffix)
    } else {
        format!("{:.2}{}", cur_f, suffix)
    };
    let val_galley = ui
        .painter()
        .layout_no_wrap(val_str.clone(), FontId::proportional(11.5), pal.text_primary);
    let label_galley = if label.is_empty() {
        None
    } else {
        Some(
            ui.painter()
                .layout_no_wrap(label.to_owned(), font, pal.text_primary),
        )
    };

    let rail_w = 156.0;
    let knob_d = 20.0;
    let pill_w = (val_galley.size().x + 14.0).max(38.0);
    let label_w = label_galley.as_ref().map_or(0.0, |g| g.size().x + 8.0);
    let total_w = rail_w + 8.0 + pill_w + label_w;

    let (full_rect, mut response) =
        ui.allocate_exact_size(Vec2::new(total_w, 26.0), Sense::click_and_drag());
    let track_min_x = full_rect.min.x + knob_d * 0.5;
    let track_max_x = full_rect.min.x + rail_w - knob_d * 0.5;

    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let frac = ((pos.x - track_min_x) / (track_max_x - track_min_x).max(1.0)).clamp(0.0, 1.0);
        let new_f = min_f + frac as f64 * span;
        let new_val = Num::from_f64(if Num::INTEGRAL { new_f.round() } else { new_f });
        if new_val != *value {
            *value = new_val;
            response.mark_changed();
        }
    }

    if ui.is_rect_visible(full_rect) {
        let frac = ((value.to_f64() - min_f) / span).clamp(0.0, 1.0) as f32;
        let cy = full_rect.center().y;
        let rail_rect = Rect::from_min_size(
            Pos2::new(full_rect.min.x, cy - 4.0),
            Vec2::new(rail_w, 8.0),
        );
        paint_silicone_cavity(
            ui.painter(),
            rail_rect,
            CornerRadius::same(4),
            pal,
            None,
            false,
        );

        let knob_cx = track_min_x + (track_max_x - track_min_x) * frac;
        let fill_w = (knob_cx - rail_rect.min.x).max(8.0);
        let fill_rect = Rect::from_min_size(
            Pos2::new(rail_rect.min.x + 1.5, rail_rect.min.y + 1.5),
            Vec2::new((fill_w - 1.5).min(rail_w - 3.0).max(0.0), 5.0),
        );
        if fill_rect.width() > 2.0 {
            ui.painter()
                .rect_filled(fill_rect, CornerRadius::same(3), pal.accent);
        }

        let knob_rect = Rect::from_center_size(Pos2::new(knob_cx, cy), Vec2::splat(knob_d));
        paint_silicone_piece(
            ui.painter(),
            knob_rect,
            CornerRadius::same(10),
            pal.surface_elevated,
            pal,
            response.hovered(),
            response.is_pointer_button_down_on(),
            response.has_focus(),
        );

        let pill_rect = Rect::from_min_size(
            Pos2::new(rail_rect.max.x + 8.0, cy - 11.0),
            Vec2::new(pill_w, 22.0),
        );
        paint_silicone_cavity(
            ui.painter(),
            pill_rect,
            CornerRadius::same(11),
            pal,
            None,
            false,
        );
        ui.painter().galley(
            Pos2::new(
                pill_rect.center().x - val_galley.size().x * 0.5,
                pill_rect.center().y - val_galley.size().y * 0.5,
            ),
            val_galley,
            pal.text_primary,
        );

        if let Some(lg) = label_galley {
            ui.painter().galley(
                Pos2::new(pill_rect.max.x + 8.0, cy - lg.size().y * 0.5),
                lg,
                pal.text_primary,
            );
        }
    }

    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Clean non-overdrawing debossed single-line text input (reads focus from previous frame
/// before painting cavity so text always stays crisp on top).
pub fn silicone_text_input(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    pal: &SiliconePalette,
    text: &mut String,
    hint: &str,
    width: f32,
    password: bool,
    show_search_icon: bool,
) -> Response {
    let target_w = if width.is_finite() {
        width
    } else {
        ui.available_width().max(120.0)
    };
    let h = 32.0;
    let edit_id = ui.make_persistent_id(id_salt);
    let was_focused = ui.ctx().memory(|m| m.has_focus(edit_id));
    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(target_w, h), Sense::hover());

    if ui.is_rect_visible(outer_rect) {
        paint_silicone_cavity(
            ui.painter(),
            outer_rect,
            CornerRadius::same(16),
            pal,
            Some(mix(pal.recessed, pal.surface, 0.35)),
            was_focused,
        );
        if show_search_icon {
            paint_icon(
                ui.painter(),
                Pos2::new(outer_rect.min.x + 16.0, outer_rect.center().y),
                13.0,
                SiliconeIcon::Search,
                pal.text_muted,
            );
        }
    }

    let left_pad = if show_search_icon { 32.0 } else { 14.0 };
    let inner_rect = Rect::from_min_max(
        Pos2::new(outer_rect.min.x + left_pad, outer_rect.min.y + 1.0),
        Pos2::new(outer_rect.max.x - 14.0, outer_rect.max.y),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.visuals_mut().override_text_color = Some(pal.text_primary);
    child.add(
        egui::TextEdit::singleline(text)
            .id(edit_id)
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::ZERO)
            .align(egui::Align2::LEFT_CENTER)
            .min_size(inner_rect.size())
            .hint_text(hint)
            .password(password)
            .desired_width(inner_rect.width()),
    )
}

/// Debossed multi-line text input with rounded 16px cavity and focus ring.
pub fn silicone_text_input_multiline(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    pal: &SiliconePalette,
    text: &mut String,
    hint: &str,
    rows: usize,
    width: f32,
    monospace: bool,
) -> Response {
    let target_w = if width.is_finite() {
        width
    } else {
        ui.available_width().max(160.0)
    };
    let h = (rows as f32 * 18.0 + 18.0).max(52.0);
    let edit_id = ui.make_persistent_id(id_salt);
    let was_focused = ui.ctx().memory(|m| m.has_focus(edit_id));
    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(target_w, h), Sense::hover());

    if ui.is_rect_visible(outer_rect) {
        paint_silicone_cavity(
            ui.painter(),
            outer_rect,
            CornerRadius::same(16),
            pal,
            Some(mix(pal.recessed, pal.surface, 0.35)),
            was_focused,
        );
    }

    let inner_rect = outer_rect.shrink2(Vec2::new(14.0, 10.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner_rect));
    child.visuals_mut().override_text_color = Some(pal.text_primary);
    let mut te = egui::TextEdit::multiline(text)
        .id(edit_id)
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::ZERO)
        .hint_text(hint)
        .desired_rows(rows)
        .desired_width(inner_rect.width());
    if monospace {
        te = te.font(egui::TextStyle::Monospace);
    }
    child.add(te)
}

/// Elevated 3D silicone pill dropdown trigger + rounded floating popup menu.
pub fn silicone_dropdown<R>(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    theme: &ThemeConfig,
    selected_text: &str,
    width: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let pal = SiliconePalette::from_theme(theme);
    let font = FontId::proportional(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(selected_text.to_owned(), font.clone(), pal.text_primary);
    let desired_w = (galley.size().x + 40.0).max(width).max(100.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(desired_w, 32.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let focused = resp.has_focus();
        paint_silicone_piece(
            ui.painter(),
            rect,
            CornerRadius::same(16),
            pal.surface,
            &pal,
            hovered,
            pressed,
            focused,
        );
        let y_shift = if pressed {
            1.5
        } else if hovered {
            -1.0
        } else {
            0.0
        };
        let cy = rect.center().y + y_shift - 1.0;
        ui.painter().text(
            Pos2::new(rect.min.x + 12.0, cy),
            Align2::LEFT_CENTER,
            selected_text,
            font,
            pal.text_primary,
        );
        // Painted vector chevron
        let cx = rect.max.x - 14.0;
        let s = Stroke::new(1.5, pal.text_secondary);
        ui.painter()
            .line_segment([Pos2::new(cx - 3.5, cy - 1.5), Pos2::new(cx, cy + 2.0)], s);
        ui.painter()
            .line_segment([Pos2::new(cx, cy + 2.0), Pos2::new(cx + 3.5, cy - 1.5)], s);
    }

    let popup_id = ui.make_persistent_id(id_salt).with("silicone_popup");
    egui::Popup::menu(&resp)
        .id(popup_id)
        .frame(silicone_panel_frame(theme, Margin::same(8)))
        .gap(6.0)
        .width(desired_w.max(176.0))
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ScrollArea::vertical()
                .max_height(260.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    let res = add_contents(ui);
                    ui.add_space(10.0);
                    res
                })
                .inner
        })
        .map(|ir| ir.inner)
}

/// Selectable pill item inside a `silicone_dropdown` popup.
pub fn silicone_dropdown_item(
    ui: &mut Ui,
    pal: &SiliconePalette,
    label: &str,
    selected: bool,
) -> Response {
    let w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let cr = CornerRadius::same(14);
        if selected {
            paint_silicone_piece(
                ui.painter(),
                rect,
                cr,
                pal.accent,
                pal,
                hovered,
                pressed,
                false,
            );
            ui.painter().text(
                Pos2::new(rect.min.x + 12.0, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(12.5),
                pal.contrast_ink(pal.accent),
            );
        } else {
            if hovered {
                ui.painter().rect_filled(
                    rect,
                    cr,
                    mix(pal.surface_elevated, pal.recessed, 0.55),
                );
            }
            ui.painter().text(
                Pos2::new(rect.min.x + 12.0, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(12.5),
                pal.text_primary,
            );
        }
    }
    resp
}

/// Elevated pastel alert pill matching the styleguide (`Success` mint, `Warning` cream yellow, `Error` coral).
pub fn silicone_alert_pill(
    ui: &mut Ui,
    pal: &SiliconePalette,
    kind: SiliconeAlertKind,
    text: &str,
) -> Response {
    let fill = match kind {
        SiliconeAlertKind::Success => pal.success,
        SiliconeAlertKind::Warning => pal.warning,
        SiliconeAlertKind::Error => pal.danger,
    };
    let ink = pal.contrast_ink(fill);
    let font = FontId::proportional(12.5);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font.clone(), ink);
    let desired = Vec2::new((galley.size().x + 48.0).max(96.0), 32.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::hover());

    if ui.is_rect_visible(rect) {
        paint_silicone_piece(
            ui.painter(),
            rect,
            CornerRadius::same(16),
            fill,
            pal,
            false,
            false,
            false,
        );
        let cy = rect.center().y - 1.0;
        let ic_pos = Pos2::new(rect.min.x + 17.0, cy);
        let stroke = Stroke::new(1.5, ink);
        match kind {
            SiliconeAlertKind::Success => {
                ui.painter().circle_stroke(ic_pos, 6.5, stroke);
                ui.painter().line_segment(
                    [
                        Pos2::new(ic_pos.x - 2.8, ic_pos.y + 0.2),
                        Pos2::new(ic_pos.x - 0.6, ic_pos.y + 2.4),
                    ],
                    stroke,
                );
                ui.painter().line_segment(
                    [
                        Pos2::new(ic_pos.x - 0.6, ic_pos.y + 2.4),
                        Pos2::new(ic_pos.x + 3.2, ic_pos.y - 2.2),
                    ],
                    stroke,
                );
            }
            SiliconeAlertKind::Warning => {
                let tri = vec![
                    Pos2::new(ic_pos.x, ic_pos.y - 5.5),
                    Pos2::new(ic_pos.x + 5.8, ic_pos.y + 4.5),
                    Pos2::new(ic_pos.x - 5.8, ic_pos.y + 4.5),
                ];
                ui.painter()
                    .add(egui::Shape::closed_line(tri, stroke));
                ui.painter().line_segment(
                    [
                        Pos2::new(ic_pos.x, ic_pos.y - 2.0),
                        Pos2::new(ic_pos.x, ic_pos.y + 1.2),
                    ],
                    stroke,
                );
                ui.painter()
                    .circle_filled(Pos2::new(ic_pos.x, ic_pos.y + 3.0), 0.9, ink);
            }
            SiliconeAlertKind::Error => {
                ui.painter().circle_stroke(ic_pos, 6.5, stroke);
                ui.painter().line_segment(
                    [
                        Pos2::new(ic_pos.x, ic_pos.y - 3.0),
                        Pos2::new(ic_pos.x, ic_pos.y + 0.8),
                    ],
                    stroke,
                );
                ui.painter()
                    .circle_filled(Pos2::new(ic_pos.x, ic_pos.y + 3.1), 1.0, ink);
            }
        }
        ui.painter().galley(
            Pos2::new(rect.min.x + 33.0, cy - galley.size().y * 0.5),
            galley,
            ink,
        );
    }
    resp
}

pub fn silicone_window_control_btn(
    ui: &mut Ui,
    pal: &SiliconePalette,
    kind: WindowControlKind,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let pressed = response.is_pointer_button_down_on();
        let is_close = matches!(kind, WindowControlKind::Close);
        let fill = if is_close && hovered {
            pal.danger
        } else {
            pal.surface
        };
        let ink = if is_close && hovered {
            pal.contrast_ink(fill)
        } else {
            pal.text_primary
        };

        paint_silicone_piece(
            ui.painter(),
            rect,
            CornerRadius::same(13),
            fill,
            pal,
            hovered,
            pressed,
            false,
        );

        let y_shift = if pressed { 1.5 } else if hovered { -1.0 } else { 0.0 };
        let c = Pos2::new(rect.center().x, rect.center().y + y_shift);
        let stroke = Stroke::new(1.6, ink);
        let p = ui.painter();
        match kind {
            WindowControlKind::Minimize => {
                p.line_segment([Pos2::new(c.x - 4.5, c.y), Pos2::new(c.x + 4.5, c.y)], stroke);
            }
            WindowControlKind::Maximize => {
                p.rect_stroke(
                    Rect::from_center_size(c, Vec2::splat(8.5)),
                    CornerRadius::same(2),
                    stroke,
                    StrokeKind::Middle,
                );
            }
            WindowControlKind::Restore => {
                p.rect_stroke(
                    Rect::from_center_size(Pos2::new(c.x - 1.2, c.y + 1.2), Vec2::splat(6.5)),
                    CornerRadius::same(2),
                    stroke,
                    StrokeKind::Middle,
                );
                p.line_segment(
                    [Pos2::new(c.x - 1.5, c.y - 3.5), Pos2::new(c.x + 3.5, c.y - 3.5)],
                    stroke,
                );
                p.line_segment(
                    [Pos2::new(c.x + 3.5, c.y - 3.5), Pos2::new(c.x + 3.5, c.y + 1.5)],
                    stroke,
                );
            }
            WindowControlKind::Close => {
                p.line_segment(
                    [Pos2::new(c.x - 4.0, c.y - 4.0), Pos2::new(c.x + 4.0, c.y + 4.0)],
                    stroke,
                );
                p.line_segment(
                    [Pos2::new(c.x + 4.0, c.y - 4.0), Pos2::new(c.x - 4.0, c.y + 4.0)],
                    stroke,
                );
            }
        }
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Renders an 8px debossed silicone progress track with a creamy filled capsule.
pub fn silicone_progress_bar(
    ui: &mut Ui,
    pal: &SiliconePalette,
    fraction: f32,
    fill_color: Color32,
    height: f32,
) {
    let frac = fraction.clamp(0.0, 1.0);
    let w = ui.available_width().max(60.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let cr = CornerRadius::same((height * 0.5).ceil() as u8);
    paint_silicone_cavity(ui.painter(), rect, cr, pal, None, false);

    if frac > 0.005 {
        let inner = rect.shrink(1.5);
        let fill_w = (inner.width() * frac).max(inner.height());
        let fill_rect =
            Rect::from_min_size(inner.min, Vec2::new(fill_w.min(inner.width()), inner.height()));
        let fill_cr = shrink_corner_radius(cr, 1);
        let creamy = mix(fill_color, pal.surface_elevated, 0.08);
        ui.painter().rect_filled(fill_rect, fill_cr, creamy);
    }
}

/// Compact single-line traffic indicator (mini sparkline + DL + UL) inside a silicone pill.
pub fn silicone_mini_traffic_pill(
    ui: &mut Ui,
    pal: &SiliconePalette,
    dl_bps: u64,
    ul_bps: u64,
    samples: &[SpeedSample],
) {
    let dl_txt = format_speed(dl_bps);
    let ul_txt = format_speed(ul_bps);
    let font = FontId::proportional(11.5);
    let dl_galley = ui
        .painter()
        .layout_no_wrap(dl_txt.clone(), font.clone(), pal.text_primary);
    let ul_galley = ui
        .painter()
        .layout_no_wrap(ul_txt.clone(), font.clone(), pal.text_secondary);

    let spark_w = 46.0;
    let total_w = 14.0 + spark_w + 14.0 + dl_galley.size().x + 14.0 + ul_galley.size().x + 14.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(total_w, 32.0), Sense::hover());

    if ui.is_rect_visible(rect) {
        paint_silicone_piece(
            ui.painter(),
            rect,
            CornerRadius::same(16),
            pal.surface,
            pal,
            false,
            false,
            false,
        );

        let cy = rect.center().y;
        let spark_rect = Rect::from_min_size(
            Pos2::new(rect.min.x + 10.0, rect.min.y + 6.0),
            Vec2::new(spark_w, rect.height() - 12.0),
        );

        let peak = samples
            .iter()
            .map(|s| s.download_bps.max(s.upload_bps))
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        if samples.len() >= 2 {
            let n = samples.len().min(20);
            let slice = &samples[samples.len() - n..];
            let pts: Vec<Pos2> = slice
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let t = i as f32 / (n - 1).max(1) as f32;
                    let norm = (s.download_bps as f32 / peak).clamp(0.0, 1.0);
                    Pos2::new(
                        spark_rect.left() + t * spark_rect.width(),
                        spark_rect.bottom() - norm * spark_rect.height(),
                    )
                })
                .collect();
            ui.painter()
                .add(egui::Shape::line(pts, Stroke::new(1.6, pal.success)));
        } else {
            ui.painter().line_segment(
                [
                    Pos2::new(spark_rect.left(), spark_rect.bottom() - 1.0),
                    Pos2::new(spark_rect.right(), spark_rect.bottom() - 1.0),
                ],
                Stroke::new(1.4, pal.text_muted),
            );
        }

        let mut x = spark_rect.right() + 10.0;
        paint_icon(
            ui.painter(),
            Pos2::new(x + 4.0, cy),
            10.0,
            SiliconeIcon::DownloadArrow,
            pal.contrast_ink(pal.surface),
        );
        x += 12.0;
        ui.painter()
            .text(Pos2::new(x, cy), Align2::LEFT_CENTER, dl_txt, font.clone(), pal.text_primary);
        x += dl_galley.size().x + 10.0;

        paint_icon(
            ui.painter(),
            Pos2::new(x + 4.0, cy),
            10.0,
            SiliconeIcon::UploadArrow,
            pal.text_secondary,
        );
        x += 12.0;
        ui.painter()
            .text(Pos2::new(x, cy), Align2::LEFT_CENTER, ul_txt, font, pal.text_secondary);
    }
    response.on_hover_text("Tráfego em tempo real (Download / Upload)");
}

/// Draws clean vector icons with rounded caps using `egui::Painter`.
pub fn paint_icon(painter: &Painter, c: Pos2, size: f32, icon: SiliconeIcon, color: Color32) {
    let r = size * 0.5;
    let s = Stroke::new((size * 0.13).clamp(1.3, 2.0), color);
    let thin = Stroke::new((size * 0.11).clamp(1.1, 1.6), color);

    match icon {
        SiliconeIcon::All => {
            let box_s = r * 0.72;
            let gap = r * 0.18;
            for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let p = Pos2::new(c.x + dx * (box_s * 0.5 + gap), c.y + dy * (box_s * 0.5 + gap));
                painter.rect_stroke(
                    Rect::from_center_size(p, Vec2::splat(box_s)),
                    CornerRadius::same(2),
                    thin,
                    StrokeKind::Middle,
                );
            }
        }
        SiliconeIcon::Active | SiliconeIcon::DownloadArrow => {
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.8), Pos2::new(c.x, c.y + r * 0.55)], s);
            painter.line_segment(
                [Pos2::new(c.x - r * 0.45, c.y + r * 0.1), Pos2::new(c.x, c.y + r * 0.6)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.45, c.y + r * 0.1), Pos2::new(c.x, c.y + r * 0.6)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.65, c.y + r * 0.85), Pos2::new(c.x + r * 0.65, c.y + r * 0.85)],
                thin,
            );
        }
        SiliconeIcon::UploadArrow => {
            painter.line_segment([Pos2::new(c.x, c.y + r * 0.75), Pos2::new(c.x, c.y - r * 0.6)], s);
            painter.line_segment(
                [Pos2::new(c.x - r * 0.45, c.y - r * 0.15), Pos2::new(c.x, c.y - r * 0.65)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.45, c.y - r * 0.15), Pos2::new(c.x, c.y - r * 0.65)],
                s,
            );
        }
        SiliconeIcon::Completed => {
            painter.circle_stroke(c, r * 0.82, thin);
            painter.line_segment(
                [Pos2::new(c.x - r * 0.38, c.y + r * 0.04), Pos2::new(c.x - r * 0.1, c.y + r * 0.34)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.1, c.y + r * 0.34), Pos2::new(c.x + r * 0.42, c.y - r * 0.28)],
                s,
            );
        }
        SiliconeIcon::MultiPart => {
            for dy in [-0.48, 0.0, 0.48] {
                painter.line_segment(
                    [Pos2::new(c.x - r * 0.65, c.y + r * dy), Pos2::new(c.x + r * 0.65, c.y + r * dy)],
                    s,
                );
            }
        }
        SiliconeIcon::Media | SiliconeIcon::FileVideo => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(size * 0.86, size * 0.68)),
                CornerRadius::same(3),
                thin,
                StrokeKind::Middle,
            );
            let tri = vec![
                Pos2::new(c.x - r * 0.2, c.y - r * 0.28),
                Pos2::new(c.x + r * 0.34, c.y),
                Pos2::new(c.x - r * 0.2, c.y + r * 0.28),
            ];
            painter.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        SiliconeIcon::Torrent => {
            painter.circle_stroke(c, r * 0.8, thin);
            painter.circle_filled(Pos2::new(c.x, c.y - r * 0.28), r * 0.2, color);
            painter.circle_filled(Pos2::new(c.x - r * 0.28, c.y + r * 0.25), r * 0.2, color);
            painter.circle_filled(Pos2::new(c.x + r * 0.28, c.y + r * 0.25), r * 0.2, color);
        }
        SiliconeIcon::Grabber | SiliconeIcon::Link => {
            painter.rect_stroke(
                Rect::from_center_size(Pos2::new(c.x - r * 0.25, c.y), Vec2::new(r * 0.85, r * 0.6)),
                CornerRadius::same(3),
                thin,
                StrokeKind::Middle,
            );
            painter.rect_stroke(
                Rect::from_center_size(Pos2::new(c.x + r * 0.25, c.y), Vec2::new(r * 0.85, r * 0.6)),
                CornerRadius::same(3),
                thin,
                StrokeKind::Middle,
            );
        }
        SiliconeIcon::Plugins => {
            painter.rect_stroke(
                Rect::from_center_size(Pos2::new(c.x, c.y + r * 0.12), Vec2::new(r * 1.1, r * 0.9)),
                CornerRadius::same(3),
                thin,
                StrokeKind::Middle,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.28, c.y - r * 0.35), Pos2::new(c.x - r * 0.28, c.y - r * 0.78)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.28, c.y - r * 0.35), Pos2::new(c.x + r * 0.28, c.y - r * 0.78)],
                s,
            );
        }
        SiliconeIcon::Browser => {
            painter.circle_stroke(c, r * 0.82, thin);
            painter.line_segment([Pos2::new(c.x - r * 0.8, c.y), Pos2::new(c.x + r * 0.8, c.y)], thin);
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.8), Pos2::new(c.x, c.y + r * 0.8)], thin);
        }
        SiliconeIcon::Theme => {
            painter.circle_stroke(c, r * 0.82, thin);
            painter.circle_filled(Pos2::new(c.x - r * 0.3, c.y - r * 0.2), r * 0.16, color);
            painter.circle_filled(Pos2::new(c.x + r * 0.25, c.y - r * 0.25), r * 0.16, color);
            painter.circle_filled(Pos2::new(c.x + r * 0.28, c.y + r * 0.25), r * 0.16, color);
        }
        SiliconeIcon::Settings => {
            painter.circle_stroke(c, r * 0.42, s);
            for i in 0..6 {
                let a = (i as f32) * std::f32::consts::TAU / 6.0;
                let p1 = Pos2::new(c.x + a.cos() * r * 0.56, c.y + a.sin() * r * 0.56);
                let p2 = Pos2::new(c.x + a.cos() * r * 0.85, c.y + a.sin() * r * 0.85);
                painter.line_segment([p1, p2], s);
            }
        }
        SiliconeIcon::Compress | SiliconeIcon::FileArchive => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(size * 0.78, size * 0.82)),
                CornerRadius::same(3),
                thin,
                StrokeKind::Middle,
            );
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.6), Pos2::new(c.x, c.y + r * 0.6)], thin);
        }
        SiliconeIcon::Pause => {
            painter.line_segment(
                [Pos2::new(c.x - r * 0.32, c.y - r * 0.55), Pos2::new(c.x - r * 0.32, c.y + r * 0.55)],
                Stroke::new((size * 0.18).clamp(1.8, 2.6), color),
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.32, c.y - r * 0.55), Pos2::new(c.x + r * 0.32, c.y + r * 0.55)],
                Stroke::new((size * 0.18).clamp(1.8, 2.6), color),
            );
        }
        SiliconeIcon::Play => {
            let tri = vec![
                Pos2::new(c.x - r * 0.35, c.y - r * 0.52),
                Pos2::new(c.x + r * 0.55, c.y),
                Pos2::new(c.x - r * 0.35, c.y + r * 0.52),
            ];
            painter.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        SiliconeIcon::Folder => {
            painter.rect_stroke(
                Rect::from_center_size(Pos2::new(c.x, c.y + r * 0.1), Vec2::new(size * 0.84, size * 0.62)),
                CornerRadius::same(2),
                thin,
                StrokeKind::Middle,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.76, c.y - r * 0.36), Pos2::new(c.x - r * 0.12, c.y - r * 0.36)],
                s,
            );
        }
        SiliconeIcon::Open => {
            painter.rect_stroke(
                Rect::from_center_size(Pos2::new(c.x - r * 0.08, c.y + r * 0.08), Vec2::splat(size * 0.66)),
                CornerRadius::same(2),
                thin,
                StrokeKind::Middle,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.1, c.y + r * 0.1), Pos2::new(c.x + r * 0.68, c.y - r * 0.68)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.18, c.y - r * 0.68), Pos2::new(c.x + r * 0.68, c.y - r * 0.68)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.68, c.y - r * 0.68), Pos2::new(c.x + r * 0.68, c.y - r * 0.18)],
                s,
            );
        }
        SiliconeIcon::Remove => {
            painter.line_segment(
                [Pos2::new(c.x - r * 0.52, c.y - r * 0.52), Pos2::new(c.x + r * 0.52, c.y + r * 0.52)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.52, c.y - r * 0.52), Pos2::new(c.x - r * 0.52, c.y + r * 0.52)],
                s,
            );
        }
        SiliconeIcon::Trash => {
            painter.line_segment(
                [Pos2::new(c.x - r * 0.65, c.y - r * 0.4), Pos2::new(c.x + r * 0.65, c.y - r * 0.4)],
                s,
            );
            painter.rect_stroke(
                Rect::from_center_size(Pos2::new(c.x, c.y + r * 0.18), Vec2::new(size * 0.56, size * 0.56)),
                CornerRadius::same(2),
                thin,
                StrokeKind::Middle,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.22, c.y - r * 0.66), Pos2::new(c.x + r * 0.22, c.y - r * 0.66)],
                thin,
            );
        }
        SiliconeIcon::Search => {
            let lens = Pos2::new(c.x - r * 0.14, c.y - r * 0.14);
            painter.circle_stroke(lens, r * 0.5, thin);
            painter.line_segment(
                [Pos2::new(c.x + r * 0.22, c.y + r * 0.22), Pos2::new(c.x + r * 0.68, c.y + r * 0.68)],
                s,
            );
        }
        SiliconeIcon::CollapseLeft => {
            painter.line_segment(
                [Pos2::new(c.x + r * 0.3, c.y - r * 0.5), Pos2::new(c.x - r * 0.3, c.y)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.3, c.y), Pos2::new(c.x + r * 0.3, c.y + r * 0.5)],
                s,
            );
        }
        SiliconeIcon::ExpandRight => {
            painter.line_segment(
                [Pos2::new(c.x - r * 0.3, c.y - r * 0.5), Pos2::new(c.x + r * 0.3, c.y)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.3, c.y), Pos2::new(c.x - r * 0.3, c.y + r * 0.5)],
                s,
            );
        }
        SiliconeIcon::FileGeneric | SiliconeIcon::FileDoc | SiliconeIcon::FileApp => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(size * 0.66, size * 0.84)),
                CornerRadius::same(2),
                thin,
                StrokeKind::Middle,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.3, c.y - r * 0.15), Pos2::new(c.x + r * 0.3, c.y - r * 0.15)],
                thin,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.3, c.y + r * 0.22), Pos2::new(c.x + r * 0.3, c.y + r * 0.22)],
                thin,
            );
        }
        SiliconeIcon::FileAudio => {
            painter.circle_filled(Pos2::new(c.x - r * 0.26, c.y + r * 0.38), r * 0.22, color);
            painter.circle_filled(Pos2::new(c.x + r * 0.34, c.y + r * 0.25), r * 0.22, color);
            painter.line_segment(
                [Pos2::new(c.x - r * 0.08, c.y + r * 0.38), Pos2::new(c.x - r * 0.08, c.y - r * 0.46)],
                thin,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.52, c.y + r * 0.25), Pos2::new(c.x + r * 0.52, c.y - r * 0.58)],
                thin,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.08, c.y - r * 0.46), Pos2::new(c.x + r * 0.52, c.y - r * 0.58)],
                s,
            );
        }
        SiliconeIcon::Update => {
            painter.circle_stroke(c, r * 0.72, thin);
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.35), Pos2::new(c.x, c.y + r * 0.35)], s);
            painter.line_segment(
                [Pos2::new(c.x - r * 0.28, c.y - r * 0.08), Pos2::new(c.x, c.y - r * 0.38)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.28, c.y - r * 0.08), Pos2::new(c.x, c.y - r * 0.38)],
                s,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silicone_palette_adapts_to_all_seven_presets_with_legible_contrast() {
        let presets = ThemeConfig::presets();
        assert_eq!(presets.len(), 7);
        for theme in &presets {
            let pal = SiliconePalette::from_theme(theme);
            assert!(
                contrast_ratio(pal.text_primary, pal.bg) >= 4.5,
                "primary text contrast too low on bg for {}",
                theme.name
            );
            assert!(
                contrast_ratio(pal.text_primary, pal.surface) >= 4.0,
                "primary text contrast too low on surface for {}",
                theme.name
            );
            assert!(
                contrast_ratio(pal.contrast_ink(pal.accent), pal.accent) >= 4.5,
                "accent button ink contrast too low for {}",
                theme.name
            );
            assert_ne!(pal.bg, Color32::BLACK);
            assert_ne!(pal.bg, Color32::WHITE);
        }

        let mint = SiliconePalette::from_theme(&ThemeConfig::mint_clay());
        assert_eq!(mint.bg, Color32::from_rgb(238, 234, 226));
        assert_eq!(mint.surface, Color32::from_rgb(249, 246, 240));
        assert_eq!(mint.accent, Color32::from_rgb(158, 228, 200));
        assert_eq!(mint.warning, Color32::from_rgb(246, 226, 153));
        assert_eq!(mint.danger, Color32::from_rgb(243, 166, 166));
    }

    #[test]
    fn silicone_widgets_render_cleanly_across_themes() {
        for theme in ThemeConfig::presets() {
            let pal = SiliconePalette::from_theme(&theme);
            let ctx = egui::Context::default();
            let mut flag = true;
            let mut slider_val = 4u32;
            let mut text = String::from("test");
            let mut multi = String::from("https://example.com");
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = silicone_pill_button(ui, &pal, "+ URL", Some(SiliconeIcon::Link), true, None);
                let _ = silicone_small_pill_button(ui, &pal, "Copiar");
                let _ = silicone_icon_button(
                    ui,
                    &pal,
                    SiliconeIcon::Trash,
                    28.0,
                    false,
                    Some(pal.danger),
                    "Excluir",
                );
                let _ = silicone_segmented_tab(ui, &pal, "Todas", true);
                let _ = silicone_switch(ui, &pal, &mut flag, "Ativo");
                let _ = silicone_checkbox(ui, &pal, &mut flag);
                let _ = silicone_slider(ui, &pal, &mut slider_val, 1..=12, "Conexões", "");
                let _ = silicone_text_input(ui, "t_in", &pal, &mut text, "Buscar...", 180.0, false, true);
                let _ = silicone_text_input_multiline(ui, "t_multi", &pal, &mut multi, "", 3, 220.0, false);
                let _ = silicone_dropdown(ui, "t_dd", &theme, "Mint Clay", 140.0, |ui| {
                    let _ = silicone_dropdown_item(ui, &pal, "Mint Clay", true);
                });
                let _ = silicone_alert_pill(ui, &pal, SiliconeAlertKind::Success, "OK");
                let _ = silicone_alert_pill(ui, &pal, SiliconeAlertKind::Warning, "Aviso");
                let _ = silicone_alert_pill(ui, &pal, SiliconeAlertKind::Error, "Erro");
                silicone_progress_bar(ui, &pal, 0.65, pal.accent, 8.0);
                silicone_mini_traffic_pill(ui, &pal, 128_000, 12_000, &[]);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn silicone_text_input_does_not_overlap_following_button() {
        let theme = ThemeConfig::mint_clay();
        let pal = SiliconePalette::from_theme(&theme);
        let ctx = egui::Context::default();
        let mut text = String::from("D:\\Users\\Downloads");
        let mut input_rect = Rect::NOTHING;
        let mut btn_rect = Rect::NOTHING;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                input_rect = silicone_text_input(
                    ui,
                    "overlap_test_in",
                    &pal,
                    &mut text,
                    "",
                    220.0,
                    false,
                    false,
                )
                .rect;
                btn_rect = silicone_pill_button(ui, &pal, "Escolher Pasta", None, false, None).rect;
            });
        });
        out.textures_delta.clear();
        assert!(
            btn_rect.min.x >= input_rect.max.x + 12.0,
            "following button {:?} overlapped silicone_text_input {:?}",
            btn_rect,
            input_rect
        );
    }
}
