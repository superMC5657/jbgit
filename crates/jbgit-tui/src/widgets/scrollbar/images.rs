//! Post-overlay raster pass. A covered track retains its normal Unicode cells.
//! Cache only one narrow image per visible scrollbar, never the document.
use ratatui::{buffer::Buffer, layout::Rect};

use crate::app::RenderContext;
use crate::graph::{
    renderer::{CellPixelSize, GraphicsProtocol, ResolvedGraphBackend},
    vector::{encode, kitty_id_color, painter::Rgb},
};

use super::{SUBCELL_UNITS, ScrollbarWidth, VerticalScrollbar};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Strip {
    protocol: GraphicsProtocol,
    track: Rect,
    width: u32,
    thumb_width: ScrollbarWidth,
    cell_height: u32,
    height: u32,
    top: u32,
    length: u32,
    fg: Rgb,
    track_fg: Rgb,
    bg: Rgb,
}

impl Strip {
    fn new(
        bar: VerticalScrollbar,
        cell: CellPixelSize,
        protocol: GraphicsProtocol,
        ctx: &RenderContext<'_>,
    ) -> Option<Self> {
        let track = bar.track;
        let width = u32::from(cell.width);
        let mut height = u32::from(track.height) * u32::from(cell.height);
        if protocol == GraphicsProtocol::Sixel {
            height -= height % 6;
        }
        if height == 0
            || u64::from(width) * u64::from(height) > 1_048_576
            || (protocol == GraphicsProtocol::Kitty
                && usize::from(track.height) > encode::KITTY_DIACRITICS.len())
        {
            return None;
        }
        let length = (u32::from(bar.thumb.height) * u32::from(cell.height)).min(height);
        let units = u64::from(SUBCELL_UNITS);
        let top = ((u64::from(bar.top_units) * u64::from(cell.height) + units / 2) / units) as u32;
        Some(Self {
            protocol,
            track,
            width,
            thumb_width: bar.thumb_width,
            cell_height: u32::from(cell.height),
            height,
            top: top.min(height - length),
            length,
            fg: Rgb::from_color(ctx.theme.fg_muted, Rgb(128, 128, 128)),
            track_fg: Rgb::from_color(ctx.theme.border_splitter, Rgb(64, 64, 64)),
            bg: Rgb::from_color(ctx.theme.bg_panel, Rgb(32, 32, 32)),
        })
    }

    fn paint(self, pixels: &mut Vec<u8>) {
        pixels.clear();
        let normal = self.width.div_ceil(4);
        let track_stroke = (normal / 2).max(1);
        let stroke = match self.thumb_width {
            ScrollbarWidth::Thin => track_stroke,
            ScrollbarWidth::Normal => normal,
            ScrollbarWidth::Wide => self.width,
        };
        let left = (self.width - stroke) / 2;
        let track_left = (self.width - track_stroke) / 2;
        for y in 0..self.height {
            let active = (self.top..self.top + self.length).contains(&y);
            for x in 0..self.width {
                let Rgb(r, g, b) = if active && (left..left + stroke).contains(&x) {
                    self.fg
                } else if !active && (track_left..track_left + track_stroke).contains(&x) {
                    self.track_fg
                } else {
                    self.bg
                };
                pixels.extend_from_slice(&[r, g, b, 255]);
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct ScrollbarImages {
    active: Vec<(Strip, u32)>,
    rgba: Vec<u8>,
    png: Vec<u8>,
    b64: Vec<u8>,
    sixel: encode::SixelScratch,
}

impl ScrollbarImages {
    /// Include both partially painted rows when grabbing a pixel thumb.
    pub fn thumb_rows(&self, track: Rect) -> Option<std::ops::Range<u16>> {
        let (strip, _) = self.active.iter().find(|(s, _)| s.track == track)?;
        let first = strip.top / strip.cell_height;
        let end = (strip.top + strip.length).div_ceil(strip.cell_height);
        Some(track.y + first as u16..track.y + end as u16)
    }

    pub fn clear(&mut self, out: &mut Vec<u8>) {
        self.truncate(0, out);
    }

    fn truncate(&mut self, len: usize, out: &mut Vec<u8>) {
        for (_, id) in self.active.drain(len..) {
            if id != 0 {
                encode::kitty_delete(id, out);
            }
        }
    }

    pub fn finish(
        &mut self,
        buf: &mut Buffer,
        ctx: &RenderContext<'_>,
        backend: ResolvedGraphBackend,
        out: &mut Vec<u8>,
    ) {
        let ResolvedGraphBackend::Vector { protocol, cell_px } = backend else {
            self.clear(out);
            return;
        };
        let mut count = 0;
        for bar in ctx.hit_registry.scrollbars() {
            let track = bar.track;
            // Do not put a bitmap on top of a later modal, border, tooltip, or menu:
            // verify both hit-test ownership (catches higher-z borders that also draw
            // `│` on `bg_panel`) and untouched buffer cells.
            if !(track.y..track.bottom()).all(|y| {
                ctx.hit_registry
                    .hit_test(track.x, y)
                    .is_some_and(|r| {
                        matches!(r.target, crate::hit_test::HitTarget::Scrollbar(_, hit) if hit.track == track)
                    })
                    && buf.cell((track.x, y)).is_some_and(|c| {
                        c.symbol() == bar.symbol(y) && c.bg == ctx.theme.bg_panel
                    })
            }) {
                continue;
            }
            let Some(strip) = Strip::new(bar, cell_px, protocol, ctx) else {
                continue;
            };
            let old = self.active.get(count).copied();
            let id = if let Some((previous, id)) = old
                && previous == strip
            {
                id
            } else {
                let prev = old.map_or(0, |(_, id)| id);
                let Some(id) = self.emit(strip, count, prev, out) else {
                    continue;
                };
                if prev != 0 {
                    encode::kitty_delete(prev, out);
                }
                if count == self.active.len() {
                    self.active.push((strip, id));
                } else {
                    self.active[count] = (strip, id);
                }
                id
            };
            let mut symbol = [0; 16];
            for y in track.y..track.bottom() {
                let c = &mut buf[(track.x, y)];
                c.reset();
                c.set_bg(ctx.theme.bg_panel);
                if id != 0 {
                    c.set_symbol(encode::kitty_placeholder_into(&mut symbol, y - track.y, 0));
                    c.set_fg(kitty_id_color(id));
                } else {
                    c.set_fg(crate::graph::vector::OVERLAY_MARKER_FG);
                }
            }
            count += 1;
        }
        self.truncate(count, out);
    }

    fn emit(&mut self, strip: Strip, slot: usize, prev: u32, out: &mut Vec<u8>) -> Option<u32> {
        strip.paint(&mut self.rgba);
        let track = strip.track;
        if strip.protocol != GraphicsProtocol::Sixel
            && !encode::encode_png(&self.rgba, strip.width, strip.height, &mut self.png)
        {
            return None;
        }
        if strip.protocol == GraphicsProtocol::Kitty {
            // Two IDs per visible track, outside the DAG renderer's reserved pair.
            let base = 0x4a_50_00 + slot as u32 * 2;
            let id = base + u32::from(prev == base);
            encode::kitty_transmit(&self.png, id, 1, track.height, &mut self.b64, out);
            return Some(id);
        }
        encode::cursor_save_and_move(track.x, track.y, out);
        if strip.protocol == GraphicsProtocol::Sixel {
            encode::encode_sixel(&self.rgba, strip.width, strip.height, &mut self.sixel, out);
        } else {
            encode::iterm2_inline(&self.png, 1, track.height, &mut self.b64, out);
        }
        encode::cursor_restore(out);
        Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hit_test::{HitTarget, HitTestRegistry};
    use crate::theme::{GlyphMode, ThemePalette};
    use crate::widgets::scrollbar::ScrollTarget;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn scrollbar_images_handle_one_pixel_cache_occlusion_and_cleanup() {
        let theme = ThemePalette::darcula(true);
        let colors = theme.branch_color_manager();
        let area = Rect::new(0, 0, 10, 12);
        for protocol in [
            GraphicsProtocol::Kitty,
            GraphicsProtocol::Iterm2,
            GraphicsProtocol::Sixel,
        ] {
            let backend = ResolvedGraphBackend::Vector {
                protocol,
                cell_px: CellPixelSize {
                    width: 9,
                    height: 24,
                },
            };
            let mut images = ScrollbarImages::default();
            let render = |images: &mut ScrollbarImages, top: f64, cover: bool, width| {
                let mut terminal = Terminal::new(TestBackend::new(10, 12)).unwrap();
                let mut hits = HitTestRegistry::new();
                let ctx = RenderContext::minimal(&theme, GlyphMode::Unicode, &colors, &mut hits);
                let mut out = Vec::new();
                terminal
                    .draw(|f| {
                        let mut bar = VerticalScrollbar::new(area, 240, 0, 12).unwrap();
                        bar.set_top(top);
                        bar.thumb_width = width;
                        bar.render(f, &theme);
                        ctx.hit_registry.register(
                            bar.track,
                            1,
                            HitTarget::Scrollbar(ScrollTarget::Log, bar),
                        );
                        if cover {
                            f.buffer_mut()[(9, 5)].set_symbol("X");
                        }
                        images.finish(f.buffer_mut(), &ctx, backend, &mut out);
                        if cover {
                            assert_eq!(f.buffer_mut()[(9, 5)].symbol(), "X");
                        }
                    })
                    .unwrap();
                out
            };
            for (width, expected) in [(ScrollbarWidth::Thin, 1), (ScrollbarWidth::Wide, 9)] {
                assert!(!render(&mut images, 0., false, width).is_empty());
                let Rgb(r, g, b) = images.active[0].0.fg;
                let (row, _) = images.rgba[..9 * 4].as_chunks::<4>();
                let painted = row.iter().filter(|pixel| **pixel == [r, g, b, 255]).count();
                assert_eq!(painted, expected);
            }
            let render = |images: &mut ScrollbarImages, top, cover| {
                render(images, top, cover, ScrollbarWidth::Normal)
            };
            assert!(!render(&mut images, 0., false).is_empty());
            // Nine-pixel cell: three centered thumb pixels on active rows, and a
            // centered 1-pixel track line on inactive rows.
            let Rgb(r, g, b) = images.active[0].0.fg;
            let Rgb(tr, tg, tb) = images.active[0].0.track_fg;
            let (row, _) = images.rgba[..9 * 4].as_chunks::<4>();
            let stroke: Vec<_> = row
                .iter()
                .enumerate()
                .filter_map(|(x, pixel)| (*pixel == [r, g, b, 255]).then_some(x))
                .collect();
            assert_eq!(stroke, [3, 4, 5]);
            let inactive_row_start = (images.active[0].0.length as usize) * 9 * 4;
            let (inactive_row, _) =
                images.rgba[inactive_row_start..inactive_row_start + 9 * 4].as_chunks::<4>();
            let track_px: Vec<_> = inactive_row
                .iter()
                .enumerate()
                .filter_map(|(x, pixel)| (*pixel == [tr, tg, tb, 255]).then_some(x))
                .collect();
            assert_eq!(track_px, [4]);
            assert!(render(&mut images, 0., false).is_empty());
            assert!(!render(&mut images, 1. / 24., false).is_empty());
            assert_eq!(images.active[0].0.top, 1);
            let bar = VerticalScrollbar::new(area, 240, 0, 12).unwrap();
            let rows = images.thumb_rows(bar.track);
            assert_eq!(rows, Some(0..2));
            let (drag, jump) = super::super::ScrollbarDrag::start(ScrollTarget::Log, bar, 1, rows);
            assert_eq!((drag.grab, jump), (1, None));
            assert_eq!(drag.destination(bar, 1), 0);
            assert_eq!(drag.destination(bar, 2), bar.offset_at(1, 0));
            let cleanup = render(&mut images, 1. / 24., true);
            assert!(images.thumb_rows(bar.track).is_none());
            let (_, click_jump) =
                super::super::ScrollbarDrag::start(ScrollTarget::Log, bar, 1, None);
            assert!(click_jump.is_some());
            assert!(images.active.is_empty());
            assert_eq!(!cleanup.is_empty(), protocol == GraphicsProtocol::Kitty);
            // A higher-z modal border drawing `│` with `bg_panel` over the track
            // must also occlude the underlying bitmap scrollbar.
            {
                let mut terminal = Terminal::new(TestBackend::new(10, 12)).unwrap();
                let mut hits = HitTestRegistry::new();
                let ctx = RenderContext::minimal(&theme, GlyphMode::Unicode, &colors, &mut hits);
                let mut out = Vec::new();
                terminal
                    .draw(|f| {
                        let bar = VerticalScrollbar::new(area, 240, 0, 12).unwrap();
                        bar.render(f, &theme);
                        ctx.hit_registry.register(
                            bar.track,
                            1,
                            HitTarget::Scrollbar(ScrollTarget::Log, bar),
                        );
                        // Higher-z modal border at the same column with `│` + `bg_panel`.
                        ctx.hit_registry
                            .register(Rect::new(9, 2, 1, 8), 20, HitTarget::DialogBody);
                        f.buffer_mut()[(9, 5)]
                            .set_symbol("│")
                            .set_bg(theme.bg_panel);
                        images.finish(f.buffer_mut(), &ctx, backend, &mut out);
                    })
                    .unwrap();
                assert!(images.active.is_empty());
            }
            assert!(!render(&mut images, 11., false).is_empty());
            assert_eq!(images.active[0].0.top, 264);
            let mut out = Vec::new();
            images.clear(&mut out);
            assert_eq!(!out.is_empty(), protocol == GraphicsProtocol::Kitty);
        }
    }

    #[test]
    fn scrollbar_images_hidpi_thin_and_track_scale_with_cell_width() {
        let theme = ThemePalette::darcula(true);
        let colors = theme.branch_color_manager();
        let area = Rect::new(0, 0, 10, 12);
        let backend = ResolvedGraphBackend::Vector {
            protocol: GraphicsProtocol::Kitty,
            cell_px: CellPixelSize {
                width: 16,
                height: 32,
            },
        };
        let mut images = ScrollbarImages::default();
        for (width, expected_thumb) in [
            (ScrollbarWidth::Thin, 2),
            (ScrollbarWidth::Normal, 4),
            (ScrollbarWidth::Wide, 16),
        ] {
            let mut terminal = Terminal::new(TestBackend::new(10, 12)).unwrap();
            let mut hits = HitTestRegistry::new();
            let ctx = RenderContext::minimal(&theme, GlyphMode::Unicode, &colors, &mut hits);
            let mut out = Vec::new();
            terminal
                .draw(|f| {
                    let mut bar = VerticalScrollbar::new(area, 240, 0, 12).unwrap();
                    bar.thumb_width = width;
                    bar.render(f, &theme);
                    ctx.hit_registry.register(
                        bar.track,
                        1,
                        HitTarget::Scrollbar(ScrollTarget::Log, bar),
                    );
                    images.finish(f.buffer_mut(), &ctx, backend, &mut out);
                })
                .unwrap();
            let Rgb(r, g, b) = images.active[0].0.fg;
            let Rgb(tr, tg, tb) = images.active[0].0.track_fg;
            let (thumb_row, _) = images.rgba[..16 * 4].as_chunks::<4>();
            let painted_thumb = thumb_row
                .iter()
                .filter(|pixel| **pixel == [r, g, b, 255])
                .count();
            assert_eq!(painted_thumb, expected_thumb);
            let inactive_start = (images.active[0].0.length as usize) * 16 * 4;
            let (rail_row, _) =
                images.rgba[inactive_start..inactive_start + 16 * 4].as_chunks::<4>();
            let painted_rail = rail_row
                .iter()
                .filter(|pixel| **pixel == [tr, tg, tb, 255])
                .count();
            assert_eq!(painted_rail, 2);
        }
    }
}
