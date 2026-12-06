use egui::{Color32, CornerRadius, FontId, Margin, Shadow, Stroke, Style, TextStyle, Visuals};
use vortex_core::model::{ThemeConfig, UiStyle};

pub fn to_c32(rgba: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3])
}

pub fn from_c32(c: Color32) -> [u8; 4] {
    [c.r(), c.g(), c.b(), c.a()]
}

#[allow(dead_code)]
pub fn apply_theme(ctx: &egui::Context, theme: &ThemeConfig) {
    apply_theme_with_style(ctx, theme, UiStyle::Classic);
}

pub fn apply_theme_with_style(ctx: &egui::Context, theme: &ThemeConfig, ui_style: UiStyle) {
    crate::glass::set_active_ui_style(ctx, ui_style);
    let mut visuals = if theme.dark_mode {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    let bg_primary = to_c32(theme.bg_primary);
    let bg_secondary = to_c32(theme.bg_secondary);
    let bg_card = to_c32(theme.bg_card);
    let bg_hover = to_c32(theme.bg_hover);
    let accent = to_c32(theme.accent);
    let text_primary = to_c32(theme.text_primary);
    let text_muted = to_c32(theme.text_muted);
    let border = to_c32(theme.border);
    let is_glass = ui_style == UiStyle::LiquidGlass;
    let is_silicone = ui_style.is_silicone();
    let cr = if is_glass || is_silicone {
        CornerRadius::same(16)
    } else {
        CornerRadius::same(theme.corner_radius.round().clamp(0.0, 24.0) as u8)
    };
    let window_cr = if is_glass || is_silicone {
        CornerRadius::same(18)
    } else {
        cr
    };

    if is_silicone {
        let pal = crate::silicone::SiliconePalette::from_theme_and_style(theme, ui_style);
        visuals.panel_fill = pal.bg;
        visuals.window_fill = pal.surface_elevated;
        visuals.extreme_bg_color = pal.recessed;
        visuals.faint_bg_color = pal.surface;
        visuals.override_text_color = Some(pal.text_primary);
        visuals.selection.bg_fill =
            Color32::from_rgba_unmultiplied(pal.accent.r(), pal.accent.g(), pal.accent.b(), 145);
        visuals.selection.stroke = Stroke::NONE;
        visuals.slider_trailing_fill = true;

        visuals.widgets.noninteractive.bg_fill = Color32::TRANSPARENT;
        visuals.widgets.noninteractive.weak_bg_fill = pal.surface;
        visuals.widgets.noninteractive.bg_stroke = Stroke::NONE;
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, pal.text_muted);
        visuals.widgets.noninteractive.corner_radius = cr;

        visuals.widgets.inactive.bg_fill = pal.recessed;
        visuals.widgets.inactive.weak_bg_fill = pal.recessed;
        visuals.widgets.inactive.bg_stroke = Stroke::NONE;
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, pal.text_primary);
        visuals.widgets.inactive.corner_radius = cr;

        visuals.widgets.hovered.bg_fill = pal.surface_elevated;
        visuals.widgets.hovered.weak_bg_fill = pal.surface_elevated;
        visuals.widgets.hovered.bg_stroke = Stroke::NONE;
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.2, pal.text_primary);
        visuals.widgets.hovered.corner_radius = cr;

        visuals.widgets.active.bg_fill = pal.accent;
        visuals.widgets.active.weak_bg_fill = pal.accent;
        visuals.widgets.active.bg_stroke = Stroke::NONE;
        visuals.widgets.active.fg_stroke = Stroke::new(1.5, pal.text_primary);
        visuals.widgets.active.corner_radius = cr;

        visuals.widgets.open.bg_fill = pal.surface_elevated;
        visuals.widgets.open.weak_bg_fill = pal.surface_elevated;
        visuals.widgets.open.bg_stroke = Stroke::NONE;
        visuals.widgets.open.fg_stroke = Stroke::new(1.2, pal.text_primary);
        visuals.widgets.open.corner_radius = cr;

        let soft_shadow = Shadow {
            offset: [2, 8],
            blur: 24,
            spread: 0,
            color: pal.outer_shadow_mid,
        };
        visuals.window_corner_radius = window_cr;
        visuals.window_stroke = Stroke::NONE;
        visuals.window_shadow = soft_shadow;
        visuals.popup_shadow = soft_shadow;
    } else {
        visuals.panel_fill = bg_primary;
        visuals.window_fill = if is_glass {
            Color32::from_rgba_unmultiplied(
                bg_secondary.r(),
                bg_secondary.g(),
                bg_secondary.b(),
                if theme.dark_mode { 232 } else { 244 },
            )
        } else {
            bg_secondary
        };
        visuals.extreme_bg_color = if is_glass {
            if theme.dark_mode {
                Color32::from_rgba_unmultiplied(
                    bg_hover.r().saturating_add(6),
                    bg_hover.g().saturating_add(8),
                    bg_hover.b().saturating_add(12),
                    220,
                )
            } else {
                Color32::from_rgba_unmultiplied(234, 239, 249, 242)
            }
        } else {
            bg_primary
        };
        visuals.faint_bg_color = bg_card;
        visuals.override_text_color = Some(text_primary);
        visuals.selection.bg_fill =
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 140);
        visuals.selection.stroke = Stroke::new(1.0, accent);
        visuals.slider_trailing_fill = true;

        if is_glass {
        let glass_idle_fill = if theme.dark_mode {
            Color32::from_rgba_unmultiplied(
                bg_hover.r().saturating_add(12),
                bg_hover.g().saturating_add(14),
                bg_hover.b().saturating_add(20),
                215,
            )
        } else {
            Color32::from_rgba_unmultiplied(228, 234, 246, 235)
        };
        let glass_hover_fill = if theme.dark_mode {
            Color32::from_rgba_unmultiplied(
                bg_hover.r().saturating_add(24),
                bg_hover.g().saturating_add(26),
                bg_hover.b().saturating_add(36),
                238,
            )
        } else {
            Color32::from_rgba_unmultiplied(214, 224, 242, 248)
        };

        visuals.selection.stroke = Stroke::NONE;

        visuals.widgets.noninteractive.bg_fill = Color32::TRANSPARENT;
        visuals.widgets.noninteractive.weak_bg_fill = bg_secondary;
        visuals.widgets.noninteractive.bg_stroke = Stroke::NONE;
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, text_muted);
        visuals.widgets.noninteractive.corner_radius = cr;

        visuals.widgets.inactive.bg_fill = glass_idle_fill;
        visuals.widgets.inactive.weak_bg_fill = glass_idle_fill;
        visuals.widgets.inactive.bg_stroke = Stroke::NONE;
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, text_primary);
        visuals.widgets.inactive.corner_radius = cr;

        visuals.widgets.hovered.bg_fill = glass_hover_fill;
        visuals.widgets.hovered.weak_bg_fill = glass_hover_fill;
        visuals.widgets.hovered.bg_stroke = Stroke::NONE;
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.2, text_primary);
        visuals.widgets.hovered.corner_radius = cr;

        visuals.widgets.active.bg_fill = accent;
        visuals.widgets.active.weak_bg_fill = accent;
        visuals.widgets.active.bg_stroke = Stroke::NONE;
        // egui's `Visuals::strong_text_color()` reads `widgets.active.fg_stroke.color`,
        // so it must match `text_primary` to keep `.strong()` labels legible in light themes.
        visuals.widgets.active.fg_stroke = Stroke::new(1.5, text_primary);
        visuals.widgets.active.corner_radius = cr;

        visuals.widgets.open.bg_fill = glass_hover_fill;
        visuals.widgets.open.weak_bg_fill = glass_hover_fill;
        visuals.widgets.open.bg_stroke = Stroke::NONE;
        visuals.widgets.open.fg_stroke = Stroke::new(1.2, text_primary);
        visuals.widgets.open.corner_radius = cr;

        let soft_shadow = Shadow {
            offset: [0, 10],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(if theme.dark_mode { 95 } else { 28 }),
        };
        visuals.window_corner_radius = window_cr;
        visuals.window_stroke = Stroke::NONE;
        visuals.window_shadow = soft_shadow;
        visuals.popup_shadow = soft_shadow;
    } else {
        visuals.widgets.noninteractive.bg_fill = bg_card;
        visuals.widgets.noninteractive.weak_bg_fill = bg_secondary;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, border);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, text_muted);
        visuals.widgets.noninteractive.corner_radius = cr;

        visuals.widgets.inactive.bg_fill = border;
        visuals.widgets.inactive.weak_bg_fill = bg_secondary;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, border);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, text_primary);
        visuals.widgets.inactive.corner_radius = cr;

        visuals.widgets.hovered.bg_fill = bg_hover;
        visuals.widgets.hovered.weak_bg_fill = bg_hover;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, accent);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.2, text_primary);
        visuals.widgets.hovered.corner_radius = cr;

        visuals.widgets.active.bg_fill = accent;
        visuals.widgets.active.weak_bg_fill = accent;
        visuals.widgets.active.bg_stroke = Stroke::new(1.2, accent);
        visuals.widgets.active.fg_stroke = Stroke::new(1.5, text_primary);
        visuals.widgets.active.corner_radius = cr;

        visuals.widgets.open.bg_fill = bg_hover;
        visuals.widgets.open.weak_bg_fill = bg_hover;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0, accent);
        visuals.widgets.open.fg_stroke = Stroke::new(1.2, text_primary);
        visuals.widgets.open.corner_radius = cr;

        visuals.window_corner_radius = cr;
        visuals.window_stroke = Stroke::new(1.0, border);
        visuals.window_shadow = Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(90),
        };
        }
    }

    let mut style = Style::default();
    style.visuals = visuals;
    style.interaction.selectable_labels = false;
    let s = theme.font_scale.clamp(0.8, 1.4);
    style.text_styles = [
        (TextStyle::Small, FontId::proportional(11.5 * s)),
        (TextStyle::Body, FontId::proportional(13.5 * s)),
        (TextStyle::Button, FontId::proportional(13.0 * s)),
        (TextStyle::Heading, FontId::proportional(18.5 * s)),
        (TextStyle::Monospace, FontId::monospace(12.5 * s)),
    ]
    .into();
    if is_silicone {
        style.spacing.item_spacing = egui::vec2(7.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
        style.spacing.window_margin = Margin::same(10);
    } else if is_glass {
        style.spacing.item_spacing = egui::vec2(10.0, 7.0);
        style.spacing.button_padding = egui::vec2(13.0, 7.0);
        style.spacing.window_margin = Margin::same(10);
    } else {
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
        style.spacing.window_margin = Margin::same(14);
    }
    let egui_theme = if theme.dark_mode {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
    ctx.set_theme(egui_theme);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_dropdown_visuals_follow_active_theme() {
        let ctx = egui::Context::default();
        let theme = ThemeConfig::catppuccin_mocha();
        apply_theme(&ctx, &theme);
        for slot in [egui::Theme::Dark, egui::Theme::Light] {
            let style = ctx.style_of(slot);
            assert_eq!(style.visuals.widgets.open.bg_fill, to_c32(theme.bg_hover));
            assert_eq!(style.visuals.widgets.open.weak_bg_fill, to_c32(theme.bg_hover));
            assert_eq!(style.visuals.widgets.open.bg_stroke.color, to_c32(theme.accent));
            assert_eq!(style.visuals.widgets.open.fg_stroke.color, to_c32(theme.text_primary));
        }
    }

    #[test]
    fn liquid_glass_style_uses_borderless_relief_and_capsule_radius() {
        for (theme, expected_egui_theme) in [
            (ThemeConfig::liquid_glass_light(), egui::Theme::Light),
            (ThemeConfig::liquid_glass_dark(), egui::Theme::Dark),
        ] {
            let ctx = egui::Context::default();
            apply_theme_with_style(&ctx, &theme, UiStyle::LiquidGlass);
            assert_eq!(ctx.theme(), expected_egui_theme);
            for slot in [egui::Theme::Dark, egui::Theme::Light] {
                let style = ctx.style_of(slot);
                assert_eq!(style.visuals.widgets.noninteractive.bg_stroke, Stroke::NONE);
                assert_eq!(style.visuals.widgets.inactive.bg_stroke, Stroke::NONE);
                assert_eq!(style.visuals.widgets.hovered.bg_stroke, Stroke::NONE);
                assert_eq!(style.visuals.widgets.active.bg_stroke, Stroke::NONE);
                assert_eq!(style.visuals.widgets.open.bg_stroke, Stroke::NONE);
                assert_eq!(style.visuals.window_stroke, Stroke::NONE);
                assert_eq!(style.visuals.selection.stroke, Stroke::NONE);
                assert_eq!(style.visuals.widgets.inactive.corner_radius, CornerRadius::same(16));
                assert_eq!(style.visuals.window_corner_radius, CornerRadius::same(18));
            }
        }
    }

    #[test]
    fn liquid_glass_light_and_dark_keep_strong_text_and_checkboxes_legible() {
        for theme in [ThemeConfig::clean_light(), ThemeConfig::obsidian()] {
            let ctx = egui::Context::default();
            apply_theme_with_style(&ctx, &theme, UiStyle::LiquidGlass);
            let slot = if theme.dark_mode {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            };
            let style = ctx.style_of(slot);
            assert_eq!(style.visuals.strong_text_color(), to_c32(theme.text_primary));
            let card_rgb = (theme.bg_card[0], theme.bg_card[1], theme.bg_card[2]);
            let idle = style.visuals.widgets.inactive.bg_fill;
            assert_ne!(
                (idle.r(), idle.g(), idle.b()),
                card_rgb,
                "inactive checkbox/widget fill must differ from card fill in theme {}",
                theme.preset_id
            );
        }
    }

    #[test]
    fn soft_silicone_style_derives_matte_palette_for_all_themes() {
        for theme in ThemeConfig::presets() {
            for ui_style in [UiStyle::SoftSilicone, UiStyle::SoftSilicone2] {
                let ctx = egui::Context::default();
                apply_theme_with_style(&ctx, &theme, ui_style);
                let slot = if theme.dark_mode {
                    egui::Theme::Dark
                } else {
                    egui::Theme::Light
                };
                let style = ctx.style_of(slot);
                let pal = crate::silicone::SiliconePalette::from_theme_and_style(&theme, ui_style);
                assert_eq!(style.visuals.panel_fill, pal.bg);
                assert_eq!(style.visuals.extreme_bg_color, pal.recessed);
                assert_eq!(style.visuals.strong_text_color(), pal.text_primary);
                assert_eq!(style.visuals.widgets.inactive.corner_radius, CornerRadius::same(16));
                assert_eq!(style.visuals.window_corner_radius, CornerRadius::same(18));
                assert_eq!(style.visuals.widgets.inactive.bg_stroke, Stroke::NONE);
                assert_eq!(style.visuals.widgets.hovered.bg_stroke, Stroke::NONE);
                assert_eq!(style.visuals.widgets.active.bg_stroke, Stroke::NONE);
                assert_eq!(style.visuals.widgets.open.bg_stroke, Stroke::NONE);
                assert_eq!(style.visuals.window_stroke, Stroke::NONE);
            }
        }
    }
}
