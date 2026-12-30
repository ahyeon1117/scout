use eframe::egui::{self, Color32, Pos2, Rect, Stroke, StrokeKind, Vec2};
use std::f32::consts::TAU;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Drive,
    FolderOpen,
    Refresh,
    Export,
    Treemap,
    Sun,
    Moon,
    Bolt,
    Search,
    Close,
    Tree,
    TopList,
    Pie,
    Duplicate,
    Cleanup,
    Trash,
    ArrowUp,
}

/// Paints a crisp 14x14 vector stroke icon inside `rect` (DPI-independent, zero font glyph fallback).
pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let s = (rect.width().min(rect.height()) * 0.46).clamp(4.0, 9.0);
    let st = Stroke::new(1.4_f32, color);
    let st_thin = Stroke::new(1.2_f32, color);

    match icon {
        Icon::Drive => {
            let r = Rect::from_center_size(c, Vec2::new(s * 2.1, s * 1.45));
            painter.rect_stroke(r, 2.5, st, StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(r.left() + 1.0, c.y + s * 0.15),
                    Pos2::new(r.right() - 1.0, c.y + s * 0.15),
                ],
                st_thin,
            );
            painter.circle_filled(Pos2::new(r.right() - 3.5, r.bottom() - 3.0), 1.2, color);
        }
        Icon::FolderOpen => {
            let x0 = c.x - s;
            let y0 = c.y - s * 0.72;
            let pts = vec![
                Pos2::new(x0, y0 + s * 1.45),
                Pos2::new(x0, y0),
                Pos2::new(x0 + s * 0.78, y0),
                Pos2::new(x0 + s * 1.0, y0 + s * 0.3),
                Pos2::new(x0 + s * 2.0, y0 + s * 0.3),
                Pos2::new(x0 + s * 2.0, y0 + s * 1.45),
            ];
            painter.add(egui::Shape::closed_line(pts, st));
        }
        Icon::Refresh => {
            let r = s * 0.85;
            let mut pts = Vec::with_capacity(14);
            for i in 0..=12 {
                let a = -0.3 + (i as f32 / 12.0) * (TAU * 0.78);
                pts.push(Pos2::new(c.x + a.cos() * r, c.y + a.sin() * r));
            }
            painter.add(egui::Shape::line(pts, st));
            // Arrowhead at start
            let tip = Pos2::new(c.x + (-0.3_f32).cos() * r, c.y + (-0.3_f32).sin() * r);
            painter.line_segment([tip, tip + Vec2::new(-3.8, -1.2)], st);
            painter.line_segment([tip, tip + Vec2::new(-0.6, -4.0)], st);
        }
        Icon::Export => {
            // Tray + downward arrow
            let y_bot = c.y + s * 0.85;
            painter.line_segment([Pos2::new(c.x, c.y - s * 0.9), Pos2::new(c.x, c.y + s * 0.35)], st);
            painter.line_segment(
                [Pos2::new(c.x - s * 0.48, c.y - s * 0.05), Pos2::new(c.x, c.y + s * 0.42)],
                st,
            );
            painter.line_segment(
                [Pos2::new(c.x + s * 0.48, c.y - s * 0.05), Pos2::new(c.x, c.y + s * 0.42)],
                st,
            );
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - s * 0.88, c.y + s * 0.35),
                    Pos2::new(c.x - s * 0.88, y_bot),
                    Pos2::new(c.x + s * 0.88, y_bot),
                    Pos2::new(c.x + s * 0.88, c.y + s * 0.35),
                ],
                st,
            ));
        }
        Icon::Treemap => {
            let r = Rect::from_center_size(c, Vec2::splat(s * 1.85));
            painter.rect_stroke(r, 2.0, st, StrokeKind::Inside);
            painter.line_segment(
                [Pos2::new(c.x + s * 0.08, r.top()), Pos2::new(c.x + s * 0.08, r.bottom())],
                st_thin,
            );
            painter.line_segment(
                [Pos2::new(c.x + s * 0.08, c.y), Pos2::new(r.right(), c.y)],
                st_thin,
            );
        }
        Icon::Sun => {
            painter.circle_stroke(c, s * 0.45, st);
            for i in 0..8 {
                let a = (i as f32 / 8.0) * TAU;
                let (sin, cos) = a.sin_cos();
                painter.line_segment(
                    [
                        Pos2::new(c.x + cos * s * 0.72, c.y + sin * s * 0.72),
                        Pos2::new(c.x + cos * s * 1.0, c.y + sin * s * 1.0),
                    ],
                    st_thin,
                );
            }
        }
        Icon::Moon => {
            let r = s * 0.82;
            let mut pts = Vec::with_capacity(14);
            for i in 0..=11 {
                let a = 0.55 + (i as f32 / 11.0) * (TAU * 0.68);
                pts.push(Pos2::new(c.x + a.cos() * r, c.y + a.sin() * r));
            }
            painter.add(egui::Shape::line(pts, st));
            let p0 = Pos2::new(c.x + 0.55_f32.cos() * r, c.y + 0.55_f32.sin() * r);
            let p1 = Pos2::new(
                c.x + (0.55 + TAU * 0.68).cos() * r,
                c.y + (0.55 + TAU * 0.68).sin() * r,
            );
            let mid = Pos2::new(c.x + s * 0.22, c.y - s * 0.15);
            painter.add(egui::Shape::line(vec![p0, mid, p1], st_thin));
        }
        Icon::Bolt => {
            let pts = vec![
                Pos2::new(c.x + s * 0.15, c.y - s * 0.95),
                Pos2::new(c.x - s * 0.55, c.y + s * 0.08),
                Pos2::new(c.x + s * 0.05, c.y + s * 0.08),
                Pos2::new(c.x - s * 0.18, c.y + s * 0.95),
                Pos2::new(c.x + s * 0.55, c.y - s * 0.1),
                Pos2::new(c.x - s * 0.05, c.y - s * 0.1),
            ];
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Icon::Search => {
            let lens = Pos2::new(c.x - s * 0.18, c.y - s * 0.18);
            let r = s * 0.62;
            painter.circle_stroke(lens, r, st);
            painter.line_segment(
                [
                    lens + Vec2::new(r * 0.72, r * 0.72),
                    Pos2::new(c.x + s * 0.88, c.y + s * 0.88),
                ],
                st,
            );
        }
        Icon::Close => {
            let d = s * 0.62;
            painter.line_segment([Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)], st);
            painter.line_segment([Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)], st);
        }
        Icon::Tree => {
            // Hierarchical list lines
            let x0 = c.x - s * 0.85;
            let x1 = c.x + s * 0.85;
            painter.line_segment([Pos2::new(x0, c.y - s * 0.65), Pos2::new(x1, c.y - s * 0.65)], st);
            painter.line_segment([Pos2::new(x0 + s * 0.45, c.y), Pos2::new(x1, c.y)], st);
            painter.line_segment([Pos2::new(x0 + s * 0.45, c.y + s * 0.65), Pos2::new(x1, c.y + s * 0.65)], st);
            painter.line_segment([Pos2::new(x0 + 1.0, c.y - s * 0.65), Pos2::new(x0 + 1.0, c.y + s * 0.65)], st_thin);
        }
        Icon::TopList => {
            // Descending bars
            let x0 = c.x - s * 0.85;
            painter.line_segment([Pos2::new(x0, c.y - s * 0.62), Pos2::new(c.x + s * 0.88, c.y - s * 0.62)], st);
            painter.line_segment([Pos2::new(x0, c.y), Pos2::new(c.x + s * 0.35, c.y)], st);
            painter.line_segment([Pos2::new(x0, c.y + s * 0.62), Pos2::new(c.x - s * 0.15, c.y + s * 0.62)], st);
        }
        Icon::Pie => {
            let r = s * 0.82;
            painter.circle_stroke(c, r, st);
            painter.line_segment([c, Pos2::new(c.x, c.y - r)], st_thin);
            painter.line_segment([c, Pos2::new(c.x + r * 0.88, c.y + r * 0.45)], st_thin);
        }
        Icon::Duplicate => {
            let back = Rect::from_min_size(Pos2::new(c.x - s * 0.82, c.y - s * 0.82), Vec2::splat(s * 1.2));
            let front = Rect::from_min_size(Pos2::new(c.x - s * 0.35, c.y - s * 0.35), Vec2::splat(s * 1.2));
            painter.rect_stroke(back, 1.8, st_thin, StrokeKind::Inside);
            painter.rect_stroke(front, 1.8, st, StrokeKind::Inside);
        }
        Icon::Cleanup => {
            // Sparkle / four-point star
            let d = s * 0.85;
            let m = s * 0.24;
            let pts = vec![
                Pos2::new(c.x, c.y - d),
                Pos2::new(c.x + m, c.y - m),
                Pos2::new(c.x + d, c.y),
                Pos2::new(c.x + m, c.y + m),
                Pos2::new(c.x, c.y + d),
                Pos2::new(c.x - m, c.y + m),
                Pos2::new(c.x - d, c.y),
                Pos2::new(c.x - m, c.y - m),
            ];
            painter.add(egui::Shape::closed_line(pts, st_thin));
        }
        Icon::Trash => {
            let top_y = c.y - s * 0.55;
            painter.line_segment([Pos2::new(c.x - s * 0.85, top_y), Pos2::new(c.x + s * 0.85, top_y)], st);
            painter.line_segment([Pos2::new(c.x - s * 0.32, c.y - s * 0.9), Pos2::new(c.x + s * 0.32, c.y - s * 0.9)], st);
            let body = Rect::from_min_max(
                Pos2::new(c.x - s * 0.62, top_y),
                Pos2::new(c.x + s * 0.62, c.y + s * 0.85),
            );
            painter.rect_stroke(body, 1.5, st, StrokeKind::Inside);
        }
        Icon::ArrowUp => {
            painter.line_segment([Pos2::new(c.x, c.y + s * 0.75), Pos2::new(c.x, c.y - s * 0.75)], st);
            painter.line_segment([Pos2::new(c.x - s * 0.55, c.y - s * 0.15), Pos2::new(c.x, c.y - s * 0.75)], st);
            painter.line_segment([Pos2::new(c.x + s * 0.55, c.y - s * 0.15), Pos2::new(c.x, c.y - s * 0.75)], st);
        }
    }
}
