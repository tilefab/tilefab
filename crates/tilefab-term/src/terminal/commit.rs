//! A commit of the inline viewport: the queued rows written above it (scrolling the screen
//! or a region), then the frame, in one synchronized block; and `final_area`, which follows
//! the same steps to know where the frame will be before it is rendered.

use std::io::{self, Write};

use super::{RenderedFrame, Terminal, blank_from};
use crate::backend::ClearType;
use crate::viewport::{CommitPlan, ScrollMode, plan_commit};
use tilefab_core::buffer::Cell;
use tilefab_core::convert::saturating_u16;
use tilefab_core::layout::{Rect, Size};

impl<W: Write> Terminal<W> {
    /// The commit of a frame with a [`clear_screen`](Self::clear_screen): the first
    /// `before_cells` cells of `rows` (the rows queued before it), then the erase, then the
    /// other rows and `frame` as in [`commit_rows`](Self::commit_rows).
    #[expect(
        clippy::too_many_arguments,
        reason = "the state of one frame, shared with `commit_rows`"
    )]
    pub(super) fn commit_clearing(
        &mut self,
        rows: &[Cell],
        before_cells: usize,
        row_width: usize,
        chunk_cells: usize,
        new_height: u16,
        frame: Option<RenderedFrame>,
        applied: &mut usize,
    ) -> io::Result<()> {
        let (before, after) = rows.split_at(before_cells);
        for chunk in before.chunks(chunk_cells) {
            self.commit(chunk, row_width, new_height, false)?;
            *applied += chunk.len();
        }
        // The real top row, whatever the terminal did meanwhile.
        self.backend.set_cursor_position_absolute(0, 0)?;
        self.backend.clear(ClearType::All)?;
        self.clear_requested = None;
        self.area = Rect::new(0, 0, self.screen.width, self.area.height);
        // The screen is blank: the next diff writes the whole viewport.
        self.previous.reset_to(self.area);
        self.cursor_row = 0;
        self.commit_rows(
            after,
            row_width,
            chunk_cells,
            new_height,
            frame,
            true,
            applied,
        )
    }

    /// Commit `rows` in chunks of `chunk_cells` cells, the last one with `frame`, already
    /// rendered in `next` (`None`: not rendered, nothing to draw), then place the cursor
    /// (`moved`: the real cursor already moved in this frame). `applied` counts the cells of
    /// the chunks committed in full, for the caller to queue the others again after an error.
    #[expect(
        clippy::too_many_arguments,
        reason = "the state of one frame, computed by `draw_inline`"
    )]
    pub(super) fn commit_rows(
        &mut self,
        rows: &[Cell],
        row_width: usize,
        chunk_cells: usize,
        new_height: u16,
        frame: Option<RenderedFrame>,
        mut moved: bool,
        applied: &mut usize,
    ) -> io::Result<()> {
        // The last chunk is applied with the frame; the earlier ones, in order, before it.
        let mut chunks = rows.chunks(chunk_cells);
        let last = chunks.next_back().unwrap_or(&[]);

        // Did any chunk move the real cursor? (With several chunks, the last one always
        // scrolls and reports a move anyway: `cargo mutants` sees `|=` → `&=` survive, but
        // the accumulation keeps this correct without relying on that.)
        for chunk in chunks {
            moved |= self.commit(chunk, row_width, new_height, false)?;
            *applied += chunk.len();
        }
        let last_moved = self.commit(last, row_width, new_height, frame.is_some())?;
        *applied += last.len();
        self.place_cursor(
            frame.and_then(|frame| frame.wanted_cursor),
            moved | last_moved,
        )
    }

    /// Apply a commit: scroll if necessary, write `rows` above the new viewport and, with
    /// `frame`, draw the viewport of `new_height` rows already rendered in `next` (at the
    /// area [`final_area`] gave). Return whether the real cursor moved.
    ///
    /// Everything goes through **a single diff**: a model of the screen content after
    /// scrolling, compared with the target (inserted lines + viewport). Only differing
    /// cells are written, whether in the logs or the viewport.
    fn commit(
        &mut self,
        rows: &[Cell],
        row_width: usize,
        new_height: u16,
        frame: bool,
    ) -> io::Result<bool> {
        let screen = self.screen;
        let width = usize::from(screen.width);
        let lines = saturating_u16(rows.len().div_ceil(row_width));
        let (top, height) = (self.area.y, self.area.height);
        // Outside the placement preconditions (callers do not commit on a screen with no
        // rows, nor more lines than fit), committing nothing keeps the state consistent.
        let Some(plan) = plan_commit(screen.height, top, height, lines, new_height) else {
            return Ok(false);
        };
        let new_area = Rect::new(0, plan.top, screen.width, new_height);
        debug_assert!(
            !frame || self.next.area() == new_area,
            "the frame was rendered at {:?}, the viewport goes to {new_area:?}",
            self.next.area()
        );
        // The common frame, a redraw at every tick (see `commit_in_place`).
        if lines == 0 && plan.scroll == 0 && plan.erase.is_empty() && new_area == self.area {
            return if frame {
                self.commit_in_place()
            } else {
                Ok(false)
            };
        }
        let scrolled = self.scroll_for_commit(&plan, top, height)?;
        // A fallback scroll erased the old viewport, and the stale lines with it.
        let erase = if scrolled == Scrolled::Blank {
            0..0
        } else {
            plan.erase.clone()
        };
        self.build_model(scrolled, top - plan.scroll, lines + new_height, top, height);
        self.build_target(rows, row_width, lines, frame);
        let written = self.write_commit(erase)?;
        let moved = scrolled != Scrolled::None || written;

        self.area = new_area;
        self.previous.reset_to(new_area);
        self.previous
            .content_mut()
            .clone_from_slice(&self.target.content()[usize::from(lines) * width..]);
        Ok(moved)
    }

    /// Step 1 of [`Terminal::commit`]: make room for `plan.scroll` lines above the viewport
    /// (`top`, `height` rows), in the way of the scroll mode, and say how the old viewport
    /// moved on screen.
    fn scroll_for_commit(
        &mut self,
        plan: &CommitPlan,
        top: u16,
        height: u16,
    ) -> io::Result<Scrolled> {
        if plan.scroll == 0 {
            return Ok(Scrolled::None);
        }
        let last_row = self.screen.height.saturating_sub(1);
        if self.scroll_mode == ScrollMode::Region && top >= 2 {
            // Only the area above the viewport scrolls; the viewport stays put.
            self.backend.scroll_region_up(0, top - 1, plan.scroll)?;
            Ok(Scrolled::Region)
        } else if self.scroll_mode == ScrollMode::Screen && plan.scroll <= top {
            // Only rows above the viewport leave the screen, into the scrollback: line
            // feeds on the last row scroll everything, the viewport moves up with the rest
            // and the diff rewrites what differs.
            self.backend.set_cursor_position(0, last_row)?;
            self.backend.append_lines(plan.scroll)?;
            self.backend.set_row(Some(last_row));
            Ok(Scrolled::Shifted)
        } else {
            // Fallback (or region too small: terminals ignore single-line regions).
            // Clear the old viewport, then scroll the whole screen by writing
            // line feeds at the bottom: the result is the same, since everything below
            // the logs is empty. The viewport will be fully rewritten.
            for y in top..top + height {
                self.backend.set_cursor_position(0, y)?;
                self.backend.clear(ClearType::CurrentLine)?;
            }
            self.backend.set_cursor_position(0, last_row)?;
            self.backend.append_lines(plan.scroll)?;
            self.backend.set_row(Some(last_row));
            Ok(Scrolled::Blank)
        }
    }

    /// Step 2 of [`Terminal::commit`]: the model, what the screen holds from row `lo`, over
    /// `rows` rows, once scrolled: the rows of the old viewport (`top`, `height` rows) where
    /// they now are, blank elsewhere.
    fn build_model(&mut self, scrolled: Scrolled, lo: u16, rows: u16, top: u16, height: u16) {
        let width = usize::from(self.screen.width);
        let span = Rect::new(0, lo, self.screen.width, rows);
        self.model.reset_to(span);
        match scrolled {
            Scrolled::Shifted => {
                // The old viewport is now `plan.scroll` rows higher: from `lo`, the top of
                // the model. The rows below it scrolled in blank.
                let rows = usize::from(height).min(usize::from(span.height));
                self.model.content_mut()[..rows * width]
                    .clone_from_slice(&self.previous.content()[..rows * width]);
            }
            Scrolled::None | Scrolled::Region => {
                // The old viewport lines have not moved on screen: reuse them.
                for y in lo.max(top)..(top + height).min(span.bottom()) {
                    let from = usize::from(y - top) * width;
                    let to = usize::from(y - lo) * width;
                    self.model.content_mut()[to..to + width]
                        .clone_from_slice(&self.previous.content()[from..from + width]);
                }
            }
            Scrolled::Blank => {}
        }
    }

    /// Step 3 of [`Terminal::commit`]: the target, the model with the inserted `rows`
    /// (`lines` of them) at its top and, with `frame`, the viewport the application rendered
    /// (in `next`) below them.
    fn build_target(&mut self, rows: &[Cell], row_width: usize, lines: u16, frame: bool) {
        let width = usize::from(self.screen.width);
        // The model, copied into the kept buffer's memory…
        self.target.clone_from(&self.model);
        let target = self.target.content_mut();
        // …with the inserted lines at the top…
        for (i, row) in rows.chunks(row_width).enumerate() {
            for x in 0..width {
                target[i * width + x] = row.get(x).cloned().unwrap_or_default();
            }
            // A wide character clipped at the right edge would not fit: replace it. The last
            // cell of row `i` is the last one before row `i + 1` (none if the width is 0).
            if let Some(last) = target[..(i + 1) * width].last_mut()
                && last.width() == 2
            {
                last.reset();
            }
        }
        // …and, if drawing, the viewport rendered by the application.
        if frame {
            self.target.content_mut()[usize::from(lines) * width..]
                .clone_from_slice(self.next.content());
        }
    }

    /// Step 4 of [`Terminal::commit`]: write what differs between the model and the target,
    /// then clear the rows of `erase` (stale lines below a viewport that shrinks more than
    /// the logs fill). Return whether anything was written (the real cursor moved).
    fn write_commit(&mut self, erase: std::ops::Range<u16>) -> io::Result<bool> {
        let mut last_row = None;
        self.backend.draw_trimmed(
            self.target
                .diff_iter(&self.model)
                .inspect(|&(_, y, _)| last_row = Some(y)),
            |y| blank_from(&self.target, y),
        )?;
        let mut written = false;
        if let Some(y) = last_row {
            written = true;
            self.cursor_row = y;
        }
        for y in erase {
            self.backend.set_cursor_position(0, y)?;
            self.backend.clear(ClearType::CurrentLine)?;
            written = true;
            self.cursor_row = y;
        }
        Ok(written)
    }

    /// The fast path of [`Terminal::commit`], for the common frame (a redraw at every tick):
    /// nothing inserted nor scrolled, and the viewport keeps its place and height. Write
    /// what differs between the frame rendered in `next` and `previous`, then swap them, as
    /// in fullscreen, instead of building the model and the target (about five copies of
    /// the viewport). Return whether the real cursor moved.
    fn commit_in_place(&mut self) -> io::Result<bool> {
        let mut last_row = None;
        self.backend.draw_trimmed(
            self.next
                .diff_iter(&self.previous)
                .inspect(|&(_, y, _)| last_row = Some(y)),
            |y| blank_from(&self.next, y),
        )?;
        if let Some(y) = last_row {
            self.cursor_row = y;
        }
        std::mem::swap(&mut self.previous, &mut self.next);
        Ok(last_row.is_some())
    }
}

/// How the old viewport moved on screen when a commit made room for its lines (see
/// [`Terminal::commit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scrolled {
    /// Nothing scrolled.
    None,
    /// The area above the viewport scrolled (a scroll region): the viewport stayed put.
    Region,
    /// The whole screen scrolled, the viewport with it (`ScrollMode::Screen`).
    Shifted,
    /// The old viewport was cleared, then the screen scrolled: nothing of it is left.
    Blank,
}

/// The number of lines of each chunk of `rows` (`chunk_cells` cells each, rows of
/// `row_width` cells), as `Terminal::commit_rows` applies them: none when `rows` is empty,
/// which still commits the frame alone.
fn chunk_lines(rows: &[Cell], chunk_cells: usize, row_width: usize) -> impl Iterator<Item = u16> {
    rows.chunks(chunk_cells)
        .map(move |chunk| saturating_u16(chunk.len().div_ceil(row_width)))
}

/// Where the viewport is (on `screen`, starting at `area`) after the commits of chunks of
/// `chunk_lines` lines each, then of the frame (`new_height` rows): the area the frame is
/// rendered at, before anything is written. `None` when the last commit is outside the
/// placement preconditions (see [`plan_commit`]): the frame is not drawn. Follows
/// `Terminal::commit` step by step.
fn final_area(
    screen: Size,
    area: Rect,
    chunk_lines: impl Iterator<Item = u16>,
    new_height: u16,
) -> Option<Rect> {
    let mut chunk_lines = chunk_lines.peekable();
    let (mut top, mut height) = (area.y, area.height);
    loop {
        // The last commit carries the frame, after the last chunk (or alone, with none).
        let lines = chunk_lines.next().unwrap_or(0);
        let last = chunk_lines.peek().is_none();
        match plan_commit(screen.height, top, height, lines, new_height) {
            Some(plan) => (top, height) = (plan.top, new_height),
            None if last => return None,
            None => {}
        }
        if last {
            return Some(Rect::new(0, top, screen.width, new_height));
        }
    }
}

/// The area the frame of `draw_inline` is rendered at: [`final_area`] after the commit of
/// `rows` from `area`, or, with a clear of the screen (`clear_before`: the cells of the rows
/// queued before it), after those rows, the erase, then the other rows from the top row.
pub(super) fn frame_area(
    screen: Size,
    area: Rect,
    rows: &[Cell],
    clear_before: Option<usize>,
    chunk_cells: usize,
    row_width: usize,
    new_height: u16,
) -> Option<Rect> {
    match clear_before {
        // The rows queued before the clear are written, then the viewport (as tall as they
        // left it) goes to the top row, and the frame comes after the others.
        Some(before_cells) => {
            let height = if before_cells > 0 {
                new_height
            } else {
                area.height
            };
            final_area(
                screen,
                Rect::new(0, 0, screen.width, height),
                chunk_lines(&rows[before_cells..], chunk_cells, row_width),
                new_height,
            )
        }
        None => final_area(
            screen,
            area,
            chunk_lines(rows, chunk_cells, row_width),
            new_height,
        ),
    }
}
