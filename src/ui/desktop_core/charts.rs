use crate::infrastructure::disk_scan::DiskNode;

pub(in crate::ui) fn node_bytes(node: &DiskNode, allocated: bool) -> u64 {
    if allocated {
        node.allocated_bytes
    } else {
        node.bytes
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn visible_children<'a>(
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

#[derive(Clone, Copy)]
struct Point {
    x: f32,
    y: f32,
}

#[derive(Clone, Copy)]
pub(in crate::ui) struct ChartRect {
    min: Point,
    max: Point,
}

impl ChartRect {
    pub(in crate::ui) fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            min: Point { x, y },
            max: Point {
                x: x + width,
                y: y + height,
            },
        }
    }

    pub(in crate::ui) fn x(self) -> f32 {
        self.min.x
    }
    pub(in crate::ui) fn y(self) -> f32 {
        self.min.y
    }
    pub(in crate::ui) fn width(self) -> f32 {
        self.max.x - self.min.x
    }
    pub(in crate::ui) fn height(self) -> f32 {
        self.max.y - self.min.y
    }
    pub(in crate::ui) fn area(self) -> f32 {
        self.width() * self.height()
    }
}

/// Allocate rectangles proportional to byte size while keeping aspect ratios
/// reasonably square. Zero-byte entries intentionally receive no rectangle.
pub(in crate::ui) fn squarified_layout(
    rect: ChartRect,
    weights: &[u64],
) -> Vec<(usize, ChartRect)> {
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

fn place_row(
    mut bounds: ChartRect,
    row: &[(usize, f32)],
    output: &mut Vec<(usize, ChartRect)>,
) -> ChartRect {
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
            output.push((*index, ChartRect::new(x, bounds.min.y, width, height)));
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
            output.push((*index, ChartRect::new(bounds.min.x, y, width, height)));
            y += height;
        }
        bounds.min.x += width;
    }
    bounds
}
