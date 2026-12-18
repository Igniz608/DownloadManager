use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Margin, Painter, Pos2, Rect, Response,
    ScrollArea, Sense, Shadow, Stroke, StrokeKind, Ui, Vec2,
};
use vortex_core::manager::SpeedSample;
use vortex_core::model::{ThemeConfig, UiStyle};

use crate::format::format_speed;
use crate::glass::WindowControlKind;
use crate::theme::to_c32;

/// Dynamic matte-elastomer color tokens derived from the active `ThemeConfig`.
/// Preserves the exact styleguide palettes for `mint_clay` and `porcelain_mint`;
/// for all other themes, softens colors into comfortable creamy matte tones.
#[derive(Debug, Clone, Copy)]
pub struct SiliconePalette {
    pub dark_mode: bool,
    pub v2: bool,
    pub bg: Color32,
    pub bg_sidebar: Color32,
    pub surface: Color32,
    pub surface_elevated: Color32,
    pub recessed: Color32,
    pub accent: Color32,
    pub accent_ink: Color32,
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
    pub focus_glow: Color32,
    pub bezel: Color32,
    pub tab_track: Color32,
    pub highlight_top: Color32,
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
    ArrowUp,
    ArrowDown,
    Bug,
    Extract,
    Key,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiliconeAlertKind {
    Success,
    Warning,
    Error,
}

impl SiliconePalette {
    pub fn from_theme(theme: &ThemeConfig) -> Self {
        Self::from_theme_and_style(theme, UiStyle::SoftSilicone)
    }

    pub fn from_theme_and_style(theme: &ThemeConfig, style: UiStyle) -> Self {
        let dark = theme.dark_mode;
        let v2 = style == UiStyle::SoftSilicone2;
        let is_mint_clay = theme.preset_id == "mint_clay";
        let is_porcelain_mint = theme.preset_id == "porcelain_mint";
        let is_cappuccino_crema = theme.preset_id == "cappuccino_crema";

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
        } else if is_porcelain_mint {
            (
                Color32::from_rgb(230, 227, 220), // #E6E3DC porcelain stone canvas
                Color32::from_rgb(221, 217, 208), // #DDD9D0 warm clay sidebar
                Color32::from_rgb(236, 234, 228), // #ECEAE4 porcelain surface
                Color32::from_rgb(242, 240, 234), // #F2F0EA elevated porcelain
                Color32::from_rgb(216, 212, 204), // #D8D4CC debossed stone
                Color32::from_rgb(180, 224, 201), // #B4E0C9 soft mint accent
                Color32::from_rgb(175, 217, 195), // #AFD9C3 mint success
                Color32::from_rgb(228, 208, 148), // #E4D094 cream yellow warning
                Color32::from_rgb(223, 145, 141), // #DF918D coral danger
                Color32::from_rgb(62, 59, 55),    // #3E3B37 warm charcoal ink
                Color32::from_rgb(107, 104, 98),  // #6B6862 secondary ink
                Color32::from_rgb(134, 130, 123), // #86827B muted ink
            )
        } else if is_cappuccino_crema {
            (
                Color32::from_rgb(239, 227, 208), // #EFE3D0 warm crema canvas
                Color32::from_rgb(228, 211, 186), // #E4D3BA latte sidebar
                Color32::from_rgb(247, 239, 226), // #F7EFE2 cappuccino foam surface
                Color32::from_rgb(251, 245, 235), // #FBF5EB elevated crema
                Color32::from_rgb(223, 205, 180), // #DFCDB4 recessed coffee stone
                Color32::from_rgb(216, 168, 114), // #D8A872 caramel accent
                Color32::from_rgb(159, 196, 162), // #9FC4A2 sage success
                Color32::from_rgb(242, 214, 174), // #F2D6AE Pantone 12-0714 TCX Cornhusk
                Color32::from_rgb(217, 140, 122), // #D98C7A terracotta danger
                Color32::from_rgb(54, 38, 27),    // #36261B espresso primary ink
                Color32::from_rgb(95, 72, 54),    // #5F4836 roasted coffee secondary ink
                Color32::from_rgb(122, 96, 76),   // #7A604C muted cocoa ink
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
        } else if is_cappuccino_crema {
            Color32::from_rgba_unmultiplied(68, 46, 28, 16)
        } else if v2 {
            Color32::from_rgba_unmultiplied(58, 54, 48, 16)
        } else {
            Color32::from_rgba_unmultiplied(24, 30, 28, 13)
        };
        let outer_shadow_mid = if dark {
            Color32::from_rgba_unmultiplied(0, 0, 0, 56)
        } else if is_cappuccino_crema {
            Color32::from_rgba_unmultiplied(68, 46, 28, 26)
        } else if v2 {
            Color32::from_rgba_unmultiplied(58, 54, 48, 26)
        } else {
            Color32::from_rgba_unmultiplied(24, 30, 28, 20)
        };
        let outer_shadow_near = if dark {
            Color32::from_rgba_unmultiplied(0, 0, 0, 76)
        } else if is_cappuccino_crema {
            Color32::from_rgba_unmultiplied(68, 46, 28, 38)
        } else if v2 {
            Color32::from_rgba_unmultiplied(58, 54, 48, 38)
        } else {
            Color32::from_rgba_unmultiplied(24, 30, 28, 27)
        };
        let focus_ring = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 155);
        let focus_glow = if is_cappuccino_crema {
            Color32::from_rgb(242, 214, 174) // #F2D6AE
        } else if is_porcelain_mint {
            Color32::from_rgb(207, 253, 230) // #CFFDE6
        } else {
            mix(accent, Color32::WHITE, if dark { 0.28 } else { 0.48 })
        };
        let bezel = if is_cappuccino_crema {
            Color32::from_rgb(214, 194, 168) // #D6C2A8
        } else if is_porcelain_mint {
            Color32::from_rgb(202, 199, 192) // #CAC7C0
        } else if dark {
            mix(bg, Color32::BLACK, 0.14)
        } else {
            mix(bg, surface, 0.35)
        };
        let tab_track = if is_cappuccino_crema {
            Color32::from_rgb(168, 144, 120) // #A89078
        } else if is_porcelain_mint {
            Color32::from_rgb(158, 154, 147) // #9E9A93
        } else if dark {
            mix(bg, Color32::BLACK, 0.36)
        } else {
            mix(bg, Color32::BLACK, 0.24)
        };
        let highlight_top = if dark {
            Color32::from_rgba_unmultiplied(255, 255, 255, 28)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 180)
        };
        let accent_ink = ensure_readable_on(accent, surface, 4.8);

        Self {
            dark_mode: dark,
            v2,
            bg,
            bg_sidebar,
            surface,
            surface_elevated,
            recessed,
            accent,
            accent_ink,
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
            focus_glow,
            bezel,
            tab_track,
            highlight_top,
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

/// Blends `fg` progressively toward a readable ink (`dark_ink` or `light_ink`) until
/// `contrast_ratio(result, bg) >= min_ratio`, preserving hue for pastel accents on light surfaces.
pub fn ensure_readable_on(fg: Color32, bg: Color32, min_ratio: f32) -> Color32 {
    if contrast_ratio(fg, bg) >= min_ratio {
        return fg;
    }
    let dark_ink = Color32::from_rgb(38, 35, 32);
    let light_ink = Color32::from_rgb(245, 247, 250);
    let target = if contrast_ratio(dark_ink, bg) >= contrast_ratio(light_ink, bg) {
        dark_ink
    } else {
        light_ink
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
        if pal.v2 {
            painter.add(
                Shadow {
                    offset: [-2, 4],
                    blur: 8,
                    spread: 0,
                    color: pal.outer_shadow,
                }
                .as_shape(rect, cr),
            );
            let rim_dark = mix(
                pal.bezel,
                Color32::BLACK,
                if pal.dark_mode { 0.24 } else { 0.10 },
            );
            painter.rect_filled(rect, cr, rim_dark);
            let top_face = Rect::from_min_max(
                rect.min,
                Pos2::new(rect.max.x, (rect.max.y - 2.0).max(rect.min.y + 4.0)),
            );
            painter.rect_filled(top_face, cr, pal.bezel);
            return;
        }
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

    if pal.v2 {
        if !pressed {
            let (near_off, near_blur, mid_off, mid_blur, far_off, far_blur) = if hovered {
                ([-1, 3], 4, [-3, 6], 10, [-6, 10], 16)
            } else {
                ([-1, 2], 3, [-3, 5], 8, [-5, 8], 14)
            };
            painter.add(
                Shadow {
                    offset: far_off,
                    blur: far_blur,
                    spread: 0,
                    color: pal.outer_shadow,
                }
                .as_shape(draw_rect, cr),
            );
            painter.add(
                Shadow {
                    offset: mid_off,
                    blur: mid_blur,
                    spread: 0,
                    color: pal.outer_shadow_mid,
                }
                .as_shape(draw_rect, cr),
            );
            painter.add(
                Shadow {
                    offset: near_off,
                    blur: near_blur,
                    spread: 0,
                    color: pal.outer_shadow_near,
                }
                .as_shape(draw_rect, cr),
            );

            if hovered {
                let hover_glow = Color32::from_rgba_unmultiplied(
                    pal.focus_glow.r(),
                    pal.focus_glow.g(),
                    pal.focus_glow.b(),
                    135,
                );
                painter.add(
                    Shadow {
                        offset: [0, 0],
                        blur: 8,
                        spread: 1,
                        color: hover_glow,
                    }
                    .as_shape(draw_rect, cr),
                );
                painter.rect_stroke(
                    draw_rect,
                    cr,
                    Stroke::new(1.2, hover_glow),
                    StrokeKind::Outside,
                );
            }

            // 3D physical extrusion: bottom-left darker wall + offset top face + top-right highlight
            let rim_dark = mix(
                base_fill,
                Color32::BLACK,
                if pal.dark_mode { 0.30 } else { 0.14 },
            );
            painter.rect_filled(draw_rect, cr, rim_dark);

            let fill = if hovered {
                mix(base_fill, Color32::WHITE, if pal.dark_mode { 0.05 } else { 0.07 })
            } else {
                base_fill
            };
            let face_rect = Rect::from_min_max(
                Pos2::new(
                    (draw_rect.min.x + 1.2).min(draw_rect.max.x - 4.0),
                    draw_rect.min.y,
                ),
                Pos2::new(
                    draw_rect.max.x,
                    (draw_rect.max.y - 2.8).max(draw_rect.min.y + 4.0),
                ),
            );
            painter.rect_filled(face_rect, cr, fill);
            painter.rect_stroke(
                face_rect.shrink(0.5),
                cr,
                Stroke::new(1.0, pal.highlight_top),
                StrokeKind::Inside,
            );
        } else {
            let top_shade = mix(
                base_fill,
                Color32::BLACK,
                if pal.dark_mode { 0.30 } else { 0.15 },
            );
            painter.rect_filled(draw_rect, cr, top_shade);
            let fill = mix(base_fill, Color32::BLACK, if pal.dark_mode { 0.08 } else { 0.05 });
            let face_rect = Rect::from_min_max(
                Pos2::new(draw_rect.min.x, (draw_rect.min.y + 2.0).min(draw_rect.max.y)),
                Pos2::new(
                    (draw_rect.max.x - 1.0).max(draw_rect.min.x + 2.0),
                    draw_rect.max.y,
                ),
            );
            painter.rect_filled(face_rect, cr, fill);
        }

        if focused {
            painter.add(
                Shadow {
                    offset: [0, 0],
                    blur: 7,
                    spread: 1,
                    color: pal.focus_glow,
                }
                .as_shape(draw_rect, cr),
            );
            painter.rect_stroke(
                draw_rect.expand(1.0),
                cr,
                Stroke::new(2.0, pal.focus_glow),
                StrokeKind::Outside,
            );
        }
        return;
    }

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
    silicone_card_frame_for_style(theme, UiStyle::SoftSilicone, margin)
}

pub fn silicone_card_frame_for_style(
    theme: &ThemeConfig,
    style: UiStyle,
    margin: Margin,
) -> Frame {
    let pal = SiliconePalette::from_theme_and_style(theme, style);
    if pal.v2 {
        Frame::new()
            .fill(pal.surface)
            .stroke(Stroke::new(1.0, pal.highlight_top))
            .corner_radius(CornerRadius::same(18))
            .shadow(Shadow {
                offset: [-4, 8],
                blur: 18,
                spread: 0,
                color: pal.outer_shadow_mid,
            })
            .inner_margin(margin)
    } else {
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
}

pub fn silicone_panel_frame(theme: &ThemeConfig, margin: Margin) -> Frame {
    silicone_panel_frame_for_style(theme, UiStyle::SoftSilicone, margin)
}

pub fn silicone_panel_frame_for_style(
    theme: &ThemeConfig,
    style: UiStyle,
    margin: Margin,
) -> Frame {
    let pal = SiliconePalette::from_theme_and_style(theme, style);
    if pal.v2 {
        Frame::new()
            .fill(pal.surface_elevated)
            .stroke(Stroke::new(1.0, pal.highlight_top))
            .corner_radius(CornerRadius::same(16))
            .shadow(Shadow {
                offset: [-5, 10],
                blur: 22,
                spread: 0,
                color: pal.outer_shadow_mid,
            })
            .inner_margin(margin)
    } else {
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
}

pub fn silicone_tabs_tray_frame(pal: &SiliconePalette) -> Frame {
    if pal.v2 {
        Frame::new()
            .fill(pal.tab_track)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(16))
            .shadow(Shadow {
                offset: [-3, 5],
                blur: 10,
                spread: 0,
                color: pal.outer_shadow_mid,
            })
            .inner_margin(Margin::symmetric(5, 3))
    } else {
        Frame::new()
            .fill(pal.recessed)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::symmetric(5, 3))
    }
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
    let enabled = ui.is_enabled();
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = enabled && response.hovered();
        let pressed = enabled && response.is_pointer_button_down_on();
        let focused = enabled && response.has_focus();
        let cr = CornerRadius::same((size * 0.5).round() as u8);
        let fill = if !enabled {
            pal.recessed
        } else if let Some(bg) = tint_bg {
            bg
        } else if active {
            pal.accent
        } else {
            pal.surface
        };
        let ink = if !enabled {
            pal.text_muted
        } else if active || tint_bg.is_some() {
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
        paint_icon(
            ui.painter(),
            Pos2::new(rect.center().x, rect.center().y + y_shift),
            size * 0.46,
            icon,
            ink,
        );
    }
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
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
                let hover_fill = if pal.v2 {
                    mix(pal.tab_track, pal.surface, 0.25)
                } else {
                    mix(pal.recessed, pal.surface, 0.55)
                };
                ui.painter().rect_filled(rect.shrink(1.5), cr, hover_fill);
            }
            let text_color = if pal.v2 {
                let base_ink = pal.contrast_ink(pal.tab_track);
                if hovered {
                    base_ink
                } else {
                    mix(base_ink, pal.tab_track, 0.10)
                }
            } else if hovered {
                pal.text_primary
            } else {
                pal.text_secondary
            };
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                label,
                font,
                text_color,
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

    let knob_d = 20.0;
    let pill_w = (val_galley.size().x + 14.0).max(38.0);
    let label_w = label_galley.as_ref().map_or(0.0, |g| g.size().x + 8.0);
    let rail_w = (ui.available_width() - pill_w - label_w - 24.0).clamp(64.0, 180.0);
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
    let avail = ui.available_width().max(80.0);
    let target_w = if width.is_finite() {
        width.min(avail)
    } else {
        avail
    };
    let h = 32.0;
    let edit_id = ui.make_persistent_id(id_salt);
    let was_focused = ui.ctx().memory(|m| m.has_focus(edit_id));
    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(target_w, h), Sense::hover());

    if ui.is_rect_visible(outer_rect) {
        if pal.v2 {
            ui.painter().add(
                Shadow {
                    offset: [-3, 5],
                    blur: 10,
                    spread: 0,
                    color: pal.outer_shadow_mid,
                }
                .as_shape(outer_rect, CornerRadius::same(16)),
            );
            ui.painter()
                .rect_filled(outer_rect, CornerRadius::same(16), pal.bezel);
            ui.painter().rect_stroke(
                outer_rect.shrink(0.5),
                CornerRadius::same(16),
                Stroke::new(1.0, pal.highlight_top),
                StrokeKind::Inside,
            );

            let well_rect = outer_rect.shrink(3.5);
            let well_cr = CornerRadius::same(13);
            let inner_shade = mix(
                pal.bezel,
                Color32::BLACK,
                if pal.dark_mode { 0.28 } else { 0.14 },
            );
            ui.painter().rect_filled(well_rect, well_cr, inner_shade);
            let well_face = Rect::from_min_max(
                Pos2::new(well_rect.min.x, (well_rect.min.y + 1.5).min(well_rect.max.y)),
                Pos2::new(
                    (well_rect.max.x - 1.0).max(well_rect.min.x + 4.0),
                    well_rect.max.y,
                ),
            );
            ui.painter()
                .rect_filled(well_face, well_cr, mix(pal.surface, pal.bg, 0.25));

            let glow_alpha = if was_focused { 210 } else { 110 };
            let glow_col = Color32::from_rgba_unmultiplied(
                pal.focus_glow.r(),
                pal.focus_glow.g(),
                pal.focus_glow.b(),
                glow_alpha,
            );
            ui.painter().rect_stroke(
                well_rect,
                well_cr,
                Stroke::new(1.5, glow_col),
                StrokeKind::Inside,
            );

            if show_search_icon {
                paint_icon(
                    ui.painter(),
                    Pos2::new(outer_rect.max.x - 16.0, outer_rect.center().y),
                    13.0,
                    SiliconeIcon::Search,
                    pal.text_muted,
                );
            }
        } else {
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
    }

    let (left_pad, right_pad) = if pal.v2 {
        (16.0, if show_search_icon { 34.0 } else { 16.0 })
    } else {
        (if show_search_icon { 32.0 } else { 14.0 }, 14.0)
    };
    let right_limit = (outer_rect.max.x - right_pad).max(outer_rect.min.x + left_pad + 20.0);
    let inner_rect = Rect::from_min_max(
        Pos2::new(outer_rect.min.x + left_pad, outer_rect.min.y + 1.0),
        Pos2::new(right_limit, outer_rect.max.y),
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
    let avail = ui.available_width().max(80.0);
    let target_w = if width.is_finite() {
        width.min(avail)
    } else {
        avail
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

    let left_pad = 14.0;
    let right_pad = 14.0;
    let right_limit = (outer_rect.max.x - right_pad).max(outer_rect.min.x + left_pad + 20.0);
    let inner_rect = Rect::from_min_max(
        Pos2::new(outer_rect.min.x + left_pad, outer_rect.min.y + 10.0),
        Pos2::new(right_limit, outer_rect.max.y - 10.0),
    );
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
    let ui_style = crate::glass::active_ui_style(ui.ctx());
    let pal = SiliconePalette::from_theme_and_style(theme, ui_style);
    let font = FontId::proportional(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(selected_text.to_owned(), font.clone(), pal.text_primary);
    let avail = ui.available_width().max(84.0);
    let desired_w = (galley.size().x + 40.0).max(width).max(96.0).min(avail);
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
        let text_clip = Rect::from_min_max(
            Pos2::new(rect.min.x + 10.0, rect.min.y),
            Pos2::new((rect.max.x - 24.0).max(rect.min.x + 18.0), rect.max.y),
        );
        ui.painter().with_clip_rect(text_clip).text(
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
    let cached_w = ui
        .data(|d| d.get_temp::<f32>(popup_id))
        .unwrap_or(desired_w)
        .max(desired_w)
        .clamp(176.0, 440.0);
    egui::Popup::menu(&resp)
        .id(popup_id)
        .frame(silicone_panel_frame_for_style(
            theme,
            ui_style,
            Margin::same(8),
        ))
        .gap(6.0)
        .width(cached_w)
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let scroll_res = ScrollArea::both()
                .max_height(260.0)
                .max_width(424.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    let res = add_contents(ui);
                    ui.add_space(10.0);
                    let measured = ui.min_rect().width().clamp(176.0, 440.0);
                    (res, measured)
                });
            let (res, measured) = scroll_res.inner;
            if (measured - cached_w).abs() > 1.0 {
                ui.data_mut(|d| d.insert_temp(popup_id, measured));
                ui.ctx().request_repaint();
            }
            res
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
    let font = FontId::proportional(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), pal.text_primary);
    let text_w = galley.size().x + 26.0;
    let w = ui.available_width().max(text_w).max(120.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let cr = CornerRadius::same(14);
        let text_clip = Rect::from_min_max(
            Pos2::new(rect.min.x + 8.0, rect.min.y),
            Pos2::new((rect.max.x - 8.0).max(rect.min.x + 12.0), rect.max.y),
        );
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
            ui.painter().with_clip_rect(text_clip).text(
                Pos2::new(rect.min.x + 12.0, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                font,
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
            ui.painter().with_clip_rect(text_clip).text(
                Pos2::new(rect.min.x + 12.0, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                font,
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
                if pal.v2 {
                    paint_icon(ui.painter(), ic_pos, 13.0, SiliconeIcon::Completed, ink);
                } else {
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

/// Renders an 8px debossed silicone progress track with a creamy filled capsule
/// using an explicit track width.
pub fn silicone_progress_bar_width(
    ui: &mut Ui,
    pal: &SiliconePalette,
    fraction: f32,
    fill_color: Color32,
    width: f32,
    height: f32,
) {
    let frac = fraction.clamp(0.0, 1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(24.0), height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let cr = CornerRadius::same((height * 0.5).ceil() as u8);
    if pal.v2 {
        ui.painter().add(
            Shadow {
                offset: [-1, 2],
                blur: 4,
                spread: 0,
                color: pal.outer_shadow,
            }
            .as_shape(rect, cr),
        );
    }
    paint_silicone_cavity(ui.painter(), rect, cr, pal, None, false);

    if frac > 0.005 {
        let inner = rect.shrink(1.5);
        let fill_w = (inner.width() * frac).max(inner.height());
        let fill_rect =
            Rect::from_min_size(inner.min, Vec2::new(fill_w.min(inner.width()), inner.height()));
        let fill_cr = shrink_corner_radius(cr, 1);
        let fill = if pal.dark_mode {
            mix(fill_color, pal.surface_elevated, 0.08)
        } else {
            mix(fill_color, pal.text_primary, 0.22)
        };
        ui.painter().rect_filled(fill_rect, fill_cr, fill);
        if pal.v2 && fill_rect.height() >= 3.0 && fill_rect.width() >= 3.0 {
            ui.painter().rect_stroke(
                fill_rect.shrink(0.5),
                fill_cr,
                Stroke::new(0.8, pal.highlight_top),
                StrokeKind::Inside,
            );
        }
    }
}

/// Renders an 8px debossed silicone progress track with a creamy filled capsule.
pub fn silicone_progress_bar(
    ui: &mut Ui,
    pal: &SiliconePalette,
    fraction: f32,
    fill_color: Color32,
    height: f32,
) {
    let w = ui.available_width().max(60.0);
    silicone_progress_bar_width(ui, pal, fraction, fill_color, w, height);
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

    let slot_ref_w = ui
        .painter()
        .layout_no_wrap("999.9 MB/s".to_owned(), font.clone(), pal.text_primary)
        .size()
        .x;
    let dl_w = dl_galley.size().x.max(slot_ref_w);
    let ul_w = ul_galley.size().x.max(slot_ref_w);

    let spark_w = 46.0;
    let total_w = 10.0 + spark_w + 10.0 + 12.0 + dl_w + 10.0 + 12.0 + ul_w + 12.0;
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
        x += dl_w + 10.0;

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

/// Registers the embedded Lucide icon font in `egui::FontFamily::Proportional`.
pub fn register_icon_font(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "lucide".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/lucide.ttf"
        ))),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .push("lucide".to_owned());
    ctx.set_fonts(fonts);
}

const fn lucide_glyph(icon: SiliconeIcon) -> &'static str {
    match icon {
        SiliconeIcon::All => "\u{E0FF}",           // layout-grid
        SiliconeIcon::Active | SiliconeIcon::DownloadArrow => "\u{E0B2}", // download
        SiliconeIcon::Completed => "\u{E226}",     // circle-check
        SiliconeIcon::MultiPart => "\u{E529}",     // layers
        SiliconeIcon::Media => "\u{E29B}",         // clapperboard
        SiliconeIcon::Torrent => "\u{E2B5}",       // magnet
        SiliconeIcon::Grabber => "\u{E102}",       // link
        SiliconeIcon::Plugins => "\u{E37F}",       // plug
        SiliconeIcon::Browser => "\u{E0E8}",       // globe
        SiliconeIcon::Theme => "\u{E1DD}",         // palette
        SiliconeIcon::Settings => "\u{E154}",      // settings
        SiliconeIcon::Compress => "\u{E220}",      // shrink
        SiliconeIcon::Pause => "\u{E12E}",         // pause
        SiliconeIcon::Play => "\u{E13C}",          // play
        SiliconeIcon::Folder => "\u{E247}",        // folder-open
        SiliconeIcon::Open => "\u{E0B9}",          // external-link
        SiliconeIcon::Remove => "\u{E1B2}",        // x
        SiliconeIcon::Trash => "\u{E18E}",         // trash-2
        SiliconeIcon::Search => "\u{E151}",        // search
        SiliconeIcon::UploadArrow => "\u{E04A}",   // arrow-up
        SiliconeIcon::CollapseLeft => "\u{E06E}",  // chevron-left
        SiliconeIcon::ExpandRight => "\u{E06F}",   // chevron-right
        SiliconeIcon::FileGeneric => "\u{E0C0}",   // file
        SiliconeIcon::FileVideo => "\u{E321}",     // file-video
        SiliconeIcon::FileAudio => "\u{E31A}",     // file-audio
        SiliconeIcon::FileArchive => "\u{E30D}",   // file-archive
        SiliconeIcon::FileApp => "\u{E426}",       // app-window
        SiliconeIcon::FileDoc => "\u{E0CC}",       // file-text
        SiliconeIcon::Update => "\u{E07B}",        // circle-arrow-up
        SiliconeIcon::ArrowUp => "\u{E04A}",       // arrow-up
        SiliconeIcon::ArrowDown => "\u{E042}",     // arrow-down
        SiliconeIcon::Bug => "\u{E20C}",           // bug
        SiliconeIcon::Extract => "\u{E2CD}",       // archive-restore
        SiliconeIcon::Key => "\u{E4A3}",           // key-round
    }
}

/// Renders a Lucide icon glyph centered at `c` with soft rounded geometry.
pub fn paint_icon(painter: &Painter, c: Pos2, size: f32, icon: SiliconeIcon, color: Color32) {
    let font_size = (size * 1.15).clamp(11.0, 26.0);
    let pos = Pos2::new(c.x.round(), c.y.round());
    painter.text(
        pos,
        Align2::CENTER_CENTER,
        lucide_glyph(icon),
        FontId::proportional(font_size),
        color,
    );
}

/// Paints a subtle warm coffee-bean / paper grain texture over `rect` for `cappuccino_crema`.
pub fn paint_theme_texture(
    ctx: &egui::Context,
    painter: &Painter,
    rect: Rect,
    theme: &ThemeConfig,
) {
    if theme.preset_id != "cappuccino_crema" || rect.width() <= 1.0 || rect.height() <= 1.0 {
        return;
    }

    let id = egui::Id::NULL.with("cappuccino_crema_grain_tex");
    let tex = if let Some(cached) = ctx.data_mut(|d| d.get_temp::<egui::TextureHandle>(id)) {
        cached
    } else {
        const SIZE: usize = 128;
        let hash2d = |x: usize, y: usize| -> u32 {
            let mut h = (x as u32).wrapping_mul(374_761_393)
                ^ (y as u32).wrapping_mul(668_265_263);
            h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
            h ^ (h >> 16)
        };
        let mut pixels = Vec::with_capacity(SIZE * SIZE);
        for y in 0..SIZE {
            for x in 0..SIZE {
                let xm1 = (x + SIZE - 1) % SIZE;
                let xp1 = (x + 1) % SIZE;
                let ym1 = (y + SIZE - 1) % SIZE;
                let yp1 = (y + 1) % SIZE;
                let weighted = (hash2d(x, y) & 0xFF) * 2
                    + (hash2d(xm1, y) & 0xFF)
                    + (hash2d(xp1, y) & 0xFF)
                    + (hash2d(x, ym1) & 0xFF)
                    + (hash2d(x, yp1) & 0xFF);
                let norm = weighted as f32 / (6.0 * 255.0);
                let alpha = (3.0 + norm * 9.0).round().clamp(3.0, 12.0) as u8;
                pixels.push(Color32::from_rgba_unmultiplied(92, 62, 36, alpha));
            }
        }
        let img = egui::ColorImage::new([SIZE, SIZE], pixels);
        let handle = ctx.load_texture(
            "cappuccino_crema_grain",
            img,
            egui::TextureOptions {
                magnification: egui::TextureFilter::Linear,
                minification: egui::TextureFilter::Linear,
                wrap_mode: egui::TextureWrapMode::Repeat,
                ..Default::default()
            },
        );
        ctx.data_mut(|d| d.insert_temp(id, handle.clone()));
        handle
    };

    painter.image(
        tex.id(),
        rect,
        Rect::from_min_max(
            Pos2::ZERO,
            Pos2::new(rect.width() / 128.0, rect.height() / 128.0),
        ),
        Color32::WHITE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silicone_palette_adapts_to_all_seven_presets_with_legible_contrast() {
        let presets = ThemeConfig::presets();
        assert_eq!(presets.len(), 9);
        for theme in &presets {
            for style in [UiStyle::SoftSilicone, UiStyle::SoftSilicone2] {
                let pal = SiliconePalette::from_theme_and_style(theme, style);
                assert_eq!(pal.v2, style == UiStyle::SoftSilicone2);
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
                assert!(
                    contrast_ratio(pal.accent_ink, pal.surface) >= 4.5,
                    "accent_ink contrast too low on surface for {}",
                    theme.name
                );
                assert_ne!(pal.bg, Color32::BLACK);
                assert_ne!(pal.bg, Color32::WHITE);
            }
        }

        let mint = SiliconePalette::from_theme(&ThemeConfig::mint_clay());
        assert!(!mint.v2);
        assert_eq!(mint.bg, Color32::from_rgb(238, 234, 226));
        assert_eq!(mint.surface, Color32::from_rgb(249, 246, 240));
        assert_eq!(mint.accent, Color32::from_rgb(158, 228, 200));
        assert_eq!(mint.warning, Color32::from_rgb(246, 226, 153));
        assert_eq!(mint.danger, Color32::from_rgb(243, 166, 166));

        let porcelain = SiliconePalette::from_theme_and_style(
            &ThemeConfig::porcelain_mint(),
            UiStyle::SoftSilicone2,
        );
        assert!(porcelain.v2);
        assert_eq!(porcelain.bg, Color32::from_rgb(230, 227, 220));
        assert_eq!(porcelain.bg_sidebar, Color32::from_rgb(221, 217, 208));
        assert_eq!(porcelain.surface, Color32::from_rgb(236, 234, 228));
        assert_eq!(porcelain.surface_elevated, Color32::from_rgb(242, 240, 234));
        assert_eq!(porcelain.recessed, Color32::from_rgb(216, 212, 204));
        assert_eq!(porcelain.accent, Color32::from_rgb(180, 224, 201));
        assert_eq!(porcelain.success, Color32::from_rgb(175, 217, 195));
        assert_eq!(porcelain.warning, Color32::from_rgb(228, 208, 148));
        assert_eq!(porcelain.danger, Color32::from_rgb(223, 145, 141));
        assert_eq!(porcelain.text_primary, Color32::from_rgb(62, 59, 55));
        assert_eq!(porcelain.text_secondary, Color32::from_rgb(107, 104, 98));
        assert_eq!(porcelain.text_muted, Color32::from_rgb(134, 130, 123));
        assert_eq!(porcelain.focus_glow, Color32::from_rgb(207, 253, 230));
        assert_eq!(porcelain.bezel, Color32::from_rgb(202, 199, 192));
        assert_eq!(porcelain.tab_track, Color32::from_rgb(158, 154, 147));

        let cappuccino = SiliconePalette::from_theme_and_style(
            &ThemeConfig::cappuccino_crema(),
            UiStyle::SoftSilicone2,
        );
        assert!(cappuccino.v2);
        assert_eq!(cappuccino.bg, Color32::from_rgb(239, 227, 208));
        assert_eq!(cappuccino.bg_sidebar, Color32::from_rgb(228, 211, 186));
        assert_eq!(cappuccino.surface, Color32::from_rgb(247, 239, 226));
        assert_eq!(cappuccino.surface_elevated, Color32::from_rgb(251, 245, 235));
        assert_eq!(cappuccino.recessed, Color32::from_rgb(223, 205, 180));
        assert_eq!(cappuccino.accent, Color32::from_rgb(216, 168, 114));
        assert_eq!(cappuccino.success, Color32::from_rgb(159, 196, 162));
        assert_eq!(cappuccino.warning, Color32::from_rgb(242, 214, 174));
        assert_eq!(cappuccino.danger, Color32::from_rgb(217, 140, 122));
        assert_eq!(cappuccino.text_primary, Color32::from_rgb(54, 38, 27));
        assert_eq!(cappuccino.text_secondary, Color32::from_rgb(95, 72, 54));
        assert_eq!(cappuccino.text_muted, Color32::from_rgb(122, 96, 76));
        assert_eq!(cappuccino.bezel, Color32::from_rgb(214, 194, 168));
        assert_eq!(cappuccino.tab_track, Color32::from_rgb(168, 144, 120));
        assert_eq!(cappuccino.focus_glow, Color32::from_rgb(242, 214, 174));
        assert!(contrast_ratio(cappuccino.accent_ink, cappuccino.surface) >= 4.8);
    }

    #[test]
    fn silicone_widgets_render_cleanly_across_themes() {
        for theme in ThemeConfig::presets() {
            for style in [UiStyle::SoftSilicone, UiStyle::SoftSilicone2] {
                let pal = SiliconePalette::from_theme_and_style(&theme, style);
                let ctx = egui::Context::default();
                crate::glass::set_active_ui_style(&ctx, style);
                let mut flag = true;
                let mut slider_val = 4u32;
                let mut text = String::from("test");
                let mut multi = String::from("https://example.com");
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    silicone_card_frame_for_style(&theme, style, Margin::same(8))
                        .show(ui, |ui| {
                            let _ = silicone_pill_button(
                                ui,
                                &pal,
                                "+ URL",
                                Some(SiliconeIcon::Grabber),
                                true,
                                None,
                            );
                            let _ = silicone_small_pill_button(ui, &pal, "Copiar");
                            let _ = ui.add_enabled_ui(false, |ui| {
                                silicone_pill_button(ui, &pal, "Disabled", None, false, None)
                            });
                            let _ = silicone_icon_button(
                                ui,
                                &pal,
                                SiliconeIcon::Trash,
                                28.0,
                                false,
                                Some(pal.danger),
                                "Excluir",
                            );
                            silicone_tabs_tray_frame(&pal).show(ui, |ui| {
                                let _ = silicone_segmented_tab(ui, &pal, "Todas", true);
                                let _ = silicone_segmented_tab(ui, &pal, "Vídeos", false);
                            });
                            let _ = silicone_switch(ui, &pal, &mut flag, "Ativo");
                            let _ = silicone_checkbox(ui, &pal, &mut flag);
                            let _ = silicone_slider(
                                ui,
                                &pal,
                                &mut slider_val,
                                1..=12,
                                "Conexões",
                                "",
                            );
                            let _ = silicone_text_input(
                                ui,
                                "t_in",
                                &pal,
                                &mut text,
                                "Buscar...",
                                180.0,
                                false,
                                true,
                            );
                            let _ = silicone_text_input_multiline(
                                ui,
                                "t_multi",
                                &pal,
                                &mut multi,
                                "",
                                3,
                                220.0,
                                false,
                            );
                            let _ = silicone_dropdown(
                                ui,
                                "t_dd",
                                &theme,
                                "Mint Clay",
                                140.0,
                                |ui| {
                                    let _ = silicone_dropdown_item(ui, &pal, "Mint Clay", true);
                                },
                            );
                            let _ = silicone_alert_pill(
                                ui,
                                &pal,
                                SiliconeAlertKind::Success,
                                "OK",
                            );
                            let _ = silicone_alert_pill(
                                ui,
                                &pal,
                                SiliconeAlertKind::Warning,
                                "Aviso",
                            );
                            let _ = silicone_alert_pill(
                                ui,
                                &pal,
                                SiliconeAlertKind::Error,
                                "Erro",
                            );
                            silicone_progress_bar(ui, &pal, 0.65, pal.accent, 8.0);
                            silicone_mini_traffic_pill(ui, &pal, 128_000, 12_000, &[]);
                        });
                    silicone_panel_frame_for_style(&theme, style, Margin::same(8))
                        .show(ui, |ui| {
                            ui.label("Panel");
                        });
                    if theme.preset_id == "cappuccino_crema" {
                        paint_theme_texture(
                            &ctx,
                            ui.painter(),
                            Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 240.0)),
                            &theme,
                        );
                    }
                });
                out.textures_delta.clear();
            }
        }
    }

    #[test]
    fn silicone_text_input_does_not_overlap_following_button() {
        let theme = ThemeConfig::mint_clay();
        let pal = SiliconePalette::from_theme(&theme);
        let ctx = egui::Context::default();
        register_icon_font(&ctx);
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

    #[test]
    fn silicone_new_icons_disabled_icon_button_and_progress_bar_width_render_cleanly() {
        let theme = ThemeConfig::mint_clay();
        let pal = SiliconePalette::from_theme(&theme);
        let ctx = egui::Context::default();
        register_icon_font(&ctx);
        let mut disabled_btn_rect = Rect::NOTHING;
        let mut bar_rect = Rect::NOTHING;
        let mut min_bar_rect = Rect::NOTHING;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for icon in [
                SiliconeIcon::ArrowUp,
                SiliconeIcon::ArrowDown,
                SiliconeIcon::Bug,
                SiliconeIcon::Update,
                SiliconeIcon::Extract,
                SiliconeIcon::Key,
                SiliconeIcon::Folder,
                SiliconeIcon::FileArchive,
                SiliconeIcon::Compress,
            ] {
                let _ = silicone_icon_button(ui, &pal, icon, 28.0, false, None, "");
            }

            disabled_btn_rect = ui
                .add_enabled_ui(false, |ui| {
                    silicone_icon_button(ui, &pal, SiliconeIcon::Bug, 30.0, true, None, "Disabled")
                })
                .inner
                .rect;

            bar_rect = ui
                .scope(|ui| {
                    silicone_progress_bar_width(ui, &pal, 0.5, pal.accent, 140.0, 8.0);
                })
                .response
                .rect;
            min_bar_rect = ui
                .scope(|ui| {
                    silicone_progress_bar_width(ui, &pal, 0.25, pal.accent, 10.0, 8.0);
                })
                .response
                .rect;
        });
        out.textures_delta.clear();
        assert_eq!(disabled_btn_rect.size(), Vec2::splat(30.0));
        assert_eq!(bar_rect.size(), Vec2::new(140.0, 8.0));
        assert_eq!(min_bar_rect.size(), Vec2::new(24.0, 8.0));
    }

    #[test]
    fn silicone_widgets_clamp_within_extreme_widths() {
        let theme = ThemeConfig::mint_clay();
        let pal = SiliconePalette::from_theme(&theme);

        for avail_w in [300.0_f32, 440.0, 1600.0] {
            let ctx = egui::Context::default();
            register_icon_font(&ctx);
            let mut text = String::from("https://example.com/path/to/archive.tar.gz");
            let mut multi = String::from("https://example.com/a\nhttps://example.com/b");
            let mut slider_val = 6u32;

            let mut input_rect = Rect::NOTHING;
            let mut multi_rect = Rect::NOTHING;
            let mut dropdown_rect = Rect::NOTHING;
            let mut slider_rect = Rect::NOTHING;
            let mut tabs_rect = Rect::NOTHING;

            let raw_input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(avail_w.max(800.0), 800.0),
                )),
                ..Default::default()
            };

            let mut out = ctx.run_ui(raw_input, |ui| {
                ui.set_max_width(avail_w);
                input_rect = silicone_text_input(
                    ui,
                    "clamp_in",
                    &pal,
                    &mut text,
                    "Buscar...",
                    520.0,
                    false,
                    true,
                )
                .rect;
                multi_rect = silicone_text_input_multiline(
                    ui,
                    "clamp_multi",
                    &pal,
                    &mut multi,
                    "URLs...",
                    2,
                    520.0,
                    false,
                )
                .rect;
                dropdown_rect = ui
                    .scope(|ui| {
                        let _ = silicone_dropdown(
                            ui,
                            "clamp_drop",
                            &theme,
                            "Seleção com texto muito longo para testar recorte",
                            480.0,
                            |ui| {
                                let _ = silicone_dropdown_item(ui, &pal, "Item", true);
                            },
                        );
                    })
                    .response
                    .rect;
                slider_rect = silicone_slider(
                    ui,
                    &pal,
                    &mut slider_val,
                    1..=16,
                    "Conexões",
                    "",
                )
                .rect;
                tabs_rect = silicone_tabs_tray_frame(&pal)
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for label in [
                                "Todas",
                                "Ativos",
                                "Pausados",
                                "Concluídos",
                                "Com Erro",
                            ] {
                                let _ = silicone_segmented_tab(
                                    ui,
                                    &pal,
                                    label,
                                    label == "Todas",
                                );
                            }
                        });
                    })
                    .response
                    .rect;
            });
            out.textures_delta.clear();

            let limit = avail_w + 1.0;
            assert!(
                input_rect.width() <= limit,
                "silicone_text_input width {} exceeded {limit} at avail_w={avail_w}",
                input_rect.width()
            );
            assert!(
                multi_rect.width() <= limit,
                "silicone_text_input_multiline width {} exceeded {limit} at avail_w={avail_w}",
                multi_rect.width()
            );
            assert!(
                dropdown_rect.width() <= limit,
                "silicone_dropdown width {} exceeded {limit} at avail_w={avail_w}",
                dropdown_rect.width()
            );
            assert!(
                slider_rect.width() <= limit,
                "silicone_slider width {} exceeded {limit} at avail_w={avail_w}",
                slider_rect.width()
            );
            assert!(
                tabs_rect.width() <= limit,
                "silicone_tabs_tray_frame width {} exceeded {limit} at avail_w={avail_w}",
                tabs_rect.width()
            );
        }
    }
}
