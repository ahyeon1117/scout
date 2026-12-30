use super::theme::{darken, ext_color, lighten, Palette};
use eframe::egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use scout::analytics::TreemapTile;
use scout::scanner::{file_extension, format_size, NodeId, ScanResult};

pub enum TreemapEvent {
    None,
    Select(NodeId),
    DrillIn(NodeId),
    ContextAction(NodeId, super::ContextAction),
}

pub struct TreemapOutput {
    pub event: TreemapEvent,
    pub hovered: Option<NodeId>,
}

/// Draws a 2-level nested cushion-shaded Treemap synced bidirectionally with the file tree.
pub fn draw_treemap(
    ui: &mut Ui,
    scan: &ScanResult,
    tiles: &[TreemapTile],
    selected: Option<NodeId>,
    external_hover: Option<NodeId>,
    area: Rect,
    palette: &Palette,
) -> TreemapOutput {
    let mut event = TreemapEvent::None;
    let mut hovered_out: Option<NodeId> = None;
    let painter = ui.painter_at(area);

    painter.rect_filled(area, 6.0, palette.bg_canvas);

    if tiles.is_empty() {
        painter.text(
            area.center(),
            Align2::CENTER_CENTER,
            "표시할 용량 데이터가 없습니다",
            FontId::proportional(13.0),
            palette.text_muted,
        );
        return TreemapOutput {
            event,
            hovered: None,
        };
    }

    // Pass 1: Depth-0 containers & leaf tiles; Pass 2: Depth-1 inner nested tiles on top.
    for target_depth in [0u8, 1u8] {
        for tile in tiles.iter().filter(|t| t.depth == target_depth) {
            let inset = if target_depth == 0 { 1.2 } else { 0.8 };
            let tile_rect = Rect::from_min_size(
                Pos2::new(tile.rect.x, tile.rect.y),
                Vec2::new(tile.rect.w, tile.rect.h),
            )
            .shrink(inset);

            if tile_rect.width() <= 1.5 || tile_rect.height() <= 1.5 {
                continue;
            }

            let interact_rect = if tile.has_inner {
                Rect::from_min_size(tile_rect.min, Vec2::new(tile_rect.width(), 19.0))
            } else {
                tile_rect
            };
            let resp = ui.allocate_rect(interact_rect, Sense::click());
            let is_selected = selected.is_some() && selected == tile.node_id;
            let is_ext_hovered = external_hover.is_some() && external_hover == tile.node_id;
            let is_lit = resp.hovered() || is_ext_hovered;
            let base = tile_color(tile);

            if resp.hovered() {
                if let Some(nid) = tile.node_id {
                    hovered_out = Some(nid);
                }
            }

            if tile.has_inner {
                let frame_bg = darken(base, 36);
                let header_bg = if is_lit {
                    lighten(base, 20)
                } else {
                    darken(base, 12)
                };
                painter.rect_filled(tile_rect, 3.0, frame_bg);
                painter.rect_filled(interact_rect, 3.0, header_bg);
                let border = if is_selected {
                    Stroke::new(2.0_f32, palette.accent)
                } else if is_lit {
                    Stroke::new(1.5_f32, Color32::WHITE)
                } else {
                    Stroke::new(1.0_f32, palette.bg_canvas)
                };
                painter.rect_stroke(tile_rect, 3.0, border, StrokeKind::Inside);

                let header_clip = ui.painter_at(interact_rect.shrink(3.0));
                // Smart label: omit size when container header is narrow to prevent awkward cutoffs.
                let header_text = if interact_rect.width() >= 130.0 {
                    format!("{} · {}", tile.label, format_size(tile.size))
                } else {
                    tile.label.clone()
                };
                header_clip.text(
                    interact_rect.left_center() + Vec2::new(5.0, 0.0),
                    Align2::LEFT_CENTER,
                    truncate_label(&header_text, (interact_rect.width() / 7.5) as usize),
                    FontId::proportional(11.5),
                    Color32::from_rgb(244, 248, 255),
                );
            } else {
                let fill = if is_lit { lighten(base, 24) } else { base };
                painter.rect_filled(tile_rect, 2.5, fill);

                if tile_rect.height() >= 8.0 && tile_rect.width() >= 8.0 {
                    painter.line_segment(
                        [
                            Pos2::new(tile_rect.left() + 2.0, tile_rect.top() + 1.0),
                            Pos2::new(tile_rect.right() - 2.0, tile_rect.top() + 1.0),
                        ],
                        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 42)),
                    );
                    painter.line_segment(
                        [
                            Pos2::new(tile_rect.left() + 2.0, tile_rect.bottom() - 1.0),
                            Pos2::new(tile_rect.right() - 2.0, tile_rect.bottom() - 1.0),
                        ],
                        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 75)),
                    );
                }

                let border = if is_selected {
                    Stroke::new(2.0_f32, Color32::WHITE)
                } else if is_lit {
                    Stroke::new(1.5_f32, Color32::from_rgb(240, 248, 255))
                } else {
                    Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(10, 14, 20, 170))
                };
                painter.rect_stroke(tile_rect, 2.5, border, StrokeKind::Inside);

                if tile_rect.width() >= 58.0 && tile_rect.height() >= 24.0 {
                    let clipped = ui.painter_at(tile_rect.shrink(3.5));
                    let label = truncate_label(&tile.label, (tile_rect.width() / 7.8) as usize);
                    clipped.text(
                        tile_rect.left_top() + Vec2::new(5.0, 4.0),
                        Align2::LEFT_TOP,
                        label,
                        FontId::proportional(if target_depth == 0 { 12.0 } else { 11.5 }),
                        Color32::from_rgb(248, 250, 254),
                    );
                    if tile_rect.height() >= 42.0 && tile_rect.width() >= 74.0 {
                        let sub = if tile_rect.width() >= 112.0 {
                            format!("{} ({:.1}%)", format_size(tile.size), tile.share * 100.0)
                        } else {
                            format_size(tile.size)
                        };
                        clipped.text(
                            tile_rect.left_top() + Vec2::new(5.0, 20.0),
                            Align2::LEFT_TOP,
                            sub,
                            FontId::proportional(11.0),
                            Color32::from_rgba_unmultiplied(235, 242, 252, 210),
                        );
                    }
                }
            }

            if let Some(nid) = tile.node_id {
                let node = scan.node(nid);
                let hover_resp = resp.on_hover_ui(|ui| {
                    ui.strong(&tile.label);
                    ui.label(format!(
                        "크기: {} ({:.2}%)",
                        format_size(tile.size),
                        tile.share * 100.0
                    ));
                    if node.is_dir() {
                        ui.label(format!(
                            "파일 {}개 · 폴더 {}개 (더블클릭으로 진입)",
                            super::format_count(node.file_count as u64),
                            super::format_count(node.dir_count as u64),
                        ));
                    } else {
                        ui.label(scan.rel_path_of(nid).display().to_string());
                    }
                });

                if hover_resp.double_clicked() && node.is_dir() {
                    event = TreemapEvent::DrillIn(nid);
                } else if hover_resp.clicked() {
                    event = TreemapEvent::Select(nid);
                }

                let mut ctx_act = None;
                hover_resp.context_menu(|ui| {
                    ctx_act = super::node_context_menu(ui, scan, nid, true);
                });
                if let Some(act) = ctx_act {
                    event = TreemapEvent::ContextAction(nid, act);
                }
            } else {
                resp.on_hover_ui(|ui| {
                    ui.strong(&tile.label);
                    ui.label(format!(
                        "합계: {} ({:.2}%)",
                        format_size(tile.size),
                        tile.share * 100.0
                    ));
                });
            }
        }
    }

    TreemapOutput {
        event,
        hovered: hovered_out,
    }
}

fn tile_color(tile: &TreemapTile) -> Color32 {
    if tile.node_id.is_none() {
        return Color32::from_rgb(66, 76, 92);
    }
    if tile.is_dir {
        let hash = fnv_hash(&tile.label);
        const DIR_PALETTE: [Color32; 6] = [
            Color32::from_rgb(46, 74, 106),
            Color32::from_rgb(44, 84, 88),
            Color32::from_rgb(64, 72, 108),
            Color32::from_rgb(52, 86, 74),
            Color32::from_rgb(78, 70, 104),
            Color32::from_rgb(54, 78, 98),
        ];
        return DIR_PALETTE[(hash as usize) % DIR_PALETTE.len()];
    }

    let ext = file_extension(&tile.label).to_ascii_lowercase();
    darken(ext_color(&ext), 46)
}

fn fnv_hash(s: &str) -> u32 {
    let mut h = 2166136261u32;
    for b in s.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    h
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    let cap = max_chars.max(4);
    let mut chars = s.chars();
    let mut out = String::new();
    for _ in 0..cap {
        if let Some(ch) = chars.next() {
            out.push(ch);
        } else {
            return out;
        }
    }
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}
