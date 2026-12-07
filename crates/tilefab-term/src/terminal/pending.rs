//! The rows queued above the inline viewport: `insert_*`, `clear_screen` and the limits of
//! the queue. Nothing is written here: the next `draw` applies them.

use std::collections::VecDeque;
use std::io::Write;

use super::{MAX_PENDING_LINES, Terminal};
use crate::viewport::Viewport;
use tilefab_core::buffer::{Buffer, Cell};
use tilefab_core::convert::saturating_u16;
use tilefab_core::layout::Rect;
use tilefab_core::text::Line;
use tilefab_core::wrap::{render_rows, wrap_lines};

impl<W: Write> Terminal<W> {
    /// Queue one text line for insertion above the inline viewport, wrapped at
    /// [`wrap_width`](Self::wrap_width): the simple way to print a log line. See
    /// [`Terminal::insert_lines`].
    ///
    /// ```no_run
    /// # fn f(terminal: &mut tilefab_term::Terminal<std::io::Stdout>) {
    /// terminal.insert_line("[INFO] build started");
    /// # }
    /// ```
    pub fn insert_line<'a>(&mut self, line: impl Into<Line<'a>>) {
        self.insert_lines([line]);
    }

    /// Queue text lines for insertion above the inline viewport. Each one (a `&str`, a
    /// `String`, a [`Span`](tilefab_core::Span) or a styled [`Line`]) is wrapped at
    /// [`wrap_width`](Self::wrap_width) (see [`wrap_lines`]), so that a long line is never
    /// cut, even when the screen got narrower since the last `draw`.
    /// Writes nothing: applied on the next `draw`, in the same frame as the height change.
    ///
    /// At most [`MAX_PENDING_LINES`] rows are pending at once: when there are more, the oldest
    /// are dropped, with a warning, and counted by [`take_dropped_rows`](Self::take_dropped_rows).
    /// No effect in fullscreen mode; while the screen has no columns (a pty without a size), the
    /// lines are dropped (each counted as one row). To lose nothing, queue the rows yourself
    /// and hand them over with [`insert_rows`](Self::insert_rows).
    pub fn insert_lines<'a, L: Into<Line<'a>>>(&mut self, lines: impl IntoIterator<Item = L>) {
        let width = self.wrap_width();
        if !matches!(self.viewport, Viewport::Inline(_)) {
            return;
        }
        if width == 0 {
            self.dropped_rows = self.dropped_rows.saturating_add(lines.into_iter().count());
            return;
        }
        let rows = wrap_lines(lines.into_iter().map(Into::into), width);
        let newest = &rows[rows.len().saturating_sub(MAX_PENDING_LINES)..];
        if newest.len() < rows.len() {
            self.dropped_rows = self.dropped_rows.saturating_add(rows.len() - newest.len());
            tracing::warn!(
                "insert_lines: {} wrapped row(s) dropped, at most {MAX_PENDING_LINES} are kept",
                rows.len() - newest.len()
            );
        }
        self.insert_before(saturating_u16(newest.len()), |buf| render_rows(newest, buf));
    }

    /// Queue lines for insertion above the inline viewport. `render` fills a buffer of
    /// `height` rows and screen width. Writes nothing: applied on the next `draw`.
    /// The screen width is the one known at the last `draw`, i.e. `self.area().width`; to
    /// compute `height` for wrapped text, wrap at [`wrap_width`](Self::wrap_width) instead,
    /// which is narrower when the screen shrank since: the next `draw` cuts every row to the
    /// new width.
    /// Lines are stored at that width: if the screen width changes before they are applied,
    /// they are truncated or padded to the new width.
    /// No effect in fullscreen mode, nor while that width is 0: keep the lines and insert them
    /// once `self.area().width` is positive again.
    ///
    /// `height` is capped at [`MAX_PENDING_LINES`], the most lines kept pending: the buffer
    /// then has that many rows, and the rows `render` would draw below them are lost (with a
    /// warning, and counted by [`take_dropped_rows`](Self::take_dropped_rows)). Rendering them
    /// only to drop the oldest would need a buffer of `height` rows. To keep the newest of a
    /// longer text, pass only its last `MAX_PENDING_LINES` rows; to lose nothing, use
    /// [`insert_rows`](Self::insert_rows).
    pub fn insert_before(&mut self, height: u16, render: impl FnOnce(&mut Buffer)) {
        let width = usize::from(self.screen.width);
        if !matches!(self.viewport, Viewport::Inline(_)) || height == 0 || width == 0 {
            return;
        }
        // Rendering more rows would allocate (and keep, as the capacity of `insert`) a buffer
        // of `height` rows only to drop all but `MAX_PENDING_LINES` of them.
        let max = saturating_u16(MAX_PENDING_LINES);
        if height > max {
            self.dropped_rows = self.dropped_rows.saturating_add(usize::from(height - max));
        }
        if height > max && !self.pending_overflowed {
            self.pending_overflowed = true;
            tracing::warn!(
                "insert_before: {height} lines inserted at once, more than {MAX_PENDING_LINES}: \
                 the last ones are dropped"
            );
        }
        let height = height.min(max);
        self.insert
            .reset_to(Rect::new(0, 0, self.screen.width, height));
        let area = self.insert.area();
        render(&mut self.insert);
        if self.insert.area() != area {
            tracing::warn!(
                "insert_before: the render function changed the buffer area: lines ignored"
            );
            return;
        }
        // Cells changed in place may break the pairing of wide characters.
        self.insert.normalize_wide();
        // Lines kept pending by a `draw` on a screen with no rows were queued at the width
        // known before it, which that `draw` may have changed: bring them to the current
        // width (truncated or padded, as `commit` would; it also replaces a wide character
        // clipped at the right edge), so that all pending lines share one width. Rare:
        // the allocation does not matter.
        if !self.pending.is_empty() && self.pending_width != width {
            let queued = std::mem::take(&mut self.pending);
            for row in queued.chunks(self.pending_width.max(1)) {
                self.pending.extend(row.iter().take(width).cloned());
                self.pending.extend(std::iter::repeat_n(
                    Cell::default(),
                    width.saturating_sub(row.len()),
                ));
            }
        }
        self.pending.extend_from_slice(self.insert.content());
        self.pending_width = width;
        // The bound holds even when `draw` is not called for a long time.
        self.limit_pending();
    }

    /// Queue a clear of the visible screen. On the next `draw`, the rows already pending are
    /// written first, then the screen is erased (`ESC[2J`), the viewport moves to the top row,
    /// and the whole viewport is drawn again; rows queued after this call appear below the
    /// cleared top, above the viewport. Rows already printed stay in the terminal history:
    /// the scrollback is not erased.
    ///
    /// Writes nothing until `draw`, and the erase is part of the same synchronized update as
    /// the redraw, so the screen never shows the empty state alone. Afterwards the inline
    /// viewport grows downwards from the top row as rows are inserted above it, until it
    /// reaches the bottom of the screen; then the usual bottom-anchored rules apply. While the
    /// rows queued before the call find no room on screen (a viewport filling the screen),
    /// the clear waits with them. Fullscreen: the next `draw` clears the screen and draws
    /// everything again, like [`clear`](Self::clear).
    pub fn clear_screen(&mut self) {
        match self.viewport {
            Viewport::Fullscreen => self.damaged = true,
            Viewport::Inline(_) => self.clear_requested = Some(self.pending_rows()),
        }
    }

    /// Rows currently waiting to be written above the viewport by the next `draw`.
    #[must_use]
    pub fn pending_rows(&self) -> usize {
        self.pending.len() / self.pending_width.max(1)
    }

    /// Rows that can still be queued without dropping any: [`MAX_PENDING_LINES`] minus
    /// [`pending_rows`](Self::pending_rows). Zero in fullscreen mode and while the screen has
    /// no columns.
    ///
    /// A `draw` that has room on screen for the inserted rows (the viewport does not fill the
    /// screen, and the screen has rows and columns) writes all of them, so the room is back
    /// to `MAX_PENDING_LINES` after it; only a `draw` that fails with a write error keeps the
    /// rows it may not have written.
    #[must_use]
    pub fn pending_room(&self) -> usize {
        if !matches!(self.viewport, Viewport::Inline(_)) || self.screen.width == 0 {
            return 0;
        }
        MAX_PENDING_LINES.saturating_sub(self.pending_rows())
    }

    /// Move rows from the front of `rows` into the pending insertion, at most
    /// [`pending_room`](Self::pending_room) of them, and return how many were moved. Never
    /// drops a row: those that do not fit stay in `rows`, for a later call (after a `draw`).
    ///
    /// The rows should already be wrapped at [`wrap_width`](Self::wrap_width) (see
    /// [`wrap_lines_into`](tilefab_core::wrap::wrap_lines_into)): a row wider than it, for
    /// instance queued before the screen got narrower, is wrapped again here, into several
    /// rows, instead of being cut. Writes nothing: applied on the next `draw`.
    ///
    /// ```no_run
    /// use std::collections::VecDeque;
    /// use std::io;
    ///
    /// use tilefab_core::text::Line;
    /// use tilefab_core::wrap::wrap_lines_into;
    /// use tilefab_term::DefaultTerminal;
    ///
    /// /// Queue `lines`, then print as many queued rows as the screen takes; the others stay
    /// /// in `queue` for the next frame.
    /// fn print(
    ///     terminal: &mut DefaultTerminal,
    ///     queue: &mut VecDeque<Line<'static>>,
    ///     lines: Vec<Line<'static>>,
    /// ) -> io::Result<()> {
    ///     let mut rows = Vec::new();
    ///     wrap_lines_into(lines, terminal.wrap_width(), &mut rows);
    ///     queue.extend(rows);
    ///     while !queue.is_empty() {
    ///         terminal.insert_rows(queue);
    ///         let before = terminal.pending_room();
    ///         terminal.draw(|_| {})?;
    ///         if terminal.pending_room() <= before {
    ///             // No room on screen (the viewport fills it): try again at the next frame.
    ///             break;
    ///         }
    ///     }
    ///     assert_eq!(terminal.take_dropped_rows(), 0);
    ///     Ok(())
    /// }
    /// ```
    pub fn insert_rows(&mut self, rows: &mut VecDeque<Line<'static>>) -> usize {
        let room = self.pending_room();
        let width = self.wrap_width();
        let mut batch = Vec::new();
        while batch.len() < room {
            let Some(row) = rows.pop_front() else {
                break;
            };
            if row.width() > usize::from(width) {
                // Wrapped again in place: its rows go back to the front, in order.
                for piece in wrap_lines([row], width).into_iter().rev() {
                    rows.push_front(piece);
                }
                continue;
            }
            batch.push(row);
        }
        if !batch.is_empty() {
            self.insert_before(saturating_u16(batch.len()), |buf| render_rows(&batch, buf));
        }
        batch.len()
    }

    /// Rows dropped since the last call by the limits of [`insert_lines`](Self::insert_lines),
    /// [`insert_before`](Self::insert_before) and the pending rows (see
    /// [`MAX_PENDING_LINES`]). Always 0 for an application that only inserts with
    /// [`insert_rows`](Self::insert_rows).
    pub fn take_dropped_rows(&mut self) -> usize {
        std::mem::take(&mut self.dropped_rows)
    }

    /// Called by `insert_before`, and by a `draw` that keeps the pending lines (no room to
    /// show them): keep only the newest `MAX_PENDING_LINES`, so that the memory used stays
    /// bounded.
    pub(super) fn limit_pending(&mut self) {
        let lines = self.pending.len() / self.pending_width.max(1);
        if lines <= MAX_PENDING_LINES {
            return;
        }
        let dropped = lines - MAX_PENDING_LINES;
        self.pending.drain(..dropped * self.pending_width);
        self.dropped_rows = self.dropped_rows.saturating_add(dropped);
        if let Some(before) = &mut self.clear_requested {
            *before = before.saturating_sub(dropped);
        }
        if !self.pending_overflowed {
            self.pending_overflowed = true;
            tracing::warn!(
                "more than {MAX_PENDING_LINES} inserted lines waiting for room on screen: \
                 the oldest are dropped"
            );
        }
    }
}
