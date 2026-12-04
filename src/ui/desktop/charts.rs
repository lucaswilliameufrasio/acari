use std::path::PathBuf;

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};

use crate::infrastructure::disk_scan::DiskNode;

pub(super) fn node_bytes(node: &DiskNode, allocated: bool) -> u64 {
    if allocated {
        node.allocated_bytes
    } else {
        node.bytes
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn visible_children<'a>(
    node: &'a DiskNode,
    search: &str,
    sort_largest_first: bool,
    allocated_size: bool,
) -> Vec<&'a DiskNode> {
    let query = search.trim().to_lowercase();
    let mut children: Vec<_> = node
        .children
        .iter()
        .filter(|child| {
            query.is_empty()
                || child.name.to_lowercase().contains(&query)
                || child.path.to_string_lossy().to_lowercase().contains(&query)
        })
        .collect();
    if sort_largest_first {
        children.sort_by(|a, b| {
            node_bytes(b, allocated_size)
                .cmp(&node_bytes(a, allocated_size))
                .then_with(|| a.name.cmp(&b.name))
        });
    } else {
        children.sort_by_key(|child| child.name.to_lowercase());
    }
    children
}

pub(super) fn draw_treemap(
    ui: &mut egui::Ui,
    children: &[&DiskNode],
    rect: Rect,
    selected: &Option<PathBuf>,
    navigate: &mut Option<PathBuf>,
    selected_path: &mut Option<PathBuf>,
    allocated_size: bool,
) {
    if children.is_empty() {
        return;
    }
    let boxes = squarified_layout(
        rect,
        &children
            .iter()
            .map(|child| node_bytes(child, allocated_size))
            .collect::<Vec<_>>(),
    );
    for (index, child_rect) in boxes {
        let child = children[index];
        let response = ui.allocate_rect(child_rect, Sense::click());
        let is_selected = selected.as_ref() == Some(&child.path);
        let color =
            color_for(&child.name).gamma_multiply(if response.hovered() { 1.12 } else { 1.0 });
        ui.painter().rect_filled(child_rect.shrink(1.0), 3.0, color);
        ui.painter().rect_stroke(
            child_rect.shrink(1.0),
            3.0,
            if is_selected {
                Stroke::new(3.0_f32, Color32::from_rgb(198, 242, 223))
            } else {
                Stroke::new(1.0_f32, Color32::from_gray(30))
            },
            egui::StrokeKind::Inside,
        );
        if child_rect.width() > 44.0 && child_rect.height() > 24.0 {
            let background = egui::Rgba::from(color);
            let luminance =
                0.2126 * background.r() + 0.7152 * background.g() + 0.0722 * background.b();
            // At this luminance black and white offer the same contrast ratio.
            let text_color = if luminance > 0.179 {
                Color32::BLACK
            } else {
                Color32::WHITE
            };
            let painter = ui.painter().with_clip_rect(child_rect.shrink(5.0));
            let mut job = egui::text::LayoutJob::simple(
                child.name.clone(),
                egui::FontId::proportional(14.0),
                text_color,
                (child_rect.width() - 14.0).max(1.0),
            );
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            let label = painter.layout_job(job);
            painter.galley(child_rect.left_top() + Vec2::splat(7.0), label, text_color);
            if child_rect.height() > 48.0 {
                painter.text(
                    child_rect.left_top() + Vec2::new(7.0, 28.0),
                    egui::Align2::LEFT_TOP,
                    crate::domain::format_bytes(node_bytes(child, allocated_size)),
                    egui::FontId::proportional(13.0),
                    text_color,
                );
            }
        }
        if response.clicked() {
            *selected_path = Some(child.path.clone());
            if child.is_dir {
                *navigate = Some(child.path.clone());
            }
        }
        if response.hovered() {
            response.on_hover_text(format!(
                "{}\n{}",
                child.path.display(),
                crate::domain::format_bytes(node_bytes(child, allocated_size))
            ));
        }
    }
}

pub(super) fn draw_bars(
    ui: &mut egui::Ui,
    children: &[&DiskNode],
    rect: Rect,
    selected: &Option<PathBuf>,
    navigate: &mut Option<PathBuf>,
    selected_path: &mut Option<PathBuf>,
    allocated: bool,
) {
    if children.is_empty() {
        return;
    }
    let max_bytes = children
        .iter()
        .map(|child| node_bytes(child, allocated))
        .max()
        .unwrap_or(0)
        .max(1);
    egui::ScrollArea::vertical().show(ui, |ui| {
        for child in children {
            let (row, response) =
                ui.allocate_exact_size(Vec2::new(rect.width(), 38.0), Sense::click());
            let amount = node_bytes(child, allocated);
            let fraction = amount as f32 / max_bytes as f32;
            let bar = Rect::from_min_size(
                row.left_top(),
                Vec2::new((row.width() * fraction).max(2.0), row.height() - 3.0),
            );
            let color = color_for(&child.name);
            ui.painter().rect_filled(
                bar,
                3.0,
                color.gamma_multiply(if response.hovered() { 1.25 } else { 1.0 }),
            );
            if selected.as_ref() == Some(&child.path) {
                ui.painter().rect_stroke(
                    bar,
                    3.0,
                    Stroke::new(2.0_f32, Color32::from_rgb(198, 242, 223)),
                    egui::StrokeKind::Inside,
                );
            }
            ui.painter().text(
                row.left_center() + Vec2::new(8.0, 0.0),
                egui::Align2::LEFT_CENTER,
                &child.name,
                egui::FontId::proportional(13.0),
                Color32::WHITE,
            );
            ui.painter().text(
                row.right_center() - Vec2::new(8.0, 0.0),
                egui::Align2::RIGHT_CENTER,
                crate::domain::format_bytes(amount),
                egui::FontId::proportional(12.0),
                ui.visuals().text_color(),
            );
            if response.clicked() {
                *selected_path = Some(child.path.clone());
                if child.is_dir {
                    *navigate = Some(child.path.clone());
                }
            }
            response.on_hover_text(child.path.display().to_string());
        }
    });
}

pub(super) fn draw_sunburst(
    ui: &mut egui::Ui,
    children: &[&DiskNode],
    rect: Rect,
    selected: &Option<PathBuf>,
    navigate: &mut Option<PathBuf>,
    selected_path: &mut Option<PathBuf>,
    allocated: bool,
) {
    let weights: Vec<u64> = children
        .iter()
        .map(|child| node_bytes(child, allocated))
        .collect();
    let total: u64 = weights.iter().sum();
    if total == 0 {
        return;
    }
    let side = rect.width().min(rect.height()).min(520.0);
    let center = rect.center();
    let radius = side * 0.46;
    let inner = radius * 0.34;
    let circle = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
    let response = ui.allocate_rect(circle, Sense::click());
    let mut start = -std::f32::consts::FRAC_PI_2;
    let pointer_angle = response
        .hover_pos()
        .map(|pos| (pos.y - center.y).atan2(pos.x - center.x));
    let mut hovered = None;
    for (index, child) in children.iter().enumerate() {
        let sweep = std::f32::consts::TAU * weights[index] as f32 / total as f32;
        let end = start + sweep;
        let steps = ((sweep * 28.0).ceil() as usize).clamp(2, 48);
        let is_hovered = pointer_angle.is_some_and(|angle| {
            let normalized = (angle - start).rem_euclid(std::f32::consts::TAU);
            response
                .hover_pos()
                .is_some_and(|pos| pos.distance(center) >= inner && pos.distance(center) <= radius)
                && normalized <= sweep
        });
        if is_hovered {
            hovered = Some(index);
        }
        let color =
            color_for(&child.name).gamma_multiply(if selected.as_ref() == Some(&child.path) {
                1.15
            } else {
                1.0
            });
        let color = color.gamma_multiply(if is_hovered { 1.25 } else { 1.0 });
        let mut mesh = egui::Mesh::default();
        for step in 0..=steps {
            let angle = start + sweep * step as f32 / steps as f32;
            mesh.colored_vertex(center + Vec2::angled(angle) * radius, color);
            mesh.colored_vertex(center + Vec2::angled(angle) * inner, color);
        }
        for step in 0..steps {
            let outer = (step * 2) as u32;
            let inner_index = outer + 1;
            mesh.add_triangle(outer, outer + 2, inner_index);
            mesh.add_triangle(inner_index, outer + 2, inner_index + 2);
        }
        ui.painter().add(egui::Shape::mesh(mesh));
        ui.painter().line_segment(
            [
                center + Vec2::angled(start) * inner,
                center + Vec2::angled(start) * radius,
            ],
            Stroke::new(1.0_f32, ui.visuals().panel_fill),
        );
        start = end;
    }
    ui.painter()
        .circle_filled(center, inner - 1.0, ui.visuals().panel_fill);
    ui.painter().text(
        center,
        egui::Align2::CENTER_CENTER,
        "Uso\nde disco",
        egui::FontId::proportional(13.0),
        ui.visuals().text_color(),
    );
    if response.clicked()
        && let Some(child) = hovered.and_then(|index| children.get(index))
    {
        *selected_path = Some(child.path.clone());
        if child.is_dir {
            *navigate = Some(child.path.clone());
        }
    }
    if let Some(child) = hovered.and_then(|index| children.get(index)) {
        response.on_hover_text(format!(
            "{}\n{} · {:.1}%",
            child.name,
            crate::domain::format_bytes(node_bytes(child, allocated)),
            node_bytes(child, allocated) as f64 * 100.0 / total as f64
        ));
    }
}

/// Allocate rectangles proportional to byte size while keeping aspect ratios
/// reasonably square. Zero-byte entries intentionally receive no rectangle.
pub(super) fn squarified_layout(rect: Rect, weights: &[u64]) -> Vec<(usize, Rect)> {
    let total: u64 = weights.iter().copied().sum();
    if total == 0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return Vec::new();
    }
    let scale = rect.area() / total as f32;
    let mut remaining: Vec<(usize, f32)> = weights
        .iter()
        .enumerate()
        .filter(|(_, weight)| **weight > 0)
        .map(|(index, weight)| (index, *weight as f32 * scale))
        .collect();
    let mut output = Vec::with_capacity(remaining.len());
    let mut bounds = rect;
    let mut row = Vec::new();

    while !remaining.is_empty() {
        let short_side = bounds.width().min(bounds.height());
        if short_side <= f32::EPSILON {
            break;
        }
        let candidate = remaining[0];
        let mut proposed = row.clone();
        proposed.push(candidate);
        if row.is_empty() || worst_ratio(&proposed, short_side) <= worst_ratio(&row, short_side) {
            row.push(remaining.remove(0));
        } else {
            bounds = place_row(bounds, &row, &mut output);
            row.clear();
        }
    }
    if !row.is_empty() {
        place_row(bounds, &row, &mut output);
    }
    output
}

fn worst_ratio(row: &[(usize, f32)], short_side: f32) -> f32 {
    let sum: f32 = row.iter().map(|(_, area)| *area).sum();
    let min = row
        .iter()
        .map(|(_, area)| *area)
        .fold(f32::INFINITY, f32::min);
    let max = row.iter().map(|(_, area)| *area).fold(0.0_f32, f32::max);
    if min <= 0.0 || sum <= 0.0 {
        return f32::INFINITY;
    }
    let side_sq = short_side * short_side;
    (side_sq * max / (sum * sum)).max((sum * sum) / (side_sq * min))
}

fn place_row(mut bounds: Rect, row: &[(usize, f32)], output: &mut Vec<(usize, Rect)>) -> Rect {
    let total: f32 = row.iter().map(|(_, area)| *area).sum();
    if bounds.width() >= bounds.height() {
        let height = (total / bounds.width()).min(bounds.height());
        let mut x = bounds.min.x;
        for (index, area) in row {
            let width = if height > 0.0 {
                (*area / height).min(bounds.max.x - x)
            } else {
                0.0
            };
            output.push((
                *index,
                Rect::from_min_max(
                    Pos2::new(x, bounds.min.y),
                    Pos2::new(x + width, bounds.min.y + height),
                ),
            ));
            x += width;
        }
        bounds.min.y += height;
    } else {
        let width = (total / bounds.height()).min(bounds.width());
        let mut y = bounds.min.y;
        for (index, area) in row {
            let height = if width > 0.0 {
                (*area / width).min(bounds.max.y - y)
            } else {
                0.0
            };
            output.push((
                *index,
                Rect::from_min_max(
                    Pos2::new(bounds.min.x, y),
                    Pos2::new(bounds.min.x + width, y + height),
                ),
            ));
            y += height;
        }
        bounds.min.x += width;
    }
    bounds
}

fn color_for(name: &str) -> Color32 {
    let hash = name.bytes().fold(0_u32, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(byte as u32)
    });
    Color32::from_rgb(
        70 + (hash as u8 % 80),
        90 + ((hash >> 8) as u8 % 80),
        125 + ((hash >> 16) as u8 % 70),
    )
}
