//! Resolve spacing once for both native backends. Width fitting affects only
//! what we paint. Candidate indices and the input session remain unchanged.
use super::*;
use zeta_types::Candidate;

const MAX_SURFACE_WIDTH: f64 = 800.0;

#[derive(Clone, Copy)]
pub(super) struct Spacing {
    pub v1: bool,
    pub x: f64,
    pub y: f64,
    pub gap: f64,
    pub limit: f64,
}

impl Spacing {
    pub fn new(theme: &ThemeConfig, layout: zeta_theme::Layout, margin: f64) -> Self {
        let v1 = layout == zeta_theme::Layout::V1;
        if v1 {
            Self {
                v1,
                x: theme.padding_x.max(theme.border_width),
                y: theme.padding_y.max(theme.border_width),
                gap: theme.item_gap,
                limit: MAX_SURFACE_WIDTH - 2.0 * margin,
            }
        } else {
            let inset = theme.padding_y.clamp(3.5, 6.0);
            Self {
                v1,
                x: inset,
                y: inset,
                gap: theme.item_gap.clamp(5.0, 12.0),
                limit: 2400.,
            }
        }
    }

    fn compact(&mut self) {
        self.x = self.x.min(4.);
        self.gap = self.gap.min(4.);
    }

    pub fn cell_gap(self) -> f64 {
        if self.v1 { self.gap } else { 3. }
    }

    pub fn grid_inset(self) -> f64 {
        if self.v1 { self.gap / 2. } else { 3. }
    }

    pub fn gutter(self, grid: bool) -> f64 {
        self.x
            + CELL_PAD
            + if self.v1 && grid {
                self.grid_inset()
            } else {
                0.
            }
    }
}

pub(super) const CELL_PAD: f64 = 9.;
pub(super) const NUMBER_GAP: f64 = 5.;

pub(super) fn fit_text(
    cr: &Context,
    theme: &ThemeConfig,
    text: &str,
    weight: Weight,
    layout: &mut Layout,
    width: f64,
) {
    if f64::from(layout.pixel_size().0) <= width {
        return;
    }
    let measure = |text: &str| make_layout(cr, &theme.font_family, theme.font_size, weight, text);
    let mut best = measure("…");
    if f64::from(best.pixel_size().0) > width {
        *layout = measure("");
        return;
    }
    let mut low = 0;
    let mut high = text.len();
    while low < high {
        let mid = text.ceil_char_boundary(low + (high - low).div_ceil(2));
        let shorter = measure(&format!("{}…", &text[..mid]));
        if f64::from(shorter.pixel_size().0) <= width {
            low = mid;
            best = shorter;
        } else {
            high = text.floor_char_boundary(mid - 1);
        }
    }
    *layout = best;
}

// Give shorter words their natural width, then share remaining pixels
// between the long words. The selected candidate gets twice the share.
fn allowances(mut widths: Vec<f64>, mut free: f64, selected: Option<usize>) -> Vec<f64> {
    let weight = |i| if selected == Some(i) { 2.0 } else { 1.0 };
    let mut order: Vec<_> = (0..widths.len()).collect();
    order.sort_by(|&a, &b| (widths[a] / weight(a)).total_cmp(&(widths[b] / weight(b))));
    let mut units: f64 = order.iter().map(|&i| weight(i)).sum();
    for i in order {
        widths[i] = widths[i].min((free * weight(i) / units).floor()).max(0.);
        free -= widths[i];
        units -= weight(i);
    }
    widths
}

#[derive(Default)]
pub(super) struct Window {
    pub first: usize,
    pub dots: Option<Layout>,
}

pub(super) struct Row<'a> {
    pub candidates: &'a [Candidate],
    pub cells: &'a mut Vec<(Layout, Layout)>,
    pub selected: usize,
    pub index_width: f64,
    pub pager_width: f64,
}

impl Row<'_> {
    pub fn width(&self, spacing: Spacing) -> f64 {
        2. * spacing.x
            + self.pager_width
            + self
                .cells
                .iter()
                .map(|(_, text)| cell_width(text, self.index_width, CELL_PAD))
                .sum::<f64>()
            + spacing.cell_gap() * self.cells.len().saturating_sub(1) as f64
    }

    pub fn fit(&mut self, cr: &Context, theme: &ThemeConfig, spacing: &mut Spacing) -> Window {
        let mut window = Window::default();
        if !spacing.v1 || self.width(*spacing) <= spacing.limit {
            return window;
        }
        spacing.compact();
        if self.width(*spacing) <= spacing.limit || self.cells.is_empty() {
            return window;
        }

        let mut free = spacing.limit - self.pager_width - 2. * spacing.x;
        let slot = self.index_width + NUMBER_GAP + 2. * CELL_PAD + spacing.gap;
        let dots = make_layout(cr, &theme.font_family, theme.font_size, Weight::Normal, "…");
        let dot_w = f64::from(dots.pixel_size().0);
        // On narrow outputs prefer a window of readable candidates to
        // filling the entire row with ellipses. Keep original numbering.
        let label = 2. * dot_w;
        if (slot + label) * self.cells.len() as f64 - spacing.gap > free {
            let count = (((free - 2. * dot_w + spacing.gap) / (slot + label)).floor() as usize)
                .clamp(1, self.cells.len());
            window.first = self
                .selected
                .saturating_sub(count / 2)
                .min(self.cells.len() - count);
            self.cells.drain(..window.first);
            self.cells.truncate(count);
            free -= window.markers(count, self.candidates.len()) as f64 * dot_w;
            window.dots = Some(dots);
        }
        free -= slot * self.cells.len() as f64 - spacing.gap;
        let limits = allowances(
            self.cells
                .iter()
                .map(|(_, text)| f64::from(text.pixel_size().0))
                .collect(),
            free,
            self.selected.checked_sub(window.first),
        );
        for (i, ((_, label), width)) in self.cells.iter_mut().zip(limits).enumerate() {
            let source = &self.candidates[window.first + i].text;
            fit_text(cr, theme, source, Weight::Normal, label, width);
        }
        window
    }
}

impl Window {
    fn markers(&self, count: usize, total: usize) -> usize {
        usize::from(self.first > 0) + usize::from(self.first + count < total)
    }

    pub fn extra(&self, count: usize, total: usize) -> f64 {
        self.dots.as_ref().map_or(0., |dots| {
            f64::from(dots.pixel_size().0) * self.markers(count, total) as f64
        })
    }
}

pub(super) fn cell_width(text: &Layout, index_width: f64, pad: f64) -> f64 {
    pad * 2. + index_width + NUMBER_GAP + f64::from(text.pixel_size().0)
}

pub(super) fn fit_grid(
    cr: &Context,
    theme: &ThemeConfig,
    spacing: &mut Spacing,
    row: Row<'_>,
    cols: usize,
    min_width: &mut f64,
) {
    if !spacing.v1 {
        return;
    }
    let limit = (spacing.limit / cols as f64).floor();
    if *min_width > limit
        || row
            .cells
            .iter()
            .any(|(_, text)| cell_width(text, row.index_width, spacing.gutter(true)) > limit)
    {
        spacing.compact();
        let available = limit - 2. * spacing.gutter(true) - row.index_width - NUMBER_GAP;
        for ((_, text), candidate) in row.cells.iter_mut().zip(row.candidates) {
            fit_text(cr, theme, &candidate.text, Weight::Normal, text, available);
        }
        *min_width = min_width.min(limit);
    }
}

pub(super) struct Segment<'a> {
    pub kind: &'a CapsuleSegment,
    pub label: Option<Layout>,
    pub x: f64,
    pub width: f64,
}

fn label_of(segment: &CapsuleSegment) -> Option<(&str, Weight)> {
    match segment {
        CapsuleSegment::Pill { text, .. }
        | CapsuleSegment::Text {
            text, bold: true, ..
        } => Some((text, Weight::Medium)),
        CapsuleSegment::Text { text, .. } => Some((text, Weight::Normal)),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Segments<'a> {
    pub items: Vec<Segment<'a>>,
    pub starts_with_pill: bool,
    pub ends_with_pill: bool,
    pub split_pad: f64,
    pub left_pad: f64,
}

impl<'a> Segments<'a> {
    fn position(&mut self, spacing: Spacing, icon: bool) -> f64 {
        self.split_pad = if spacing.v1 { spacing.x + 7. } else { 11. };
        self.left_pad = if self.starts_with_pill {
            0.
        } else {
            spacing.x + 5.
        };
        let right = match (self.starts_with_pill, self.ends_with_pill) {
            (true, true) => 0.,
            (true, false) => self.split_pad,
            _ => self.left_pad,
        };
        let mut x = self.left_pad + if icon { ICON_BOX } else { 0. };
        let mut gap = if icon { spacing.gap } else { 0. };
        for item in &mut self.items {
            x += gap;
            item.x = x;
            x += item.width;
            let pill = matches!(item.kind, CapsuleSegment::Pill { .. });
            if pill {
                x += 2. * self.split_pad;
            }
            gap = if pill && !spacing.v1 {
                self.split_pad
            } else {
                spacing.gap
            };
        }
        x + right
    }

    pub fn measure(
        &mut self,
        cr: &Context,
        theme: &ThemeConfig,
        segments: &'a [CapsuleSegment],
        icon: bool,
        mut spacing: Spacing,
        pill_h: f64,
    ) -> f64 {
        let visible = visible_segments(segments, theme.show_shortcut_hints);
        self.starts_with_pill =
            !icon && matches!(visible.first(), Some(CapsuleSegment::Pill { .. }));
        self.ends_with_pill = matches!(visible.last(), Some(CapsuleSegment::Pill { .. }));
        for kind in visible {
            let (label, width) = match kind {
                CapsuleSegment::Pill { .. } | CapsuleSegment::Text { .. } => {
                    let (text, weight) = label_of(kind).expect("text segment");
                    let label = make_layout(cr, &theme.font_family, theme.font_size, weight, text);
                    let width = f64::from(label.pixel_size().0);
                    (Some(label), width)
                }
                CapsuleSegment::Voice(part) => (None, part.width(cr, theme)),
                CapsuleSegment::Arrow { .. } => (None, ARROW_W),
                CapsuleSegment::Keycap(lbl) => {
                    let (label, width) = measure_keycap(cr, theme, lbl);
                    (Some(label), width)
                }
                CapsuleSegment::Divider => (None, DIVIDER_W),
            };
            self.items.push(Segment {
                kind,
                label,
                x: 0.,
                width,
            });
        }
        let mut width = self.position(spacing, icon);
        if spacing.v1 && width > spacing.limit {
            spacing.compact();
            width = self.position(spacing, icon);
            if width > spacing.limit {
                let widths: Vec<_> = self
                    .items
                    .iter()
                    .filter(|s| label_of(s.kind).is_some())
                    .map(|s| s.width)
                    .collect();
                let free = spacing.limit - width + widths.iter().sum::<f64>();
                let mut limits = allowances(widths, free, None).into_iter();
                for item in &mut self.items {
                    if let (Some((text, weight)), Some(layout)) =
                        (label_of(item.kind), &mut item.label)
                    {
                        fit_text(cr, theme, text, weight, layout, limits.next().unwrap());
                        item.width = f64::from(layout.pixel_size().0);
                    }
                }
                width = self.position(spacing, icon);
            }
        }
        width.clamp(2. * spacing.x + pill_h, spacing.limit).ceil()
    }
}
