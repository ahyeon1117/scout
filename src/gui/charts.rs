use super::theme::{lighten, Palette};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use scout::analytics::{AgeBucket, AgeBucketStat, ExtensionStat};
use scout::scanner::format_size;
use std::f32::consts::{FRAC_PI_2, TAU};

/// Draws an interactive GPU Donut Chart for the top file extensions + "기타".
/// Returns `Some(ext)` if the user clicks a slice.
pub fn draw_extension_donut(
    ui: &mut Ui,
    stats: &[ExtensionStat],
    total_size: u64,
    palette: &Palette,
) -> Option<String> {
    let mut clicked_ext: Option<String> = None;

    let size = Vec2::new(220.0, 220.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter_at(rect);
    let center = rect.center();
    let outer_r = 92.0_f32;
    let inner_r = 56.0_f32;

    if stats.is_empty() || total_size == 0 {
        painter.circle_stroke(center, (outer_r + inner_r) * 0.5, Stroke::new(28.0_f32, palette.bar_track));
        painter.text(
            center,
            Align2::CENTER_CENTER,
            "데이터 없음",
            FontId::proportional(13.0),
            palette.text_muted,
        );
        return None;
    }

    // Top 8 slices + remainder grouped as "기타"
    struct Slice {
        ext: Option<String>,
        label: String,
        bytes: u64,
        color: Color32,
        start: f32,
        end: f32,
    }

    // Cohesive, restrained designer palette (no harsh rainbow neon)
    const CHART_COLORS: [Color32; 8] = [
        Color32::from_rgb(96, 165, 250),  // Steel Blue
        Color32::from_rgb(139, 128, 224), // Soft Indigo
        Color32::from_rgb(76, 184, 152),  // Sage Teal
        Color32::from_rgb(228, 174, 82),  // Warm Ochre
        Color32::from_rgb(212, 118, 152), // Dusty Rose
        Color32::from_rgb(218, 134, 86),  // Terracotta
        Color32::from_rgb(112, 152, 204), // Slate Blue
        Color32::from_rgb(122, 180, 118), // Muted Olive
    ];

    let mut slices = Vec::new();
    let mut angle = -FRAC_PI_2;
    let mut covered = 0u64;

    for (idx, st) in stats.iter().take(8).enumerate() {
        if st.total_size == 0 {
            continue;
        }
        let sweep = ((st.total_size as f64 / total_size as f64) as f32) * TAU;
        let label = if st.ext.is_empty() {
            "(없음)".to_string()
        } else {
            format!(".{}", st.ext)
        };
        slices.push(Slice {
            ext: Some(st.ext.clone()),
            label,
            bytes: st.total_size,
            color: CHART_COLORS[idx % CHART_COLORS.len()],
            start: angle,
            end: angle + sweep,
        });
        angle += sweep;
        covered = covered.saturating_add(st.total_size);
    }

    let rest = total_size.saturating_sub(covered);
    if rest > 0 && stats.len() > 8 {
        let sweep = ((rest as f64 / total_size as f64) as f32) * TAU;
        slices.push(Slice {
            ext: None,
            label: "기타".to_string(),
            bytes: rest,
            color: Color32::from_rgb(100, 114, 136),
            start: angle,
            end: angle + sweep,
        });
    }

    // Detect hovered slice by polar coordinates
    let mut hovered_idx: Option<usize> = None;
    if let Some(pos) = resp.hover_pos() {
        let d = pos - center;
        let dist = d.length();
        if dist >= inner_r - 2.0 && dist <= outer_r + 6.0 {
            let mut a = d.y.atan2(d.x);
            if a < -FRAC_PI_2 {
                a += TAU;
            }
            for (i, sl) in slices.iter().enumerate() {
                if a >= sl.start && a <= sl.end {
                    hovered_idx = Some(i);
                    break;
                }
            }
        }
    }

    for (i, sl) in slices.iter().enumerate() {
        let is_hov = hovered_idx == Some(i);
        let r_out = if is_hov { outer_r + 5.0 } else { outer_r };
        let fill = if is_hov { lighten(sl.color, 22) } else { sl.color };
        paint_ring_sector(&painter, center, inner_r, r_out, sl.start, sl.end, fill, palette.bg_surface);
    }

    // Center KPI text
    if let Some(i) = hovered_idx {
        let sl = &slices[i];
        let pct = (sl.bytes as f64 / total_size as f64) * 100.0;
        painter.text(
            center + Vec2::new(0.0, -10.0),
            Align2::CENTER_CENTER,
            &sl.label,
            FontId::proportional(14.0),
            palette.text_primary,
        );
        painter.text(
            center + Vec2::new(0.0, 9.0),
            Align2::CENTER_CENTER,
            format!("{} ({pct:.1}%)", format_size(sl.bytes)),
            FontId::proportional(11.5),
            palette.text_secondary,
        );
        if resp.clicked() {
            if let Some(ref ext) = sl.ext {
                clicked_ext = Some(ext.clone());
            }
        }
    } else {
        painter.text(
            center + Vec2::new(0.0, -9.0),
            Align2::CENTER_CENTER,
            format_size(total_size),
            FontId::proportional(15.0),
            palette.text_primary,
        );
        painter.text(
            center + Vec2::new(0.0, 10.0),
            Align2::CENTER_CENTER,
            format!("{}개 확장자", stats.len()),
            FontId::proportional(11.5),
            palette.text_muted,
        );
    }

    // Compact legend below donut
    ui.add_space(6.0);
    for sl in &slices {
        let pct = (sl.bytes as f64 / total_size as f64) * 100.0;
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.5, sl.color);
            let lbl = ui.add(
                egui::Label::new(RichText::new(&sl.label).size(12.0).color(palette.text_primary))
                    .sense(Sense::click()),
            );
            if lbl.clicked() {
                if let Some(ref ext) = sl.ext {
                    clicked_ext = Some(ext.clone());
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{} ({pct:.1}%)", format_size(sl.bytes)))
                        .size(11.5)
                        .color(palette.text_secondary),
                );
            });
        });
    }

    clicked_ext
}

fn paint_ring_sector(
    painter: &egui::Painter,
    center: Pos2,
    r_in: f32,
    r_out: f32,
    start: f32,
    end: f32,
    fill: Color32,
    sep_color: Color32,
) {
    let sweep = (end - start).max(0.0);
    if sweep < 0.002 {
        return;
    }
    let steps = ((sweep / 0.09).ceil() as usize).clamp(3, 64);
    let mut mesh = egui::Mesh::default();
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let a = start + sweep * t;
        let (sin, cos) = a.sin_cos();
        let p_in = Pos2::new(center.x + cos * r_in, center.y + sin * r_in);
        let p_out = Pos2::new(center.x + cos * r_out, center.y + sin * r_out);
        mesh.colored_vertex(p_in, fill);
        mesh.colored_vertex(p_out, fill);
        if s < steps {
            let base = (s * 2) as u32;
            mesh.add_triangle(base, base + 1, base + 3);
            mesh.add_triangle(base, base + 3, base + 2);
        }
    }
    painter.add(egui::Shape::mesh(mesh));

    // Crisp radial divider line between slices
    let (s0, c0) = start.sin_cos();
    painter.line_segment(
        [
            Pos2::new(center.x + c0 * r_in, center.y + s0 * r_in),
            Pos2::new(center.x + c0 * r_out, center.y + s0 * r_out),
        ],
        Stroke::new(1.2_f32, sep_color),
    );
}

/// Draws a clickable horizontal bar chart for File Age distribution.
pub fn draw_age_bar_chart(
    ui: &mut Ui,
    buckets: &[AgeBucketStat],
    selected: AgeBucket,
    palette: &Palette,
) -> Option<AgeBucket> {
    let total_size: u64 = buckets.iter().map(|b| b.total_size).sum();
    let max_size: u64 = buckets.iter().map(|b| b.total_size).max().unwrap_or(1).max(1);
    let mut picked = None;

    const COLORS: [Color32; 5] = [
        Color32::from_rgb(96, 165, 250),
        Color32::from_rgb(76, 184, 152),
        Color32::from_rgb(228, 174, 82),
        Color32::from_rgb(218, 134, 86),
        Color32::from_rgb(218, 102, 102),
    ];

    for (i, st) in buckets.iter().enumerate() {
        let is_sel = st.bucket == selected;
        let pct = if total_size > 0 {
            (st.total_size as f64 / total_size as f64) * 100.0
        } else {
            0.0
        };
        let bar_ratio = (st.total_size as f64 / max_size as f64) as f32;

        let frame = egui::Frame::new()
            .fill(if is_sel {
                palette.bg_selected
            } else {
                palette.bg_surface
            })
            .stroke(Stroke::new(
                1.0_f32,
                if is_sel {
                    palette.accent
                } else {
                    palette.border_subtle
                },
            ))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(10, 6));

        let resp = frame
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add_sized(
                        [82.0, 18.0],
                        egui::Label::new(
                            RichText::new(st.bucket.label())
                                .strong()
                                .color(palette.text_primary),
                        ),
                    );

                    let bar_w = (ui.available_width() - 185.0).max(60.0);
                    let (bar_rect, _) =
                        ui.allocate_exact_size(Vec2::new(bar_w, 12.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(bar_rect, 5.0, palette.bar_track);
                    let fw = (bar_rect.width() * bar_ratio).max(if st.total_size > 0 {
                        4.0
                    } else {
                        0.0
                    });
                    if fw > 0.0 {
                        p.rect_filled(
                            Rect::from_min_size(bar_rect.min, Vec2::new(fw, bar_rect.height())),
                            5.0,
                            COLORS[i % COLORS.len()],
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} ({pct:>4.1}%) · {}개",
                                format_size(st.total_size),
                                st.file_count
                            ))
                            .size(12.0)
                            .color(palette.text_secondary),
                        );
                    });
                });
            })
            .response
            .interact(Sense::click());

        if resp.clicked() {
            picked = Some(st.bucket);
        }
    }

    picked
}
