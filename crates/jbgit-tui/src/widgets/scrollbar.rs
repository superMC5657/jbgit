use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

use crate::app::{RenderContext, ScrollPane};
use crate::hit_test::HitTarget;
use crate::theme::ThemePalette;

#[cfg(feature = "graphics-protocol")]
pub(crate) mod images;

/// Sub-cell resolution used for smooth pixel/native thumb positioning.
pub(crate) const SUBCELL_UNITS: u32 = 1024;

/// Per-list viewport offset state distinguishing wheel-follow hints from
/// selection-independent scrollbar scrolling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListViewportOffset {
    /// Wheel-follow hint: keeps the selected row visible.
    Follow(usize),
    /// Free scrollbar scroll: stays independent of `selected` until `selected`
    /// changes away from `anchor` (populated after the first render).
    Free {
        offset: usize,
        anchor: Option<usize>,
    },
}

impl ListViewportOffset {
    pub const fn offset(self) -> usize {
        match self {
            Self::Follow(offset) | Self::Free { offset, .. } => offset,
        }
    }
}

/// Each bar drives the viewport of its surrounding pane or list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrollTarget {
    Pane(ScrollPane),
    CommitEditor,
    Stage,
    Log,
    Branches,
    Changes,
    Stashes,
    StashChanges,
    Commands,
    History,
    Affected,
    Reflog,
    ReflogChanges,
    Popup,
    Links,
    Menu(u8),
    Completion,
    RemotePicker,
    RebaseEntries,
    RebaseFiles,
    Message,
}

#[derive(Debug, Clone, Copy)]
pub struct ScrollbarDrag {
    pub target: ScrollTarget,
    pub bar: VerticalScrollbar,
    pub grab: u16,
    pub row: u16,
    pub offset: usize,
    /// Continuous track position during a pixel drag, including between text rows.
    pub top: Option<f64>,
    pub motion: Option<ScrollMotion>,
}

impl ScrollbarDrag {
    pub(crate) fn destination(self, bar: VerticalScrollbar, row: u16) -> usize {
        // A terminal cell can represent many rows. Returning to the grab
        // position should restore the exact starting offset, even between ticks.
        if bar.track == self.bar.track
            && bar.max_scroll == self.bar.max_scroll
            && row == self.bar.thumb.y + self.grab
        {
            self.bar.offset
        } else {
            bar.offset_at(row, self.grab)
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ScrollMotion {
    pub from: usize,
    pub destination: usize,
    pub started: Instant,
    pub due: Instant,
}

/// Compute line breaks with the final gutter width. A lower bound avoids
/// measuring large documents twice when overflow is already certain.
pub(crate) fn wrapped_layout<T>(
    area: Rect,
    minimum_rows: usize,
    measure: impl Fn(usize) -> (T, usize),
) -> (T, usize) {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    if width < 4 || height == 0 {
        return measure(width);
    }
    if minimum_rows <= height {
        let layout = measure(width);
        if layout.1 <= height {
            return layout;
        }
    }
    measure(width - 1)
}

impl From<ScrollPane> for ScrollTarget {
    fn from(pane: ScrollPane) -> Self {
        Self::Pane(pane)
    }
}

impl RenderContext<'_> {
    /// Keep a scrollbar-scrolled viewport independent of `selected` until
    /// selection changes; keep wheel/keyboard viewports anchored around `selected`.
    pub fn list_scrollbar(
        &mut self,
        frame: &mut Frame<'_>,
        area: Rect,
        total: usize,
        selected: usize,
        target: ScrollTarget,
    ) -> (Rect, usize, usize) {
        self.render_list_scrollbar(frame, area, total, selected, target, false)
    }

    /// Like [`Self::list_scrollbar`], also registering a `HitTarget::ScrollBody`
    /// over `area` so wheel events anywhere inside the list body route to `target`.
    pub fn list_scrollbar_with_body(
        &mut self,
        frame: &mut Frame<'_>,
        area: Rect,
        total: usize,
        selected: usize,
        target: ScrollTarget,
    ) -> (Rect, usize, usize) {
        self.render_list_scrollbar(frame, area, total, selected, target, true)
    }

    fn render_list_scrollbar(
        &mut self,
        frame: &mut Frame<'_>,
        area: Rect,
        total: usize,
        selected: usize,
        target: ScrollTarget,
        register_body: bool,
    ) -> (Rect, usize, usize) {
        let page = usize::from(area.height);
        let (selected, min) = crate::views::list_viewport(total, selected, page);
        self.record_list_selection(target, selected);
        let max_off = total.saturating_sub(page);
        let offset = match self.list_offsets.and_then(|offsets| offsets.get(&target)) {
            Some(ListViewportOffset::Free { offset, anchor })
                if anchor.is_none_or(|a| a == selected) =>
            {
                (*offset).min(max_off)
            }
            Some(entry) => entry.offset().clamp(min, selected.min(max_off)),
            None => min,
        };
        (
            self.render_scrollbar(
                frame,
                area,
                ScrollbarSpec {
                    total,
                    offset,
                    page,
                    target,
                    register_body,
                },
            ),
            selected,
            offset,
        )
    }

    /// Draw and register only the overflowing body. Callers use the returned
    /// width for both rendering and hit testing, leaving headers and footers intact.
    #[must_use]
    pub fn scrollbar(
        &mut self,
        frame: &mut Frame<'_>,
        area: Rect,
        total: usize,
        offset: usize,
        target: impl Into<ScrollTarget>,
    ) -> Rect {
        self.render_scrollbar(
            frame,
            area,
            ScrollbarSpec {
                total,
                offset,
                page: usize::from(area.height),
                target: target.into(),
                register_body: false,
            },
        )
    }

    /// Like [`Self::scrollbar`], using an explicit logical page size (e.g.
    /// two-line list rows where `page = area.height / 2`).
    #[must_use]
    pub fn scrollbar_with_page(
        &mut self,
        frame: &mut Frame<'_>,
        area: Rect,
        total: usize,
        offset: usize,
        page: usize,
        target: impl Into<ScrollTarget>,
    ) -> Rect {
        self.render_scrollbar(
            frame,
            area,
            ScrollbarSpec {
                total,
                offset,
                page: page.max(1),
                target: target.into(),
                register_body: false,
            },
        )
    }

    /// Like [`Self::scrollbar`], also registering a `HitTarget::ScrollBody`
    /// over `area` so wheel events anywhere inside the pane route to `target`.
    #[must_use]
    pub fn scrollbar_with_body(
        &mut self,
        frame: &mut Frame<'_>,
        area: Rect,
        total: usize,
        offset: usize,
        target: impl Into<ScrollTarget>,
    ) -> Rect {
        self.render_scrollbar(
            frame,
            area,
            ScrollbarSpec {
                total,
                offset,
                page: usize::from(area.height),
                target: target.into(),
                register_body: true,
            },
        )
    }

    fn render_scrollbar(&mut self, frame: &mut Frame<'_>, area: Rect, spec: ScrollbarSpec) -> Rect {
        let Some(mut bar) = VerticalScrollbar::new(area, spec.total, spec.offset, spec.page) else {
            return area;
        };
        if let Some(drag) = self.scrollbar_drag
            && drag.target == spec.target
            && drag.bar.track.x == bar.track.x
            && drag.bar.track.y == bar.track.y
            && let Some(top) = drag.top
        {
            bar.set_top(top);
        }
        bar.render(frame, self.theme);
        // Stay in the owning pane's layer, below any subsequent overlay.
        let z = self
            .hit_registry
            .hit_test(bar.track.x, bar.track.y)
            .map_or(1, |r| r.z_index.saturating_add(1));
        if spec.register_body {
            self.hit_registry
                .register(area, z, HitTarget::ScrollBody(spec.target, bar));
        }
        self.hit_registry
            .register(bar.track, z, HitTarget::Scrollbar(spec.target, bar));
        Rect {
            width: area.width - 1,
            ..area
        }
    }
}

struct ScrollbarSpec {
    total: usize,
    offset: usize,
    page: usize,
    target: ScrollTarget,
    register_body: bool,
}

/// Round intermediate positions, but reserve the last step for the actual end.
pub(crate) fn scroll_indicator(scroll: usize, max_scroll: usize, steps: usize) -> usize {
    if max_scroll == 0 || steps == 0 {
        return 0;
    }
    if scroll >= max_scroll {
        return steps;
    }
    let scaled = scroll as u128 * steps as u128 + (max_scroll / 2) as u128;
    ((scaled / max_scroll as u128) as usize).min(steps - 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerticalScrollbar {
    pub track: Rect,
    thumb: Rect,
    fraction: u8,
    // 1/1024 cell resolves even the largest supported terminal cell.
    pub(crate) top_units: u32,
    pub max_scroll: usize,
    pub offset: usize,
    pub page: usize,
}

impl VerticalScrollbar {
    /// The last column of an overflowing pane, including its text rows only.
    fn new(area: Rect, total: usize, scroll: usize, page: usize) -> Option<Self> {
        let h = usize::from(area.height);
        if area.width < 4 || h == 0 || total <= page {
            return None;
        }
        let max_scroll = total - page;
        let thumb_h = (h * page / total).max(1);
        let travel = (h - thumb_h) * 8;
        let top = scroll_indicator(scroll, max_scroll, travel);
        // Distinguish the first movement from the exact start, even in large logs.
        let top = top.max(usize::from(scroll > 0 && travel > 0));
        let track = Rect::new(area.right() - 1, area.y, 1, area.height);
        let thumb = Rect::new(track.x, track.y + (top / 8) as u16, 1, thumb_h as u16);
        Some(Self {
            track,
            thumb,
            fraction: (top % 8) as u8,
            top_units: scroll_indicator(scroll, max_scroll, (h - thumb_h) * SUBCELL_UNITS as usize)
                as u32,
            max_scroll,
            offset: scroll.min(max_scroll),
            page,
        })
    }

    pub(crate) fn travel(self) -> f64 {
        f64::from(self.track.height - self.thumb.height)
    }

    fn set_top(&mut self, top: f64) {
        self.top_units = (top.clamp(0., self.travel()) * f64::from(SUBCELL_UNITS)).round() as u32;
        let eighths = (self.top_units + SUBCELL_UNITS / 16) / (SUBCELL_UNITS / 8);
        self.thumb.y = self.track.y + (eighths / 8) as u16;
        self.fraction = (eighths % 8) as u8;
    }

    /// Returns a copy repositioned to the track click's target offset so a
    /// subsequent drag back over the click row restores the clicked position.
    pub(crate) fn at_click(mut self, row: u16, grab: u16, offset: usize) -> Self {
        self.thumb.y = self.thumb_top(row, grab);
        self.fraction = 0;
        self.offset = offset.min(self.max_scroll);
        self
    }

    pub fn render(self, frame: &mut Frame<'_>, theme: &ThemePalette) {
        // Only the line changes weight and brightness. Keep the whole gutter
        // clickable without filling the background of a partial thumb cell.
        let track = Style::default()
            .fg(theme.border_splitter)
            .bg(theme.bg_panel);
        let thumb = Style::default().fg(theme.fg_muted).bg(theme.bg_panel);
        let fraction = self.fraction;
        let buf = frame.buffer_mut();
        for y in self.track.y..self.track.bottom() {
            let cell = &mut buf[(self.track.x, y)];
            if fraction > 0 && y == self.thumb.y {
                cell.set_symbol("╽")
                    .set_style(track.fg(edge_color(theme, 8 - fraction)));
            } else if fraction > 0 && y == self.thumb.bottom() {
                cell.set_symbol("╿")
                    .set_style(track.fg(edge_color(theme, fraction)));
            } else if (self.thumb.y..self.thumb.bottom()).contains(&y) {
                cell.set_symbol("┃").set_style(thumb);
            } else {
                cell.set_symbol("│").set_style(track);
            }
        }
    }

    /// Grab the thumb at the pointer, or center it on a track click.
    pub fn grab(self, row: u16) -> (u16, Option<usize>) {
        if (self.thumb.y..self.thumb.bottom()).contains(&row)
            || (self.fraction > 0 && row == self.thumb.bottom())
        {
            (row - self.thumb.y, None)
        } else {
            let grab = self.thumb.height / 2;
            (grab, Some(self.offset_at(row, grab)))
        }
    }

    fn thumb_top(self, row: u16, grab: u16) -> u16 {
        row.saturating_sub(grab.min(self.thumb.height - 1))
            .clamp(self.track.y, self.track.bottom() - self.thumb.height)
    }

    pub fn offset_at(self, row: u16, grab: u16) -> usize {
        let travel = usize::from(self.track.height - self.thumb.height);
        let top = self.thumb_top(row, grab) - self.track.y;
        scroll_indicator(usize::from(top), travel, self.max_scroll)
    }
}

fn edge_color(theme: &ThemePalette, eighths: u8) -> Color {
    let rgb = |color| match color {
        Color::Rgb(r, g, b) => Some((r, g, b)),
        Color::Indexed(index @ 16..) => Some(crate::theme::color::xterm_rgb(index)),
        _ => None,
    };
    let (Some((r, g, b)), Some((tr, tg, tb))) = (rgb(theme.border_splitter), rgb(theme.fg_muted))
    else {
        return theme.fg_muted;
    };
    let blend = |a: u8, b: u8| {
        ((u16::from(a) * u16::from(8 - eighths) + u16::from(b) * u16::from(eighths) + 4) / 8) as u8
    };
    crate::theme::to_color((blend(r, tr), blend(g, tg), blend(b, tb)), theme.true_color)
}
