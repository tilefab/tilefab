//! Where the inline viewport goes after a resize: the cursor position queried or estimated,
//! and the area and row it gives.

use std::io::{self, Write};

use super::{Terminal, max_viewport_height};
use crate::backend::ClearType;
use tilefab_core::layout::{Position, Rect, Size};

impl<W: Write> Terminal<W> {
    /// Where the viewport goes after the screen changed to `size`, from the cursor position
    /// (see [`Terminal::cursor_after_resize`], whose `None` this returns), with a `debug`
    /// event recording the decision, and the row of the real cursor when the terminal
    /// reported it (`None` when estimated). Writes nothing.
    pub(super) fn area_after_resize(&mut self, size: Size) -> Option<(Rect, Option<u16>)> {
        let cursor = self.cursor_after_resize(size)?;
        let area = self.resized_area(size, cursor.position);
        tracing::debug!(
            old_size = ?self.screen,
            new_size = ?size,
            cursor = ?cursor.position,
            queried = cursor.queried,
            old_area = ?self.area,
            new_area = ?area,
            "inline viewport repositioned after a resize"
        );
        // The real cursor is on the row the terminal reported, unless `lowest_top` put the
        // viewport lower than that reply says (a reply sent before the terminal pulled lines
        // back from its scrollback): where the cursor stands then is a guess, and the next
        // move is absolute.
        let reply_top = i32::from(cursor.position.y) - self.cursor_offset();
        let row = (cursor.queried && i32::from(area.y) <= reply_top).then_some(cursor.position.y);
        Some((area, row))
    }

    /// Cursor position after a resize: queried from the terminal, or estimated if the query
    /// fails, so that a terminal that does not reply in time does not stop the application.
    ///
    /// `None` when the reply falls below the screen of `size`: the emulator has already
    /// resized to a size the pty does not report yet (another resize event is on its way),
    /// and placing the viewport on the reported screen could erase lines. The resize is put
    /// off to the next `draw`, once for a given size: if the same size comes back with a reply
    /// still below it, the reply is used anyway (limited to the screen), so that a terminal
    /// with a lasting mismatch is still drawn.
    fn cursor_after_resize(&mut self, size: Size) -> Option<ResizeCursor> {
        match self.backend.cursor_position() {
            Ok(position) if position.y >= size.height => {
                if self.stale_size == Some(size) {
                    self.stale_size = None;
                    Some(ResizeCursor {
                        position: Position::new(position.x, size.height.saturating_sub(1)),
                        queried: true,
                    })
                } else {
                    tracing::debug!(
                        size = ?size,
                        cursor = ?position,
                        "cursor beyond the screen after a resize; redraw put off"
                    );
                    self.stale_size = Some(size);
                    None
                }
            }
            Ok(position) => {
                self.stale_size = None;
                Some(ResizeCursor {
                    position,
                    queried: true,
                })
            }
            Err(error) => {
                self.stale_size = None;
                let estimate = self.estimated_cursor(size);
                tracing::warn!(
                    "cursor position query failed after resize ({error}); \
                     estimating row {}",
                    estimate.y
                );
                Some(ResizeCursor {
                    position: estimate,
                    queried: false,
                })
            }
        }
    }

    /// Best guess of the cursor position on the resized screen, without querying the terminal:
    /// the last known cursor row, limited to the new screen. When the screen grows,
    /// `resized_area` moves a viewport that was at the bottom down to the new bottom; when it
    /// shrinks, the viewport stays on screen, anchored at the bottom.
    fn estimated_cursor(&self, size: Size) -> Position {
        Position::new(0, self.cursor_row.min(size.height.saturating_sub(1)))
    }

    /// Where the viewport goes after a screen size change, the cursor being at `cursor`
    /// (see the module header). Writes nothing: [`Terminal::resize_inline`] moves it there.
    fn resized_area(&self, size: Size, cursor: Position) -> Rect {
        // Never a screen with no rows here (see `draw_inline`).
        let height = self.wanted_height.clamp(1, max_viewport_height(size));
        let bottom_top = size.height.saturating_sub(height);
        let top = (i32::from(cursor.y) - self.cursor_offset()).clamp(0, i32::from(u16::MAX));
        let top = u16::try_from(top)
            .unwrap_or(u16::MAX)
            .max(self.lowest_top(size));
        Rect::new(0, top.min(bottom_top), size.width, height)
    }

    /// Where the real cursor stands relative to the viewport top: the terminal moves them
    /// together, so this offset gives the viewport's row from the cursor's. Negative when the
    /// last write was a line above the viewport (an inserted line, with the cursor hidden).
    fn cursor_offset(&self) -> i32 {
        let row = self.backend.row().unwrap_or(self.cursor_row);
        (i32::from(row) - i32::from(self.area.y)).min(i32::from(self.area.height) - 1)
    }

    /// The lowest row where the viewport top may be after the screen grew to `size`, whatever
    /// the cursor reply says: placing the viewport too low only leaves blank rows or a copy
    /// of the old viewport above it, while placing it too high erases lines printed above it.
    ///
    /// When the screen grows, many terminals (xterm.js, Terminal.app, iTerm2) pull lines
    /// back from the scrollback into the top rows: the content, the viewport included, moves
    /// down. A viewport that was at the bottom of the screen may therefore be at the new
    /// bottom, and a cursor reply that does not include that move yet (the reply and the
    /// reflow race), like the estimate, would put it too high. A viewport with blank rows
    /// below it did not move up. On a screen that did not grow, `0`: no constraint.
    fn lowest_top(&self, size: Size) -> u16 {
        let old = self.screen;
        // After a screen with no rows (see `draw_inline`), the old area says nothing.
        if size.height <= old.height || old.height == 0 {
            return 0;
        }
        if self.area.bottom() == old.height {
            self.area.y + (size.height - old.height)
        } else {
            self.area.y
        }
    }

    /// Move the viewport to `area` (from [`Terminal::resized_area`]) on a screen of `size`,
    /// the real cursor being on `row` (`None`: unknown).
    pub(super) fn resize_inline(
        &mut self,
        size: Size,
        area: Rect,
        row: Option<u16>,
    ) -> io::Result<()> {
        // The relative moves start from the row the terminal reported, in the coordinates it
        // uses right now. Without a reply (the position was estimated), the real cursor may
        // have moved with content the terminal pulled back from its scrollback: the move
        // below is absolute, in the coordinates of the reported size.
        self.backend.set_row(row);
        // `ESC[J` is allowed here: the screen content must be redrawn anyway.
        self.backend.set_cursor_position(0, area.y)?;
        self.backend.clear(ClearType::AfterCursor)?;

        self.screen = size;
        self.wanted_height = area.height;
        self.area = area;
        self.previous.reset_to(area);
        self.cursor_row = area.y;
        Ok(())
    }
}

/// The cursor position used to place the viewport after a resize (see
/// [`Terminal::cursor_after_resize`]).
#[derive(Debug, Clone, Copy)]
struct ResizeCursor {
    position: Position,
    /// `true` when the terminal replied to the query, `false` for an estimate.
    queried: bool,
}
