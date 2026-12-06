use std::f32::consts::TAU;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::{ClickEvent, PathBuilder, Pixels, Point, canvas, point, relative};

use super::super::desktop_core::{
    ChartStyle,
    charts::{ChartRect, node_bytes, squarified_layout},
};
use super::*;
use crate::domain::format_bytes;
use crate::i18n::localized_format;
use crate::infrastructure::disk_scan::DiskNode;

const PAGE_SIZE: usize = 50;
const TREEMAP_WIDTH: f32 = 600.;
const CHART_HEIGHT: f32 = 300.;

impl Desktop {
    pub(super) fn disk_chart(&self, children: &[&DiskNode], cx: &Context<Self>) -> Stateful<Div> {
        let mut content = scroll("disk-chart").min_w_0();
        if children.is_empty() {
            return content.child(if self.core.search.trim().is_empty() {
                self.t(
                    "Este diretório não contém itens para exibir.",
                    "This directory has no items to display.",
                )
            } else {
                self.t(
                    "Nenhum item corresponde à busca.",
                    "No items match the filter.",
                )
            });
        }

        let allocated = self.core.allocated_size;
        let size_of = |node: &DiskNode| node_bytes(node, allocated);
        let page = self.disk_page.min((children.len() - 1) / PAGE_SIZE);
        let start = page * PAGE_SIZE;
        let end = (start + PAGE_SIZE).min(children.len());
        let items = &children[start..end];
        let style = self.core.chart_style;
        if children.len() > PAGE_SIZE {
            let total = children.len();
            let first = start + 1;
            content = content.child(
                row()
                    .child(self.action(
                        "previous-entries",
                        self.t("Página anterior", "Previous page"),
                        page > 0,
                        cx,
                        move |view, _, _| view.disk_page = page.saturating_sub(1),
                    ))
                    .child(localized_format!(
                        self.core.language,
                        "{first}–{end} de {total}",
                        "{first}–{end} of {total}"
                    ))
                    .child(self.action(
                        "next-entries",
                        self.t("Próxima página", "Next page"),
                        end < total,
                        cx,
                        move |view, _, _| view.disk_page = page + 1,
                    )),
            );
        }
        // The graphical views omit zero sizes; the rows below keep each item accessible.
        if matches!(style, ChartStyle::Treemap | ChartStyle::Sunburst)
            && items.iter().any(|node| size_of(node) > 0)
        {
            content = content.child(match style {
                ChartStyle::Treemap => self.treemap(items, cx),
                _ => self.sunburst(items, cx),
            });
        }

        let largest = children
            .iter()
            .map(|node| size_of(node))
            .max()
            .unwrap_or(1)
            .max(1);
        for (index, node) in items.iter().enumerate() {
            let size = size_of(node);
            let path = node.path.clone();
            let mut entry = div().relative().rounded(px(4.)).bg(rgb(PANEL));
            if style == ChartStyle::Bars {
                entry = entry.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(4.))
                        .w(relative(size as f32 / largest as f32))
                        .bg(rgb(color_for(&node.name))),
                );
            }
            if self.core.selected.as_ref() == Some(&path) {
                entry = entry.border_1().border_color(rgb(ACCENT));
            }
            content = content.child(
                entry.child(
                    self.action(
                        ("disk-entry", index),
                        format!(
                            "{}{}  ·  {}",
                            node.name,
                            if node.is_dir { "/" } else { "" },
                            format_bytes(size)
                        ),
                        true,
                        cx,
                        move |view, window, cx| {
                            view.activate_node(path.clone());
                            window.focus(&view.focus, cx);
                        },
                    )
                    .ghost()
                    .w_full()
                    .tooltip(node.path.display().to_string()),
                ),
            );
        }
        content
    }

    fn activate_node(&mut self, path: PathBuf) {
        let before = self.core.current_node().map(|node| node.path.clone());
        self.core.select_node(path);
        if self.core.current_node().map(|node| &node.path) != before.as_ref() {
            self.disk_page = 0;
        }
    }

    fn treemap(&self, items: &[&DiskNode], cx: &Context<Self>) -> AnyElement {
        let weights: Vec<_> = items
            .iter()
            .map(|node| node_bytes(node, self.core.allocated_size))
            .collect();
        let mut graph = div()
            .id("treemap-chart")
            .test_support()
            .relative()
            .h(px(CHART_HEIGHT))
            .flex_shrink_0();
        for (index, rect) in squarified_layout(
            ChartRect::new(0., 0., TREEMAP_WIDTH, CHART_HEIGHT),
            &weights,
        ) {
            let node = items[index];
            let path = node.path.clone();
            let selected = self.core.selected.as_ref() == Some(&path);
            let tile_label = div()
                .p_2()
                .child(div().truncate().child(node.name.clone()))
                .when(rect.height() > 48., |label| {
                    label.child(div().text_size(px(13.)).child(format_bytes(weights[index])))
                });
            graph = graph.child(
                div()
                    .id(("treemap-tile", index))
                    .test_support()
                    .absolute()
                    .left(relative(rect.x() / TREEMAP_WIDTH))
                    .top(px(rect.y()))
                    .w(relative(rect.width() / TREEMAP_WIDTH))
                    .h(px(rect.height()))
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(if selected { ACCENT } else { BACKGROUND }))
                    .rounded(px(4.))
                    .bg(rgb(color_for(&node.name)))
                    .text_color(rgb(0xffffff))
                    .cursor_pointer()
                    .hover(|style| style.border_color(rgb(ACCENT)))
                    .child(tile_label)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.activate_node(path.clone());
                        window.focus(&view.focus, cx);
                        cx.notify();
                    })),
            );
        }
        graph.into_any_element()
    }

    fn sunburst(&self, items: &[&DiskNode], cx: &Context<Self>) -> AnyElement {
        let weights: Vec<_> = items
            .iter()
            .map(|node| node_bytes(node, self.core.allocated_size))
            .collect();
        let total: f64 = weights.iter().map(|&weight| weight as f64).sum();
        let mut end = 0.0;
        let sectors: Rc<Vec<_>> = Rc::new(
            items
                .iter()
                .zip(weights)
                .filter(|(_, weight)| *weight > 0)
                .map(|(node, weight)| {
                    let start = end;
                    end += TAU * (weight as f64 / total) as f32;
                    let color = if self.core.selected.as_ref() == Some(&node.path) {
                        ACCENT
                    } else {
                        color_for(&node.name)
                    };
                    Sector {
                        start,
                        end,
                        color,
                        path: node.path.clone(),
                    }
                })
                .collect(),
        );
        let origin = Rc::new(std::cell::Cell::new(Point::default()));
        let paint_origin = origin.clone();
        let painted = sectors.clone();
        let picked = sectors;
        let radius = CHART_HEIGHT * 0.46;
        let inner = radius * 0.34;
        div()
            .id("sunburst-chart")
            .test_support()
            .relative()
            .mx_auto()
            .size(px(CHART_HEIGHT))
            .flex_shrink_0()
            .cursor_pointer()
            .child(
                canvas(
                    move |bounds, _, _| {
                        let center = bounds.center();
                        paint_origin.set(center);
                        center
                    },
                    move |_, center, window, _| {
                        for sector in painted.iter() {
                            let steps =
                                (((sector.end - sector.start) * 28.).ceil() as usize).clamp(2, 48);
                            let mut path = PathBuilder::fill();
                            path.move_to(radial(center, radius, sector.start));
                            for step in 1..=steps {
                                path.line_to(radial(center, radius, sector.angle(step, steps)));
                            }
                            for step in (0..=steps).rev() {
                                path.line_to(radial(center, inner, sector.angle(step, steps)));
                            }
                            path.close();
                            if let Ok(path) = path.build() {
                                window.paint_path(path, rgb(sector.color));
                            }
                        }
                    },
                )
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .child(self.t("Uso de disco", "Disk usage")),
            )
            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                let offset = event.position() - origin.get();
                let x = f32::from(offset.x);
                let y = f32::from(offset.y);
                let distance = x.hypot(y);
                if (inner..=radius).contains(&distance) {
                    let angle = (y.atan2(x) + std::f32::consts::FRAC_PI_2).rem_euclid(TAU);
                    if let Some(sector) = picked
                        .iter()
                        .find(|sector| (sector.start..sector.end).contains(&angle))
                    {
                        view.activate_node(sector.path.clone());
                        window.focus(&view.focus, cx);
                        cx.notify();
                    }
                }
            }))
            .into_any_element()
    }
}

struct Sector {
    start: f32,
    end: f32,
    color: u32,
    path: PathBuf,
}

impl Sector {
    fn angle(&self, step: usize, steps: usize) -> f32 {
        self.start + (self.end - self.start) * step as f32 / steps as f32
    }
}

fn radial(center: Point<Pixels>, radius: f32, angle: f32) -> Point<Pixels> {
    center + point(px(radius * angle.sin()), px(-radius * angle.cos()))
}

fn color_for(name: &str) -> u32 {
    let hash = name.bytes().fold(0_u32, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    let red = 45 + (hash & 63);
    let green = 62 + ((hash >> 8) & 63);
    let blue = 92 + ((hash >> 16) & 63);
    (red << 16) | (green << 8) | blue
}
