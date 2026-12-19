use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::app::{RenderContext, ScrollPane};
use crate::config::ScrollbarWidth;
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
    anchor_row: u16,
    // Rendering precision is independent of mouse input precision.
    pixel_thumb: bool,
    pub row: u16,
    pub offset: usize,
    /// Continuous track position during a pixel drag, including between text rows.
    pub top: Option<f64>,
    pub motion: Option<ScrollMotion>,
}

impl ScrollbarDrag {
    /// Start a drag by grabbing the visible thumb or jumping to a track click.
    pub(crate) fn start(
        target: ScrollTarget,
        bar: VerticalScrollbar,
        row: u16,
        pixel_rows: Option<std::ops::Range<u16>>,
    ) -> (Self, Option<usize>) {
        let pixel_thumb = pixel_rows.is_some();
        let rows = pixel_rows.unwrap_or(bar.thumb.y..bar.thumb.bottom());
        let (grab, jump, anchored) = if rows.contains(&row) {
            (row - rows.start, None, bar)
        } else {
            let grab = bar.thumb.height / 2;
            let offset = bar.offset_at(row, grab);
            (grab, Some(offset), bar.at_click(row, grab, offset))
        };
        let drag = Self {
            target,
            bar: anchored,
            grab,
            anchor_row: row,
            pixel_thumb,
            row,
            offset: anchored.offset,
            top: None,
            motion: None,
        };
        (drag, jump)
    }

    pub(crate) fn destination(self, bar: VerticalScrollbar, row: u16) -> usize {
        if bar.track != self.bar.track || bar.max_scroll != self.bar.max_scroll {
            return bar.offset_at(row, self.grab);
        }
        // A terminal cell can represent many rows. Returning to the grab
        // position should restore the exact starting offset, even between ticks.
        if row == self.anchor_row {
            return self.bar.offset;
        }
        if !self.pixel_thumb
            || (self.bar.top_units.is_multiple_of(SUBCELL_UNITS) && self.grab < bar.thumb.height)
        {
            return bar.offset_at(row, self.grab);
        }
        if row <= bar.track.y && row < self.anchor_row {
            return 0;
        }
        if row >= bar.track.bottom().saturating_sub(1) && row > self.anchor_row {
            return bar.max_scroll;
        }
        let travel = usize::from(bar.track.height - bar.thumb.height);
        let travel_units = travel * SUBCELL_UNITS as usize;
        let delta = i64::from(row) - i64::from(self.anchor_row);
        let top_units = (i64::from(self.bar.top_units) + delta * i64::from(SUBCELL_UNITS))
            .clamp(0, travel_units as i64) as usize;
        scroll_indicator(top_units, travel_units, bar.max_scroll)
    }

    pub(crate) fn precise_top(self, bar: VerticalScrollbar, start: usize, delta: f64) -> f64 {
        let travel = bar.travel();
        let origin = travel * start as f64 / self.bar.max_scroll as f64;
        // Preserve the exact offset at rest. Over the first cell of motion,
        // align to the drawn text thumb so one visible cell can reach the end.
        let top = if self.pixel_thumb || bar.track != self.bar.track {
            origin + delta
        } else {
            let visible = scroll_indicator(start, self.bar.max_scroll, travel as usize) as f64;
            origin + (visible - origin) * delta.abs().min(1.) + delta
        };
        top.clamp(0., travel)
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
        if let Some(config) = self.config {
            bar.thumb_width = config.jbgit.layout.scrollbar_width;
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
    thumb_width: ScrollbarWidth,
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
        let travel = h - thumb_h;
        let top = scroll_indicator(scroll, max_scroll, travel);
        let track = Rect::new(area.right() - 1, area.y, 1, area.height);
        let thumb = Rect::new(track.x, track.y + top as u16, 1, thumb_h as u16);
        Some(Self {
            track,
            thumb,
            thumb_width: ScrollbarWidth::default(),
            top_units: scroll_indicator(scroll, max_scroll, travel * SUBCELL_UNITS as usize) as u32,
            max_scroll,
            offset: scroll.min(max_scroll),
            page,
        })
    }

    pub(crate) fn travel(self) -> f64 {
        f64::from(self.track.height - self.thumb.height)
    }

    fn set_top(&mut self, top: f64) {
        // Keep the whole-cell `thumb.y` synced to the actual content `offset` so
        // text-mode pixel drags never create a bottom dead zone or jump on release.
        self.top_units = (top.clamp(0., self.travel()) * f64::from(SUBCELL_UNITS)).round() as u32;
    }

    /// Returns a copy repositioned to the track click's target offset so a
    /// subsequent drag back over the click row restores the clicked position.
    fn at_click(mut self, row: u16, grab: u16, offset: usize) -> Self {
        self.thumb.y = self.thumb_top(row, grab);
        self.top_units = u32::from(self.thumb.y - self.track.y) * SUBCELL_UNITS;
        self.offset = offset.min(self.max_scroll);
        self
    }

    fn symbol(self, row: u16) -> &'static str {
        if !(self.thumb.y..self.thumb.bottom()).contains(&row) {
            return "│";
        }
        match self.thumb_width {
            ScrollbarWidth::Thin => "│",
            ScrollbarWidth::Normal => "┃",
            ScrollbarWidth::Wide => "█",
        }
    }

    pub fn render(self, frame: &mut Frame<'_>, theme: &ThemePalette) {
        // Draw whole cells at a constant weight. Half-heavy line glyphs change
        // both ends of the thumb on every fractional step, even within one row.
        let track = Style::default()
            .fg(theme.border_splitter)
            .bg(theme.bg_panel);
        let thumb = Style::default().fg(theme.fg_muted).bg(theme.bg_panel);
        let buf = frame.buffer_mut();
        for y in self.track.y..self.track.bottom() {
            let style = if (self.thumb.y..self.thumb.bottom()).contains(&y) {
                thumb
            } else {
                track
            };
            buf[(self.track.x, y)]
                .set_symbol(self.symbol(y))
                .set_style(style);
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

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn scrollbar_mid_scroll_keeps_a_solid_constant_length_thumb() {
        let theme = ThemePalette::darcula(true);
        let mut terminal = Terminal::new(TestBackend::new(4, 12)).unwrap();
        for offset in 0..=12 {
            let bar = VerticalScrollbar::new(Rect::new(0, 0, 4, 12), 24, offset, 12).unwrap();
            let frame = terminal.draw(|f| bar.render(f, &theme)).unwrap();
            let column: String = (0..12).map(|y| frame.buffer[(3, y)].symbol()).collect();
            assert!(column.contains("┃┃┃┃┃┃"), "offset {offset}: {column}");
            for y in 0..12 {
                let cell = &frame.buffer[(3, y)];
                if (bar.thumb.y..bar.thumb.bottom()).contains(&y) {
                    assert_eq!((cell.symbol(), cell.fg), ("┃", theme.fg_muted));
                } else {
                    assert_eq!((cell.symbol(), cell.fg), ("│", theme.border_splitter));
                }
            }
        }
    }

    #[test]
    fn scrollbar_set_top_keeps_text_thumb_synced_to_offset_without_release_jump() {
        let area = Rect::new(0, 0, 4, 12);
        // Content already at 100% bottom during a pixel drag must render at the bottom cell.
        for (total, offset, top) in [(17, 5, 3.7), (13, 1, 0.6), (24, 5, 2.49)] {
            let released = VerticalScrollbar::new(area, total, offset, 12).unwrap();
            let mut dragging = released;
            dragging.set_top(top);
            assert_eq!(dragging.thumb, released.thumb);
            assert_eq!(
                dragging.top_units,
                (top.clamp(0., dragging.travel()) * f64::from(SUBCELL_UNITS)).round() as u32
            );
        }
    }

    #[test]
    fn scrollbar_text_drag_reaches_bottom_from_the_visible_penultimate_row() {
        let area = Rect::new(2, 3, 10, 12);
        // The Log uses one row per item, Remotes uses two. Both thumbs round up.
        for (total, page, offset) in [(36, 12, 20), (8, 6, 1)] {
            let bar = VerticalScrollbar::new(area, total, offset, page).unwrap();
            assert_eq!(bar.thumb.bottom() + 1, area.bottom());
            for row in bar.thumb.y..bar.thumb.bottom() {
                let (drag, jump) = ScrollbarDrag::start(ScrollTarget::Log, bar, row, None);
                assert_eq!(jump, None);
                assert_eq!(drag.destination(bar, row + 1), bar.max_scroll);
                assert_eq!(drag.destination(bar, row), offset);
                assert_eq!(drag.destination(bar, row - (bar.thumb.y - area.y)), 0);
                assert_eq!(drag.precise_top(bar, offset, 1.), bar.travel());
                let start = bar.travel() * offset as f64 / bar.max_scroll as f64;
                assert_eq!(drag.precise_top(bar, offset, 0.), start);
                assert!((start..bar.travel()).contains(&drag.precise_top(bar, offset, 0.5)));
            }
        }
    }

    #[test]
    fn scrollbar_pixel_grab_straddling_rows_drags_proportionally_and_reaches_bounds() {
        let area = Rect::new(0, 0, 10, 12);
        // scroll = 105 -> top ≈ 5.065 (22px in row 5, 2px in row 6).
        let bar_low = VerticalScrollbar::new(area, 240, 105, 12).unwrap();
        let (drag, jump) = ScrollbarDrag::start(ScrollTarget::Log, bar_low, 6, Some(5..7));
        assert_eq!((drag.grab, jump), (1, None));
        assert_eq!(drag.destination(bar_low, 6), 105);
        assert_eq!(drag.destination(bar_low, 7), 126);
        assert_eq!(drag.destination(bar_low, 5), 84);
        assert_eq!(drag.destination(bar_low, 0), 0);
        assert_eq!(drag.destination(bar_low, 11), bar_low.max_scroll);

        // scroll = 123 -> top ≈ 5.933 (2px in row 5, 22px in row 6).
        let bar_high = VerticalScrollbar::new(area, 240, 123, 12).unwrap();
        for click_row in [5, 6] {
            let (drag, jump) =
                ScrollbarDrag::start(ScrollTarget::Log, bar_high, click_row, Some(5..7));
            assert!(jump.is_none());
            assert_eq!(drag.destination(bar_high, click_row), 123);
            assert_eq!(drag.destination(bar_high, click_row + 1), 144);
            assert_eq!(drag.destination(bar_high, click_row - 1), 102);
            assert_eq!(drag.destination(bar_high, 0), 0);
            assert_eq!(drag.destination(bar_high, 11), bar_high.max_scroll);
        }
    }
}
