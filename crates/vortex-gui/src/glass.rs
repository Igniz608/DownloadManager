use crate::theme::to_c32;
use egui::epaint::{Mesh, Vertex, WHITE_UV};
use egui::{Color32, CornerRadius, Frame, Margin, Pos2, Rect, Sense, Shadow, Stroke, Ui};
use vortex_core::model::{ThemeConfig, UiStyle};

const UI_STYLE_KEY: &str = "vortex_ui_style";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowControlKind {
    Minimize,
    Maximize,
    Restore,
    Close,
}

pub fn ui_style_label(style: UiStyle) -> &'static str {
    match style {
        UiStyle::Classic => "Clássica",
        UiStyle::LiquidGlass => "Liquid Glass",
        UiStyle::SoftSilicone => "Soft Silicone",
        UiStyle::SoftSilicone2 => "Soft Silicone 2",
    }
}

pub fn set_active_ui_style(ctx: &egui::Context, style: UiStyle) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::NULL.with(UI_STYLE_KEY), style));
}

pub fn active_ui_style(ctx: &egui::Context) -> UiStyle {
    ctx.data(|d| {
        d.get_temp::<UiStyle>(egui::Id::NULL.with(UI_STYLE_KEY))
            .unwrap_or(UiStyle::Classic)
    })
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from_rgba_unmultiplied(
        lerp_u8(a.r(), b.r(), t),
        lerp_u8(a.g(), b.g(), t),
        lerp_u8(a.b(), b.b(), t),
        lerp_u8(a.a(), b.a(), t),
    )
}

fn glass_shadow(theme: &ThemeConfig, blur: u8, offset_y: i8, dark_alpha: u8, light_alpha: u8) -> Shadow {
    let alpha = if theme.dark_mode { dark_alpha } else { light_alpha };
    Shadow {
        offset: [0, offset_y],
        blur,
        spread: 0,
        color: Color32::from_black_alpha(alpha),
    }
}

pub fn card_frame(theme: &ThemeConfig, style: UiStyle, margin: Margin) -> Frame {
    match style {
        UiStyle::Classic => Frame::new()
            .fill(to_c32(theme.bg_card))
            .stroke(Stroke::new(1.0, to_c32(theme.border)))
            .corner_radius(CornerRadius::same(theme.corner_radius.round().clamp(0.0, 24.0) as u8))
            .inner_margin(margin),
        UiStyle::LiquidGlass => {
            let c = to_c32(theme.bg_card);
            let alpha = if theme.dark_mode { 172 } else { 218 };
            let cr = CornerRadius::same(18);
            Frame::new()
                .fill(Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha))
                .stroke(Stroke::NONE)
                .corner_radius(cr)
                .shadow(glass_shadow(theme, 32, 10, 92, 24))
                .inner_margin(margin)
        }
        UiStyle::SoftSilicone | UiStyle::SoftSilicone2 => {
            crate::silicone::silicone_card_frame_for_style(theme, style, margin)
        }
    }
}

pub fn glass_selected_card_fill(theme: &ThemeConfig, strength: f32) -> Color32 {
    let blended = lerp_color(to_c32(theme.bg_card), to_c32(theme.accent), strength);
    let alpha = if theme.dark_mode { 196 } else { 232 };
    Color32::from_rgba_unmultiplied(blended.r(), blended.g(), blended.b(), alpha)
}

pub fn floating_panel_frame(theme: &ThemeConfig, margin: Margin, radius: u8) -> Frame {
    let c = to_c32(theme.bg_secondary);
    let alpha = if theme.dark_mode { 168 } else { 208 };
    Frame::new()
        .fill(Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha))
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(radius))
        .shadow(glass_shadow(theme, 28, 8, 84, 22))
        .inner_margin(margin)
}

pub fn floating_panel_frame_for_style(
    theme: &ThemeConfig,
    style: UiStyle,
    margin: Margin,
    radius: u8,
) -> Frame {
    match style {
        UiStyle::SoftSilicone | UiStyle::SoftSilicone2 => {
            crate::silicone::silicone_panel_frame_for_style(theme, style, margin)
        }
        UiStyle::LiquidGlass => floating_panel_frame(theme, margin, radius),
        UiStyle::Classic => card_frame(theme, UiStyle::Classic, margin),
    }
}

pub fn paint_ambient_backdrop(painter: &egui::Painter, rect: Rect, theme: &ThemeConfig) {
    let base = to_c32(theme.bg_primary);
    painter.rect_filled(rect, CornerRadius::ZERO, base);
    if rect.width() <= 2.0 || rect.height() <= 2.0 {
        return;
    }

    const COLS: usize = 24;
    const ROWS: usize = 16;
    let lights: [(f32, f32, f32, [f32; 3], f32); 4] = if theme.dark_mode {
        [
            (0.14, 0.12, 0.36, [theme.accent[0] as f32, theme.accent[1] as f32, theme.accent[2] as f32], 0.24),
            (0.84, 0.16, 0.34, [theme.success[0] as f32, theme.success[1] as f32, theme.success[2] as f32], 0.18),
            (0.80, 0.84, 0.38, [215.0, 125.0, 210.0], 0.16),
            (0.45, 0.50, 0.44, [96.0, 118.0, 225.0], 0.14),
        ]
    } else {
        [
            (0.14, 0.12, 0.38, [168.0, 152.0, 255.0], 0.30),
            (0.84, 0.16, 0.35, [120.0, 226.0, 228.0], 0.26),
            (0.80, 0.84, 0.40, [252.0, 198.0, 222.0], 0.24),
            (0.42, 0.48, 0.45, [255.0, 255.0, 255.0], 0.35),
        ]
    };

    let mut mesh = Mesh::default();
    mesh.vertices.reserve((COLS + 1) * (ROWS + 1));
    mesh.indices.reserve(COLS * ROWS * 6);

    for row in 0..=ROWS {
        let ny = row as f32 / ROWS as f32;
        let py = rect.top() + ny * rect.height();
        for col in 0..=COLS {
            let nx = col as f32 / COLS as f32;
            let px = rect.left() + nx * rect.width();

            let mut r = base.r() as f32;
            let mut g = base.g() as f32;
            let mut b = base.b() as f32;

            for &(lx, ly, sigma, rgb, strength) in &lights {
                let dx = nx - lx;
                let dy = ny - ly;
                let d2 = dx * dx + dy * dy;
                let w = (-d2 / (2.0 * sigma * sigma)).exp() * strength;
                r = r * (1.0 - w) + rgb[0] * w;
                g = g * (1.0 - w) + rgb[1] * w;
                b = b * (1.0 - w) + rgb[2] * w;
            }

            mesh.vertices.push(Vertex {
                pos: Pos2::new(px, py),
                uv: WHITE_UV,
                color: Color32::from_rgb(
                    r.round().clamp(0.0, 255.0) as u8,
                    g.round().clamp(0.0, 255.0) as u8,
                    b.round().clamp(0.0, 255.0) as u8,
                ),
            });
        }
    }

    let stride = COLS + 1;
    for row in 0..ROWS {
        for col in 0..COLS {
            let i0 = (row * stride + col) as u32;
            let i1 = i0 + 1;
            let i2 = i0 + stride as u32;
            let i3 = i2 + 1;
            mesh.indices.extend_from_slice(&[i0, i1, i2, i1, i3, i2]);
        }
    }

    painter.add(egui::Shape::mesh(mesh));
}

#[allow(dead_code)]
pub fn rounded_rect_gradient_mesh(
    rect: Rect,
    radius: f32,
    color_left: Color32,
    color_mid: Color32,
    color_right: Color32,
) -> Mesh {
    let mut mesh = Mesh::default();
    let w = rect.width();
    let h = rect.height();
    if w <= 0.5 || h <= 0.5 {
        return mesh;
    }

    let r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));
    const SEG: usize = 6;
    let mut perimeter: Vec<Pos2> = Vec::with_capacity((SEG + 1) * 4);

    let corners = [
        (Pos2::new(rect.right() - r, rect.top() + r), -std::f32::consts::FRAC_PI_2, 0.0),
        (Pos2::new(rect.right() - r, rect.bottom() - r), 0.0, std::f32::consts::FRAC_PI_2),
        (Pos2::new(rect.left() + r, rect.bottom() - r), std::f32::consts::FRAC_PI_2, std::f32::consts::PI),
        (Pos2::new(rect.left() + r, rect.top() + r), std::f32::consts::PI, std::f32::consts::PI * 1.5),
    ];

    for (center, a0, a1) in corners {
        for s in 0..=SEG {
            let t = s as f32 / SEG as f32;
            let ang = a0 + (a1 - a0) * t;
            perimeter.push(Pos2::new(
                center.x + r * ang.cos(),
                center.y + r * ang.sin(),
            ));
        }
    }

    let sample_x = |x: f32| -> Color32 {
        let u = ((x - rect.left()) / w).clamp(0.0, 1.0);
        if u <= 0.5 {
            lerp_color(color_left, color_mid, u * 2.0)
        } else {
            lerp_color(color_mid, color_right, (u - 0.5) * 2.0)
        }
    };

    mesh.vertices.push(Vertex {
        pos: rect.center(),
        uv: WHITE_UV,
        color: color_mid,
    });
    for p in &perimeter {
        mesh.vertices.push(Vertex {
            pos: *p,
            uv: WHITE_UV,
            color: sample_x(p.x),
        });
    }

    let n = perimeter.len() as u32;
    for i in 0..n {
        let v1 = 1 + i;
        let v2 = 1 + ((i + 1) % n);
        mesh.indices.extend_from_slice(&[0, v1, v2]);
    }
    mesh
}

pub fn paint_glass_pill_bg(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    _fill_left: Color32,
    fill_mid: Color32,
    _fill_right: Color32,
    glow: Option<Color32>,
    dark_mode: bool,
    hovered: bool,
) {
    let cr = CornerRadius::same(radius.round().clamp(4.0, 24.0) as u8);

    let shadow = if let Some(gc) = glow {
        Shadow {
            offset: [0, 3],
            blur: if hovered { 18 } else { 14 },
            spread: 0,
            color: Color32::from_rgba_unmultiplied(
                gc.r(),
                gc.g(),
                gc.b(),
                if hovered { 86 } else { 52 },
            ),
        }
    } else {
        Shadow {
            offset: [0, 3],
            blur: if hovered { 14 } else { 10 },
            spread: 0,
            color: Color32::from_black_alpha(if dark_mode {
                64
            } else if hovered {
                26
            } else {
                16
            }),
        }
    };
    painter.add(shadow.as_shape(rect, cr));

    // Use egui's feathered rect tessellator so capsule edges are anti-aliased and smooth.
    painter.rect_filled(rect, cr, fill_mid);

    // Subtle specular glass highlight on the top half, inset cleanly from the outer edge.
    let top_rect = Rect::from_min_max(
        rect.min + egui::vec2(2.0, 1.5),
        Pos2::new(rect.right() - 2.0, rect.center().y),
    );
    if top_rect.width() > 4.0 && top_rect.height() > 2.0 {
        let sheen_alpha = if dark_mode { 16 } else { 52 };
        painter.rect_filled(
            top_rect,
            CornerRadius {
                nw: cr.nw.saturating_sub(2),
                ne: cr.ne.saturating_sub(2),
                sw: 6,
                se: 6,
            },
            Color32::from_white_alpha(sheen_alpha),
        );
    }
}

pub fn glass_button(
    ui: &mut Ui,
    text: &str,
    fill: Color32,
    text_color: Color32,
    glow: Option<Color32>,
    dark_mode: bool,
) -> egui::Response {
    let galley = egui::WidgetText::from(egui::RichText::new(text).strong().color(text_color))
        .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button);
    let pad = egui::vec2(15.0, 6.5);
    let desired = egui::vec2(galley.size().x + pad.x * 2.0, (galley.size().y + pad.y * 2.0).max(28.0));
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let active = response.is_pointer_button_down_on();
        let draw_rect = if active {
            rect.translate(egui::vec2(0.0, 0.5))
        } else if hovered {
            rect.translate(egui::vec2(0.0, -0.5))
        } else {
            rect
        };

        let boost = if active {
            -14i16
        } else if hovered {
            16i16
        } else {
            0i16
        };
        let shift = |c: Color32, dr: i16, dg: i16, db: i16| {
            Color32::from_rgba_unmultiplied(
                (c.r() as i16 + dr + boost).clamp(0, 255) as u8,
                (c.g() as i16 + dg + boost).clamp(0, 255) as u8,
                (c.b() as i16 + db + boost).clamp(0, 255) as u8,
                c.a(),
            )
        };

        let (left_c, mid_c, right_c) = if glow.is_some() {
            // Iridescent gradient across primary/danger capsule
            (shift(fill, -10, -4, 10), shift(fill, 12, 10, 12), shift(fill, -16, 28, 20))
        } else {
            (shift(fill, 4, 4, 6), shift(fill, 0, 0, 0), shift(fill, -6, 0, 8))
        };

        paint_glass_pill_bg(
            ui.painter(),
            draw_rect,
            draw_rect.height() * 0.5,
            left_c,
            mid_c,
            right_c,
            glow,
            dark_mode,
            hovered,
        );

        let text_pos = egui::pos2(
            draw_rect.center().x - galley.size().x * 0.5,
            draw_rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, text_color);
    }

    response
}

pub fn glass_secondary_button(ui: &mut Ui, text: &str, theme: &ThemeConfig) -> egui::Response {
    let base = to_c32(theme.bg_hover);
    let fill = if theme.dark_mode {
        Color32::from_rgba_unmultiplied(
            base.r().saturating_add(10),
            base.g().saturating_add(12),
            base.b().saturating_add(18),
            210,
        )
    } else {
        Color32::from_rgba_unmultiplied(230, 236, 248, 232)
    };
    glass_button(
        ui,
        text,
        fill,
        to_c32(theme.text_primary),
        None,
        theme.dark_mode,
    )
}

pub fn glass_segmented_tab(
    ui: &mut Ui,
    selected: bool,
    label: &str,
    theme: &ThemeConfig,
) -> egui::Response {
    let text_color = if selected {
        to_c32(theme.text_primary)
    } else {
        to_c32(theme.text_muted)
    };
    let rich = if selected {
        egui::RichText::new(label).strong().color(text_color)
    } else {
        egui::RichText::new(label).color(text_color)
    };
    let galley = egui::WidgetText::from(rich).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    );
    let pad = egui::vec2(12.0, 5.0);
    let desired = egui::vec2(galley.size().x + pad.x * 2.0, (galley.size().y + pad.y * 2.0).max(26.0));
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        if selected {
            let c = to_c32(theme.bg_card);
            let a = to_c32(theme.accent);
            let left_c = lerp_color(c, a, if theme.dark_mode { 0.24 } else { 0.14 });
            let right_c = Color32::from_rgba_unmultiplied(
                c.r(),
                c.g(),
                c.b(),
                if theme.dark_mode { 228 } else { 248 },
            );
            paint_glass_pill_bg(
                ui.painter(),
                rect,
                rect.height() * 0.5,
                left_c,
                right_c,
                right_c,
                None,
                theme.dark_mode,
                hovered,
            );
            // Subtle bottom accent indicator like the Liquid Glass Toast/Tabs pill
            let ind_w = (rect.width() * 0.42).max(16.0);
            let ind_rect = Rect::from_center_size(
                Pos2::new(rect.center().x, rect.bottom() - 2.0),
                egui::vec2(ind_w, 2.5),
            );
            ui.painter()
                .rect_filled(ind_rect, CornerRadius::same(2), a);
        } else if hovered {
            let hover_fill = if theme.dark_mode {
                Color32::from_white_alpha(18)
            } else {
                Color32::from_white_alpha(140)
            };
            ui.painter()
                .rect_filled(rect, CornerRadius::same(14), hover_fill);
        }

        let text_pos = egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, text_color);
    }

    response
}

pub fn glass_window_control_btn(
    ui: &mut Ui,
    kind: WindowControlKind,
    hover_fill: Color32,
    hover_text: Color32,
    theme: &ThemeConfig,
) -> egui::Response {
    let size = egui::vec2(26.0, 26.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let bg = if hovered {
            hover_fill
        } else if theme.dark_mode {
            Color32::from_white_alpha(20)
        } else {
            Color32::from_white_alpha(190)
        };
        let fg = if hovered {
            hover_text
        } else {
            to_c32(theme.text_primary)
        };
        let p = ui.painter();
        let shadow_alpha = if theme.dark_mode { 40 } else { 16 };
        let ctrl_shadow = Shadow {
            offset: [0, 2],
            blur: 8,
            spread: 0,
            color: Color32::from_black_alpha(shadow_alpha),
        };
        p.add(ctrl_shadow.as_shape(rect, CornerRadius::same(13)));
        p.circle_filled(rect.center(), 13.0, bg);

        let c = rect.center();
        let stroke = Stroke::new(1.4, fg);
        match kind {
            WindowControlKind::Minimize => {
                p.line_segment(
                    [Pos2::new(c.x - 4.5, c.y + 0.5), Pos2::new(c.x + 4.5, c.y + 0.5)],
                    stroke,
                );
            }
            WindowControlKind::Maximize => {
                let r = Rect::from_center_size(c, egui::vec2(8.5, 8.5));
                p.rect_stroke(r, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            }
            WindowControlKind::Restore => {
                let back = Rect::from_center_size(c + egui::vec2(1.5, -1.5), egui::vec2(6.5, 6.5));
                let front = Rect::from_center_size(c + egui::vec2(-1.5, 1.5), egui::vec2(6.5, 6.5));
                p.rect_stroke(back, CornerRadius::same(1), stroke, egui::StrokeKind::Inside);
                p.rect_filled(front, CornerRadius::same(1), bg);
                p.rect_stroke(front, CornerRadius::same(1), stroke, egui::StrokeKind::Inside);
            }
            WindowControlKind::Close => {
                p.line_segment(
                    [Pos2::new(c.x - 4.0, c.y - 4.0), Pos2::new(c.x + 4.0, c.y + 4.0)],
                    stroke,
                );
                p.line_segment(
                    [Pos2::new(c.x - 4.0, c.y + 4.0), Pos2::new(c.x + 4.0, c.y - 4.0)],
                    stroke,
                );
            }
        }
    }
    response
}

/// Computes the horizontal reservation needed on the right side of the Liquid Glass
/// header row so window control buttons and the optional restart pill never overlap
/// left-side action buttons when the window shrinks.
pub fn glass_header_right_width(
    frameless: bool,
    needs_restart: bool,
    spacing_x: f32,
    font_scale: f32,
) -> f32 {
    let controls_w = if frameless {
        3.0 * 26.0 + 2.0 * spacing_x + 4.0
    } else {
        0.0
    };
    let restart_w = if needs_restart {
        104.0 * font_scale.clamp(0.8, 1.4) + spacing_x
    } else {
        0.0
    };
    controls_w + restart_w
}

/// Renders Row 1 of the Liquid Glass header as a bounded wrapping left column beside
/// a top-right pinned column for window controls and restart actions.
/// Registers an optional background drag-to-move/double-click-to-maximize region *before*
/// laying out the buttons so interactive controls always receive clicks on top.
pub fn glass_header_row(
    ui: &mut Ui,
    right_w: f32,
    draggable: bool,
    add_left: impl FnOnce(&mut Ui),
    add_right: impl FnOnce(&mut Ui),
) -> (Rect, Rect, Option<Rect>, Option<egui::Response>) {
    let spacing_x = ui.spacing().item_spacing.x;
    let gap = spacing_x + 4.0;
    let right_reserved = if right_w > 0.0 { right_w + gap } else { 0.0 };
    let total_w = ui.available_width();
    let left_w = (total_w - right_reserved).max(120.0);

    let drag_id = ui.make_persistent_id("glass_title_drag");
    let prev_h: f32 = ui.data(|d| d.get_temp(drag_id)).unwrap_or(28.0);
    let drag_rect = Rect::from_min_size(ui.cursor().min, egui::vec2(total_w, prev_h));
    let drag_resp = if draggable {
        Some(ui.interact(drag_rect, drag_id, Sense::click_and_drag()))
    } else {
        None
    };

    let mut left_rect = Rect::NOTHING;
    let mut right_rect = None;

    let row_resp = ui.horizontal_top(|ui| {
        left_rect = ui
            .allocate_ui_with_layout(
                egui::vec2(left_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_width(left_w);
                    ui.set_max_width(left_w);
                    ui.spacing_mut().interact_size.y = ui.spacing().interact_size.y.max(28.0);
                    ui.horizontal_wrapped(add_left);
                },
            )
            .response
            .rect;

        if right_w > 0.0 {
            let alloc_w = ui.available_width().max(right_w);
            right_rect = Some(
                ui.allocate_ui_with_layout(
                    egui::vec2(alloc_w, 28.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    add_right,
                )
                .response
                .rect,
            );
        }
    });

    ui.data_mut(|d| d.insert_temp(drag_id, row_resp.response.rect.height().max(28.0)));

    (row_resp.response.rect, left_rect, right_rect, drag_resp)
}

/// Renders a slider whose rail corner radius matches its 6 px rail height so the
/// trailing fill never extends past the circular handle.
pub fn add_slider<'a>(ui: &mut Ui, slider: egui::Slider<'a>) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().slider_rail_height = 6.0;
        let rail_cr = CornerRadius::same(3);
        let visuals = ui.visuals_mut();
        visuals.widgets.inactive.corner_radius = rail_cr;
        visuals.widgets.hovered.corner_radius = rail_cr;
        visuals.widgets.active.corner_radius = rail_cr;
        let c = visuals.widgets.inactive.bg_fill;
        if c.a() < 255 {
            visuals.widgets.inactive.bg_fill = Color32::from_rgb(c.r(), c.g(), c.b());
        }
        let h = visuals.widgets.hovered.bg_fill;
        if h.a() < 255 {
            visuals.widgets.hovered.bg_fill = Color32::from_rgb(h.r(), h.g(), h.b());
        }
        ui.add(slider.handle_shape(egui::style::HandleShape::Circle))
    })
    .inner
}

pub fn handle_frameless_window_resize(ctx: &egui::Context) -> bool {
    let (maximized, fullscreen) = ctx.input(|i| {
        let vp = i.viewport();
        (vp.maximized.unwrap_or(false), vp.fullscreen.unwrap_or(false))
    });
    if maximized || fullscreen {
        return false;
    }

    let rect = ctx.content_rect();
    if rect.width() < 8.0 || rect.height() < 8.0 {
        return false;
    }
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return false;
    };

    let edge = 7.0;
    let corner = 12.0;
    let left = pos.x <= rect.left() + edge;
    let right = pos.x >= rect.right() - edge;
    let top = pos.y <= rect.top() + edge;
    let bottom = pos.y >= rect.bottom() - edge;

    let left_c = pos.x <= rect.left() + corner;
    let right_c = pos.x >= rect.right() - corner;
    let top_c = pos.y <= rect.top() + corner;
    let bottom_c = pos.y >= rect.bottom() - corner;

    use egui::viewport::ResizeDirection;
    let dir = if (left_c && top_c) && (left || top) {
        Some((ResizeDirection::NorthWest, egui::CursorIcon::ResizeNorthWest))
    } else if (right_c && top_c) && (right || top) {
        Some((ResizeDirection::NorthEast, egui::CursorIcon::ResizeNorthEast))
    } else if (left_c && bottom_c) && (left || bottom) {
        Some((ResizeDirection::SouthWest, egui::CursorIcon::ResizeSouthWest))
    } else if (right_c && bottom_c) && (right || bottom) {
        Some((ResizeDirection::SouthEast, egui::CursorIcon::ResizeSouthEast))
    } else if left {
        Some((ResizeDirection::West, egui::CursorIcon::ResizeHorizontal))
    } else if right {
        Some((ResizeDirection::East, egui::CursorIcon::ResizeHorizontal))
    } else if top {
        Some((ResizeDirection::North, egui::CursorIcon::ResizeVertical))
    } else if bottom {
        Some((ResizeDirection::South, egui::CursorIcon::ResizeVertical))
    } else {
        None
    };

    if let Some((resize_dir, cursor)) = dir {
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(resize_dir));
        }
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_rect_gradient_mesh_is_valid_and_nonempty() {
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), egui::vec2(140.0, 34.0));
        let mesh = rounded_rect_gradient_mesh(
            rect,
            17.0,
            Color32::from_rgb(100, 90, 240),
            Color32::from_rgb(130, 110, 250),
            Color32::from_rgb(80, 180, 220),
        );
        assert!(!mesh.vertices.is_empty());
        assert!(!mesh.indices.is_empty());
        assert_eq!(mesh.indices.len() % 3, 0);
        let max_idx = mesh.vertices.len() as u32;
        assert!(mesh.indices.iter().all(|&i| i < max_idx));
    }

    #[test]
    fn glass_header_row_never_overlaps_window_controls_on_resize() {
        let theme = ThemeConfig::liquid_glass_dark();
        for needs_restart in [false, true] {
            for width in [1200.0_f32, 920.0, 740.0, 632.0] {
                let ctx = egui::Context::default();
                crate::theme::apply_theme_with_style(&ctx, &theme, UiStyle::LiquidGlass);
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 400.0)));

                let mut left_rects: Vec<Rect> = Vec::new();
                let mut right_rects: Vec<Rect> = Vec::new();
                let mut row_rect = Rect::NOTHING;
                let mut left_col_rect = Rect::NOTHING;

                let mut full_output = ctx.run_ui(raw, |ui| {
                    let right_w = glass_header_right_width(
                        true,
                        needs_restart,
                        ui.spacing().item_spacing.x,
                        theme.font_scale,
                    );
                    let (r_rect, l_rect, _, _) = glass_header_row(
                        ui,
                        right_w,
                        true,
                        |ui| {
                            left_rects.push(
                                ui.label(egui::RichText::new("VORTEX DL").strong().size(16.5))
                                    .rect,
                            );
                            ui.add_space(8.0);
                            left_rects.push(
                                glass_button(
                                    ui,
                                    "+ Novo Download",
                                    to_c32(theme.accent),
                                    Color32::WHITE,
                                    Some(to_c32(theme.accent)),
                                    theme.dark_mode,
                                )
                                .rect,
                            );
                            for label in [
                                "LinkGrabber",
                                "Mídia",
                                "Comprimir Vídeo",
                                "+ Torrent",
                                "Pausar",
                                "Retomar",
                            ] {
                                left_rects.push(glass_secondary_button(ui, label, &theme).rect);
                            }
                        },
                        |ui| {
                            for kind in [
                                WindowControlKind::Close,
                                WindowControlKind::Maximize,
                                WindowControlKind::Minimize,
                            ] {
                                right_rects.push(
                                    glass_window_control_btn(
                                        ui,
                                        kind,
                                        to_c32(theme.bg_hover),
                                        Color32::WHITE,
                                        &theme,
                                    )
                                    .rect,
                                );
                            }
                            if needs_restart {
                                ui.add_space(4.0);
                                right_rects.push(
                                    glass_button(
                                        ui,
                                        "Reiniciar",
                                        to_c32(theme.accent),
                                        Color32::WHITE,
                                        Some(to_c32(theme.accent)),
                                        theme.dark_mode,
                                    )
                                    .rect,
                                );
                            }
                        },
                    );
                    row_rect = r_rect;
                    left_col_rect = l_rect;
                });
                full_output.textures_delta.clear();

                assert!(!left_rects.is_empty());
                assert!(!right_rects.is_empty());
                for lb in &left_rects {
                    for rc in &right_rects {
                        assert!(
                            lb.right() <= rc.left() + 0.5,
                            "width={width}, needs_restart={needs_restart}: left rect {lb:?} overlaps right control {rc:?}"
                        );
                    }
                }
                for rc in &right_rects {
                    assert!(
                        rc.bottom() <= row_rect.top() + 34.0,
                        "width={width}, needs_restart={needs_restart}: control {rc:?} not pinned on first row (row_rect={row_rect:?})"
                    );
                    assert!(
                        rc.right() <= width + 1.0,
                        "width={width}, needs_restart={needs_restart}: control {rc:?} clips right edge"
                    );
                }
                if width == 1200.0 && !needs_restart {
                    assert!(
                        left_col_rect.height() <= 34.0,
                        "left column should stay single-row at 1200px, got height {}",
                        left_col_rect.height()
                    );
                }
                if width == 632.0 {
                    assert!(
                        left_col_rect.height() > 34.0,
                        "left column should wrap cleanly at 632px, got height {}",
                        left_col_rect.height()
                    );
                }
            }
        }
    }

    #[test]
    fn glass_header_row_window_controls_receive_clicks_and_empty_space_drags() {
        let theme = ThemeConfig::liquid_glass_dark();
        let ctx = egui::Context::default();
        crate::theme::apply_theme_with_style(&ctx, &theme, UiStyle::LiquidGlass);

        #[derive(Clone, Copy)]
        struct FrameResult {
            close_rect: Rect,
            max_rect: Rect,
            min_rect: Rect,
            new_dl_rect: Rect,
            retomar_rect: Rect,
            close_clicked: bool,
            max_clicked: bool,
            min_clicked: bool,
            new_dl_clicked: bool,
            drag_clicked: bool,
            drag_started: bool,
        }

        impl Default for FrameResult {
            fn default() -> Self {
                Self {
                    close_rect: Rect::NOTHING,
                    max_rect: Rect::NOTHING,
                    min_rect: Rect::NOTHING,
                    new_dl_rect: Rect::NOTHING,
                    retomar_rect: Rect::NOTHING,
                    close_clicked: false,
                    max_clicked: false,
                    min_clicked: false,
                    new_dl_clicked: false,
                    drag_clicked: false,
                    drag_started: false,
                }
            }
        }

        let run_frame = |events: Vec<egui::Event>| -> FrameResult {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 400.0)));
            raw.events = events;
            let mut res = FrameResult::default();
            let mut out = ctx.run_ui(raw, |ui| {
                let right_w = glass_header_right_width(
                    true,
                    false,
                    ui.spacing().item_spacing.x,
                    theme.font_scale,
                );
                let (_, _, _, drag_resp) = glass_header_row(
                    ui,
                    right_w,
                    true,
                    |ui| {
                        ui.label("VORTEX DL");
                        let nd = glass_button(
                            ui,
                            "+ Novo Download",
                            to_c32(theme.accent),
                            Color32::WHITE,
                            Some(to_c32(theme.accent)),
                            theme.dark_mode,
                        );
                        res.new_dl_rect = nd.rect;
                        res.new_dl_clicked = nd.clicked();
                        for label in ["LinkGrabber", "Mídia", "Comprimir Vídeo", "+ Torrent", "Pausar"]
                        {
                            glass_secondary_button(ui, label, &theme);
                        }
                        res.retomar_rect = glass_secondary_button(ui, "Retomar", &theme).rect;
                    },
                    |ui| {
                        let c = glass_window_control_btn(
                            ui,
                            WindowControlKind::Close,
                            to_c32(theme.error),
                            Color32::WHITE,
                            &theme,
                        );
                        res.close_rect = c.rect;
                        res.close_clicked = c.clicked();

                        let m = glass_window_control_btn(
                            ui,
                            WindowControlKind::Maximize,
                            to_c32(theme.bg_hover),
                            Color32::WHITE,
                            &theme,
                        );
                        res.max_rect = m.rect;
                        res.max_clicked = m.clicked();

                        let n = glass_window_control_btn(
                            ui,
                            WindowControlKind::Minimize,
                            to_c32(theme.bg_hover),
                            Color32::WHITE,
                            &theme,
                        );
                        res.min_rect = n.rect;
                        res.min_clicked = n.clicked();
                    },
                );
                if let Some(d) = drag_resp {
                    res.drag_clicked = d.clicked();
                    res.drag_started = d.drag_started_by(egui::PointerButton::Primary);
                }
            });
            out.textures_delta.clear();
            res
        };

        // Frame 0 primes widget rects and prev_h for glass_title_drag
        let layout = run_frame(Vec::new());

        let click_at = |pos: Pos2| -> FrameResult {
            let _down = run_frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            run_frame(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }])
        };

        let close_res = click_at(layout.close_rect.center());
        assert!(close_res.close_clicked, "Close button must receive clicks");
        assert!(!close_res.drag_clicked && !close_res.drag_started);

        let max_res = click_at(layout.max_rect.center());
        assert!(max_res.max_clicked, "Maximize button must receive clicks");
        assert!(!max_res.drag_clicked && !max_res.drag_started);

        let min_res = click_at(layout.min_rect.center());
        assert!(min_res.min_clicked, "Minimize button must receive clicks");
        assert!(!min_res.drag_clicked && !min_res.drag_started);

        let new_dl_res = click_at(layout.new_dl_rect.center());
        assert!(new_dl_res.new_dl_clicked, "+ Novo Download must receive clicks");
        assert!(!new_dl_res.drag_clicked && !new_dl_res.drag_started);

        // Empty gap between Retomar and Minimize must start window drag
        let gap_x = (layout.retomar_rect.right() + layout.min_rect.left()) * 0.5;
        let gap_y = layout.min_rect.center().y;
        let gap_start = Pos2::new(gap_x, gap_y);
        let _press = run_frame(vec![
            egui::Event::PointerMoved(gap_start),
            egui::Event::PointerButton {
                pos: gap_start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let drag_move = run_frame(vec![egui::Event::PointerMoved(
            gap_start + egui::vec2(16.0, 2.0),
        )]);
        assert!(drag_move.drag_started, "Empty header gap should trigger primary drag");
    }

    #[test]
    fn add_slider_trailing_fill_never_protrudes_past_handle() {
        fn collect_shapes(
            shape: &egui::epaint::Shape,
            rects: &mut Vec<Rect>,
            circles: &mut Vec<egui::epaint::CircleShape>,
        ) {
            match shape {
                egui::epaint::Shape::Rect(r) => rects.push(r.rect),
                egui::epaint::Shape::Circle(c) => circles.push(*c),
                egui::epaint::Shape::Vec(vec) => {
                    for s in vec {
                        collect_shapes(s, rects, circles);
                    }
                }
                _ => {}
            }
        }

        let cases = [
            (ThemeConfig::catppuccin_mocha(), UiStyle::Classic),
            (ThemeConfig::liquid_glass_dark(), UiStyle::LiquidGlass),
            (ThemeConfig::liquid_glass_light(), UiStyle::LiquidGlass),
        ];

        for (theme, ui_style) in cases {
            for value in [0.0_f32, 0.25, 0.5, 0.8, 1.0] {
                let ctx = egui::Context::default();
                crate::theme::apply_theme_with_style(&ctx, &theme, ui_style);
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(480.0, 120.0)));
                let mut v = value;
                let mut full_output = ctx.run_ui(raw, |ui| {
                    add_slider(ui, egui::Slider::new(&mut v, 0.0..=1.0).trailing_fill(true));
                });

                let mut rects = Vec::new();
                let mut circles = Vec::new();
                for clipped in &full_output.shapes {
                    collect_shapes(&clipped.shape, &mut rects, &mut circles);
                }
                full_output.textures_delta.clear();

                let handle = circles
                    .iter()
                    .max_by(|a, b| a.radius.total_cmp(&b.radius))
                    .expect("slider should render a circle handle");
                // Rail height is 6px; the two 6px-tall rects are the rail and the trailing fill.
                let trailing_rects: Vec<Rect> = rects
                    .into_iter()
                    .filter(|r| (r.height() - 6.0).abs() < 0.5 && r.width() > 0.0)
                    .collect();
                assert!(
                    trailing_rects.len() >= 2,
                    "expected rail + trailing fill rects for value={value}, got {trailing_rects:?}"
                );
                let rail_rect = trailing_rects
                    .iter()
                    .max_by(|a, b| a.width().total_cmp(&b.width()))
                    .copied()
                    .unwrap();
                let fill_rect = trailing_rects[1];
                assert!(
                    fill_rect.max.x <= handle.center.x + handle.radius + 0.05,
                    "style={ui_style:?} value={value}: trailing fill {fill_rect:?} protrudes past handle {handle:?} (rail={rail_rect:?})"
                );
            }
        }
    }
}
