use super::icons::{paint_icon, Icon};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, Response, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg_canvas: Color32,
    pub bg_surface: Color32,
    pub bg_elevated: Color32,
    pub bg_hover: Color32,
    pub bg_selected: Color32,
    pub bg_input: Color32,
    pub border_subtle: Color32,
    pub border_strong: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub folder_color: Color32,
    pub bar_track: Color32,
}

impl Palette {
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            // Calm neutral Zinc/Graphite dark palette (no neon cyan/navy cliché)
            ThemeMode::Dark => Self {
                bg_canvas: Color32::from_rgb(17, 17, 19),
                bg_surface: Color32::from_rgb(24, 24, 27),
                bg_elevated: Color32::from_rgb(33, 33, 38),
                bg_hover: Color32::from_rgb(42, 42, 48),
                bg_selected: Color32::from_rgb(38, 49, 68),
                bg_input: Color32::from_rgb(19, 19, 22),
                border_subtle: Color32::from_rgb(39, 39, 44),
                border_strong: Color32::from_rgb(63, 63, 70),
                text_primary: Color32::from_rgb(244, 244, 245),
                text_secondary: Color32::from_rgb(161, 161, 170),
                text_muted: Color32::from_rgb(113, 113, 122),
                accent: Color32::from_rgb(96, 165, 250),
                success: Color32::from_rgb(52, 211, 153),
                warning: Color32::from_rgb(245, 185, 66),
                danger: Color32::from_rgb(239, 88, 88),
                folder_color: Color32::from_rgb(228, 176, 78),
                bar_track: Color32::from_rgb(36, 36, 42),
            },
            // Clean Alabaster light palette
            ThemeMode::Light => Self {
                bg_canvas: Color32::from_rgb(248, 248, 250),
                bg_surface: Color32::from_rgb(255, 255, 255),
                bg_elevated: Color32::from_rgb(242, 242, 245),
                bg_hover: Color32::from_rgb(233, 234, 238),
                bg_selected: Color32::from_rgb(224, 236, 252),
                bg_input: Color32::from_rgb(245, 245, 248),
                border_subtle: Color32::from_rgb(228, 228, 232),
                border_strong: Color32::from_rgb(198, 200, 208),
                text_primary: Color32::from_rgb(24, 24, 27),
                text_secondary: Color32::from_rgb(82, 82, 91),
                text_muted: Color32::from_rgb(132, 132, 144),
                accent: Color32::from_rgb(37, 99, 235),
                success: Color32::from_rgb(16, 152, 102),
                warning: Color32::from_rgb(202, 138, 4),
                danger: Color32::from_rgb(220, 38, 38),
                folder_color: Color32::from_rgb(218, 154, 42),
                bar_track: Color32::from_rgb(232, 232, 238),
            },
        }
    }
}

pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) -> Palette {
    let p = Palette::for_mode(mode);
    let mut visuals = match mode {
        ThemeMode::Dark => egui::Visuals::dark(),
        ThemeMode::Light => egui::Visuals::light(),
    };

    visuals.panel_fill = p.bg_canvas;
    visuals.window_fill = p.bg_surface;
    visuals.extreme_bg_color = p.bg_input;
    visuals.faint_bg_color = match mode {
        ThemeMode::Dark => Color32::from_rgb(20, 20, 23),
        ThemeMode::Light => Color32::from_rgb(250, 250, 252),
    };
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.window_stroke = Stroke::new(1.0_f32, p.border_strong);
    visuals.selection.bg_fill = p.bg_selected;
    visuals.selection.stroke = Stroke::new(1.0_f32, p.accent);

    // Keep widget corners crisp (4px) so checkboxes look like proper squares, not circles.
    visuals.widgets.noninteractive.bg_fill = p.bg_surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(4);

    visuals.widgets.inactive.bg_fill = p.bg_elevated;
    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(5);

    visuals.widgets.hovered.bg_fill = p.bg_hover;
    visuals.widgets.hovered.weak_bg_fill = p.bg_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(5);

    visuals.widgets.active.bg_fill = p.bg_selected;
    visuals.widgets.active.weak_bg_fill = p.bg_selected;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(5);

    let egui_theme = match mode {
        ThemeMode::Dark => egui::Theme::Dark,
        ThemeMode::Light => egui::Theme::Light,
    };
    ctx.set_theme(egui_theme);
    ctx.set_visuals_of(egui_theme, visuals);

    ctx.style_mut_of(egui_theme, |s| {
        s.spacing.item_spacing = Vec2::new(6.0, 5.0);
        s.spacing.button_padding = Vec2::new(9.0, 4.5);
        s.spacing.interact_size.y = 26.0;
        s.spacing.scroll.bar_width = 6.0;
        s.text_styles.insert(
            egui::TextStyle::Body,
            FontId::new(13.0, egui::FontFamily::Proportional),
        );
        s.text_styles.insert(
            egui::TextStyle::Button,
            FontId::new(13.0, egui::FontFamily::Proportional),
        );
        s.text_styles.insert(
            egui::TextStyle::Monospace,
            FontId::new(12.5, egui::FontFamily::Monospace),
        );
        s.text_styles.insert(
            egui::TextStyle::Small,
            FontId::new(12.0, egui::FontFamily::Proportional),
        );
    });

    p
}

/// Ghost toolbar button: quiet at rest, soft hover fill, optional active highlight, crisp vector icon.
pub fn ghost_button(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    active: bool,
    palette: &Palette,
) -> Response {
    let font = FontId::proportional(13.0);
    let text_galley = ui.painter().layout_no_wrap(
        label.to_string(),
        font,
        if active {
            palette.text_primary
        } else {
            palette.text_secondary
        },
    );
    let has_text = !label.is_empty();
    let w = if has_text {
        10.0 + 14.0 + 6.0 + text_galley.size().x + 10.0
    } else {
        28.0
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let p = ui.painter();

    let bg = if active {
        palette.bg_elevated
    } else if resp.hovered() {
        palette.bg_hover
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        p.rect_filled(rect, 6.0, bg);
    }
    if active {
        p.rect_stroke(
            rect,
            6.0,
            Stroke::new(1.0_f32, palette.border_strong),
            StrokeKind::Inside,
        );
    }

    let fg = if active {
        palette.accent
    } else if resp.hovered() {
        palette.text_primary
    } else {
        palette.text_secondary
    };
    let icon_rect = if has_text {
        Rect::from_center_size(Pos2::new(rect.left() + 17.0, rect.center().y), Vec2::splat(14.0))
    } else {
        Rect::from_center_size(rect.center(), Vec2::splat(14.0))
    };
    paint_icon(p, icon_rect, icon, fg);

    if has_text {
        let text_color = if active || resp.hovered() {
            palette.text_primary
        } else {
            palette.text_secondary
        };
        let galley = p.layout_no_wrap(label.to_string(), FontId::proportional(13.0), text_color);
        let text_pos = Pos2::new(
            rect.left() + 30.0,
            rect.center().y - galley.size().y * 0.5,
        );
        p.galley(text_pos, galley, text_color);
    }

    resp
}

/// Primary solid action button with icon (used sparingly for real primary CTAs).
pub fn primary_button(
    ui: &mut Ui,
    icon: Option<Icon>,
    label: &str,
    fill: Color32,
    text_color: Color32,
) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), FontId::proportional(13.0), text_color);
    let icon_space = if icon.is_some() { 20.0 } else { 0.0 };
    let w = 12.0 + icon_space + galley.size().x + 12.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let p = ui.painter();

    let bg = if resp.hovered() {
        lighten(fill, 14)
    } else {
        fill
    };
    p.rect_filled(rect, 6.0, bg);

    if let Some(ic) = icon {
        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 18.0, rect.center().y),
            Vec2::splat(13.5),
        );
        paint_icon(p, icon_rect, ic, text_color);
    }

    let text_pos = Pos2::new(
        rect.left() + 12.0 + icon_space,
        rect.center().y - galley.size().y * 0.5,
    );
    p.galley(text_pos, galley, text_color);
    resp
}

/// Clean underline tab (VS Code / Linear style: icon + text + subtle 2px active underline).
pub fn underline_tab(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    active: bool,
    palette: &Palette,
) -> Response {
    let text_color = if active {
        palette.text_primary
    } else {
        palette.text_secondary
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), FontId::proportional(13.0), text_color);
    let w = 10.0 + 14.0 + 6.0 + galley.size().x + 10.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 32.0), Sense::click());
    let p = ui.painter();

    if resp.hovered() && !active {
        p.rect_filled(rect.shrink2(Vec2::new(0.0, 3.0)), 5.0, palette.bg_hover);
    }

    let icon_color = if active {
        palette.accent
    } else if resp.hovered() {
        palette.text_primary
    } else {
        palette.text_muted
    };
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 16.0, rect.center().y),
        Vec2::splat(13.5),
    );
    paint_icon(p, icon_rect, icon, icon_color);

    let final_text_color = if active || resp.hovered() {
        palette.text_primary
    } else {
        palette.text_secondary
    };
    let galley = p.layout_no_wrap(label.to_string(), FontId::proportional(13.0), final_text_color);
    p.galley(
        Pos2::new(rect.left() + 29.0, rect.center().y - galley.size().y * 0.5),
        galley,
        final_text_color,
    );

    if active {
        let underline = Rect::from_min_max(
            Pos2::new(rect.left() + 6.0, rect.bottom() - 2.0),
            Pos2::new(rect.right() - 6.0, rect.bottom()),
        );
        p.rect_filled(underline, 1.0, palette.accent);
    }

    resp
}

/// Sleek integrated search field: magnifying glass icon + borderless TextEdit + Ctrl+F keycap / clear × button.
pub fn search_input(
    ui: &mut Ui,
    query: &mut String,
    id: Id,
    width: f32,
    focus_now: bool,
    palette: &Palette,
) -> (bool, bool) {
    let is_focused = ui.memory(|m| m.has_focus(id));
    let mut changed = false;
    let mut cleared = false;

    let frame = egui::Frame::new()
        .fill(palette.bg_input)
        .stroke(Stroke::new(
            1.0_f32,
            if is_focused {
                palette.accent
            } else {
                palette.border_subtle
            },
        ))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(8, 3));

    ui.allocate_ui_with_layout(
        Vec2::new(width, 28.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            frame.show(ui, |ui| {
                ui.set_width((width - 16.0).max(120.0));
                ui.set_height(20.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (icon_r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    paint_icon(
                        ui.painter(),
                        icon_r,
                        Icon::Search,
                        if is_focused {
                            palette.accent
                        } else {
                            palette.text_muted
                        },
                    );

                    let right_reserve = if query.is_empty() { 44.0 } else { 22.0 };
                    let edit_w = (ui.available_width() - right_reserve).max(60.0);
                    let resp = ui.add(
                        egui::TextEdit::singleline(query)
                            .id(id)
                            .frame(false)
                            .desired_width(edit_w)
                            .hint_text(
                                RichText::new("파일 · 경로 · 한글 검색")
                                    .size(13.0)
                                    .color(palette.text_muted),
                            ),
                    );
                    if focus_now {
                        resp.request_focus();
                    }
                    if resp.changed() {
                        changed = true;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !query.is_empty() {
                            let (cr, cresp) =
                                ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                            if cresp.hovered() {
                                ui.painter().rect_filled(cr, 4.0, palette.bg_hover);
                            }
                            paint_icon(
                                ui.painter(),
                                cr.shrink(2.0),
                                Icon::Close,
                                if cresp.hovered() {
                                    palette.text_primary
                                } else {
                                    palette.text_muted
                                },
                            );
                            if cresp.clicked() {
                                query.clear();
                                changed = true;
                                cleared = true;
                            }
                        } else {
                            let (kr, _) =
                                ui.allocate_exact_size(Vec2::new(38.0, 17.0), Sense::hover());
                            ui.painter().rect_filled(kr, 3.5, palette.bg_elevated);
                            ui.painter().rect_stroke(
                                kr,
                                3.5,
                                Stroke::new(1.0_f32, palette.border_subtle),
                                StrokeKind::Inside,
                            );
                            ui.painter().text(
                                kr.center(),
                                Align2::CENTER_CENTER,
                                "Ctrl+F",
                                FontId::proportional(10.0),
                                palette.text_muted,
                            );
                        }
                    });
                });
            });
        },
    );

    (changed, cleared)
}

/// Refined muted-pro color mapping for file extensions.
pub fn ext_color(ext: &str) -> Color32 {
    match ext {
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" => Color32::from_rgb(156, 114, 212),
        "mp3" | "wav" | "flac" | "aac" | "ogg" => Color32::from_rgb(174, 134, 224),
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "iso" | "cab" => {
            Color32::from_rgb(218, 158, 62)
        }
        "exe" | "dll" | "msi" | "sys" | "pdb" | "lib" | "rlib" | "so" => {
            Color32::from_rgb(212, 98, 98)
        }
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "psd" | "svg" | "bmp" | "ico" => {
            Color32::from_rgb(208, 108, 154)
        }
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "c" | "cpp" | "h" | "java"
        | "cs" | "html" | "css" => Color32::from_rgb(76, 178, 128),
        "json" | "toml" | "yaml" | "yml" | "xml" | "md" | "txt" | "log" | "csv" => {
            Color32::from_rgb(96, 165, 224)
        }
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "hwp" => {
            Color32::from_rgb(92, 138, 220)
        }
        "vhdx" | "vhd" | "vmdk" | "img" | "bin" | "dat" | "pak" => {
            Color32::from_rgb(216, 132, 74)
        }
        "" => Color32::from_rgb(120, 124, 136),
        other => {
            let mut h = 2166136261u32;
            for b in other.bytes() {
                h ^= b as u32;
                h = h.wrapping_mul(16777619);
            }
            const EXTRA: [Color32; 6] = [
                Color32::from_rgb(82, 176, 168),
                Color32::from_rgb(120, 132, 214),
                Color32::from_rgb(214, 146, 86),
                Color32::from_rgb(138, 178, 86),
                Color32::from_rgb(202, 118, 156),
                Color32::from_rgb(104, 158, 216),
            ];
            EXTRA[(h as usize) % EXTRA.len()]
        }
    }
}

/// Paints a crisp borderless expand/collapse chevron; returns `true` when clicked.
pub fn paint_chevron_button(
    ui: &mut Ui,
    has_children: bool,
    expanded: bool,
    palette: &Palette,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(16.0, 18.0), Sense::click());
    if !has_children {
        return false;
    }
    let painter = ui.painter();
    if resp.hovered() {
        painter.rect_filled(rect, 4.0, palette.bg_hover);
    }
    let c = rect.center();
    let color = if resp.hovered() {
        palette.text_primary
    } else {
        palette.text_muted
    };
    let pts = if expanded {
        vec![
            Pos2::new(c.x - 3.5, c.y - 1.8),
            Pos2::new(c.x + 3.5, c.y - 1.8),
            Pos2::new(c.x, c.y + 2.6),
        ]
    } else {
        vec![
            Pos2::new(c.x - 1.8, c.y - 3.5),
            Pos2::new(c.x + 2.6, c.y),
            Pos2::new(c.x - 1.8, c.y + 3.5),
        ]
    };
    painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
    resp.clicked()
}

/// Paints a clean custom vector folder icon.
pub fn paint_folder_icon(ui: &mut Ui, color: Color32, is_open: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(16.0, 16.0), Sense::hover());
    let p = ui.painter();
    let x = rect.left() + 1.0;
    let y = rect.top() + 2.5;
    let tab = Rect::from_min_size(Pos2::new(x, y), Vec2::new(6.2, 2.8));
    p.rect_filled(tab, 1.5, darken(color, 18));
    let body_y = if is_open { y + 2.4 } else { y + 1.9 };
    let body = Rect::from_min_size(Pos2::new(x, body_y), Vec2::new(13.8, 9.2));
    p.rect_filled(body, 2.0, color);
    if is_open {
        let highlight = Rect::from_min_size(Pos2::new(x + 1.0, body_y + 1.0), Vec2::new(11.8, 1.8));
        p.rect_filled(highlight, 1.0, lighten(color, 26));
    }
}

/// Paints a crisp document icon with a color-coded bottom accent strip.
pub fn paint_file_icon(ui: &mut Ui, accent: Color32, palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(16.0, 16.0), Sense::hover());
    let p = ui.painter();
    let body = Rect::from_min_size(
        Pos2::new(rect.left() + 2.5, rect.top() + 1.5),
        Vec2::new(10.8, 13.0),
    );
    p.rect_filled(body, 2.0, palette.bg_elevated);
    p.rect_stroke(
        body,
        2.0,
        Stroke::new(1.0_f32, palette.border_strong),
        StrokeKind::Inside,
    );
    let stripe = Rect::from_min_size(
        Pos2::new(body.left() + 1.5, body.bottom() - 3.8),
        Vec2::new(body.width() - 3.0, 2.3),
    );
    p.rect_filled(stripe, 1.0, accent);
}

/// Paints a clean rounded horizontal usage bar with restrained threshold coloring.
pub fn paint_usage_bar(ui: &mut Ui, ratio: f32, width: f32, height: f32, palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let p = ui.painter();
    let radius = height * 0.45;
    p.rect_filled(rect, radius, palette.bar_track);
    let fill_w = (rect.width() * ratio.clamp(0.0, 1.0)).max(if ratio > 0.002 { 3.0 } else { 0.0 });
    if fill_w > 0.0 {
        let fill_color = if ratio >= 0.55 {
            palette.danger
        } else if ratio >= 0.25 {
            palette.warning
        } else {
            palette.accent
        };
        let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
        p.rect_filled(fill_rect, radius, fill_color);
    }
}

pub fn lighten(c: Color32, delta: u8) -> Color32 {
    Color32::from_rgb(
        c.r().saturating_add(delta),
        c.g().saturating_add(delta),
        c.b().saturating_add(delta),
    )
}

pub fn darken(c: Color32, delta: u8) -> Color32 {
    Color32::from_rgb(
        c.r().saturating_sub(delta),
        c.g().saturating_sub(delta),
        c.b().saturating_sub(delta),
    )
}
