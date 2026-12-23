//! `Terminal` and `Frame`: double buffering, the rendering loop, and the inline viewport.
//!
//! # Principle
//!
//! `Terminal` keeps the `previous` buffer (what the terminal already displays in the viewport)
//! and renders each `draw` into a second one. At the end of each `draw`, compute the difference
//! (`Buffer::diff`), send only those cells to the backend, and make the new buffer
//! `previous`. All rendering for a frame is wrapped in **a single** synchronized update. The
//! buffers are kept from one frame to the next: once warmed up, a frame allocates nothing,
//! except once per symbol longer than a cell holds inline (22 bytes, some emoji sequences)
//! that the application writes.
//!
//! # Two viewports
//!
//! - **Fullscreen**: the viewport covers the entire screen, often on the alternate screen.
//! - **Inline**: the viewport is a band of lines on the normal screen, anchored at the bottom.
//!   Its height can change (`set_height`) and lines can be inserted above it (`insert_before`).
//!   Neither call writes anything: `draw` applies **everything** (scrolling, lines, new
//!   height, redraw) in a single synchronized block. See [`super::viewport`] for the placement
//!   rule.
//!
//! In both modes, a `draw` that changes nothing on screen writes nothing, not even an empty
//! synchronized block (see [`Backend::begin_sync`]).
//!
//! # Resizing
//!
//! At the start of each `draw`, compare the terminal size with the known size.
//!
//! - Fullscreen: resize the buffers, clear the screen, and redraw everything.
//! - Inline: query the cursor position (`ESC[6n`), reposition the viewport while preserving
//!   the cursor offset within it, then clear from the viewport top to the screen bottom
//!   (`ESC[J`) and redraw everything. A `debug` event records each repositioning (sizes,
//!   cursor and whether it was queried or estimated, old and new area).
//!   When the screen grows, many terminals (xterm.js, Terminal.app, iTerm2) pull lines back
//!   from the scrollback, moving the content down, and the cursor reply may not include that
//!   move yet. Placing the viewport too high would erase lines printed just above it, so a
//!   viewport that was at the bottom of the screen goes to the new bottom, and one with
//!   blank rows below it never moves up. A reply below the reported screen means the
//!   emulator has a size the pty does not report yet: the redraw is put off to the next
//!   `draw` (once per size).
//!   **Known limitations**: Terminal.app and iTerm2 reflow existing lines when the window
//!   shrinks, which may leave copies of the old viewport above it; on a terminal that adds
//!   blank rows at the bottom when it grows, a copy of the old viewport stays above the new
//!   one.
//!   If the terminal does not answer the cursor query (slow SSH link, multiplexer), the
//!   position is estimated instead of failing: the viewport keeps its row (or goes to the
//!   new bottom, as above), moved up just enough to stay on screen (anchored at the bottom)
//!   when the screen shrinks. A warning is logged.
//!
//! The terminal resizes its screen, moving the content and the cursor, before the program
//! learns the new size: xterm.js (VS Code) does so before the pty reports it, and frames
//! are drawn meanwhile in the coordinates of the old screen. An inline viewport is therefore
//! drawn with **relative** vertical moves, from the row of the real cursor (see
//! [`super::backend`]): the writes follow the content wherever the terminal moved it,
//! instead of landing on the lines printed above the viewport. After a resize, the cursor
//! reply gives that row again; without a reply, the next move is absolute.
//! **Known limitation**: [`ScrollMode::Region`] scrolls with a scroll region, which is set
//! and reset in absolute rows: a log line inserted between the resize and the moment the
//! program learns of it may still land on the wrong rows. [`ScrollMode::Screen`], the
//! default, is not affected.
//!
//! # Lines that cannot be shown yet
//!
//! If the viewport fills the entire screen (`height == terminal height`), there is no room
//! for inserted lines: they stay pending, and are applied on the first `draw` that leaves
//! room for them (smaller viewport, taller screen), in chunks if there are many. At most
//! [`MAX_PENDING_LINES`] lines wait from one `draw` to the next this way: beyond that, the
//! oldest are dropped (with one warning until the lines can be shown again), so that the
//! memory used stays bounded. The same limit applies on a screen with no rows or columns.
//! The rows dropped are counted by [`Terminal::take_dropped_rows`]. An application that must
//! lose nothing queues its rows itself and hands them over with [`Terminal::insert_rows`],
//! which never takes more than [`Terminal::pending_room`]: the rows it keeps wait in its own
//! queue, bounded as it chooses (for instance by making its producers wait).
//! [`Terminal::clear`], which an application calls before quitting, first writes the lines
//! still pending above a viewport of one row, so that they are not lost.
//!
//! A screen with no columns (a pty whose size is not set reports a width of 0) cannot show
//! inserted lines either, but this is transient: lines already queued stay pending and are
//! applied on the first `draw` where the screen has columns again. `insert_before` itself
//! ignores lines while the known width is 0 (there is no buffer to render them into): the
//! caller keeps them until then (see `Terminal::insert_before`).
//!
//! A screen with no rows is transient too: while its height is 0, `draw` writes nothing
//! (the render closure is not called, and nothing is erased) and keeps the pending lines;
//! the first `draw` with rows again repositions the viewport and applies them.

use std::io::{self, Write};
use std::panic::{self, AssertUnwindSafe};

use crate::backend::{Backend, ClearType};
use crate::viewport::{ScrollMode, TerminalOptions, Viewport};
use commit::frame_area;
use tilefab_core::buffer::{Buffer, Cell};
use tilefab_core::convert::saturating_u16;
use tilefab_core::layout::{Position, Rect, Size};
use tilefab_core::widget::{StatefulWidget, Widget};

mod commit;
mod pending;
mod resize;

/// Maximum number of inserted lines kept pending until a `draw` can show them (viewport
/// filling the screen, screen with no rows or columns, or simply no `draw` yet): beyond that,
/// `insert_before` and `draw` drop the oldest. A single `insert_before` renders at most that
/// many rows.
pub const MAX_PENDING_LINES: usize = 1_000;

/// Most columns a `Terminal` draws: a wider screen is drawn in its first `MAX_SCREEN_WIDTH`
/// columns, the others are left as they are. The size of the screen comes from the terminal
/// (`TIOCGWINSZ`), which anyone can set to 65535 × 65535: the buffers, 40 bytes per cell,
/// would not fit in memory. The limits are above the largest real terminals (an 8K screen
/// with a tiny font has about 1900 columns and 540 rows).
pub const MAX_SCREEN_WIDTH: u16 = 2048;

/// Most rows a `Terminal` draws: in fullscreen, a taller screen is drawn in its first
/// `MAX_SCREEN_HEIGHT` rows; an inline viewport is at most that tall (see
/// [`MAX_SCREEN_WIDTH`]).
pub const MAX_SCREEN_HEIGHT: u16 = 1024;

/// The screen as `Terminal` uses it: the width capped to [`MAX_SCREEN_WIDTH`], and in
/// fullscreen the height to [`MAX_SCREEN_HEIGHT`]. An inline viewport keeps the real height,
/// which its placement needs (it is capped itself, see [`max_viewport_height`]).
fn capped(size: Size, viewport: Viewport) -> Size {
    let height = if matches!(viewport, Viewport::Fullscreen) {
        size.height.min(MAX_SCREEN_HEIGHT)
    } else {
        size.height
    };
    Size::new(size.width.min(MAX_SCREEN_WIDTH), height)
}

/// The tallest inline viewport on `screen`: its height, capped to [`MAX_SCREEN_HEIGHT`], and
/// at least 1.
fn max_viewport_height(screen: Size) -> u16 {
    screen.height.clamp(1, MAX_SCREEN_HEIGHT)
}

/// The column from which row `y` of `buffer` holds only unstyled spaces up to its right
/// edge (the right edge itself when its last cell is not one): what
/// [`Backend::draw_trimmed`](crate::backend::Backend::draw_trimmed) erases instead of
/// writing. A styled blank (a background color, an inversion…) is content: it ends the
/// blank part, as does the continuation of a wide character. On a terminal wider than
/// [`MAX_SCREEN_WIDTH`], the erase also reaches the columns past the buffer.
pub(super) fn blank_from(buffer: &Buffer, y: u16) -> u16 {
    let area = buffer.area();
    let width = usize::from(area.width);
    let start = usize::from(y - area.y) * width;
    let row = &buffer.content()[start..start + width];
    let blank = Cell::default();
    let filled = row
        .iter()
        .rposition(|cell| *cell != blank)
        .map_or(0, |x| x + 1);
    area.x + saturating_u16(filled)
}

/// View of the current buffer passed to the rendering function of `Terminal::draw`.
#[derive(Debug)]
pub struct Frame<'a> {
    area: Rect,
    buffer: &'a mut Buffer,
    cursor_position: Option<Position>,
}

impl Frame<'_> {
    /// Drawable area: the entire terminal in fullscreen mode, the viewport band in inline mode.
    /// It may change between frames (resizing, `set_height`).
    #[must_use]
    pub fn area(&self) -> Rect {
        self.area
    }

    /// Draw a widget in `area`.
    pub fn render_widget<W: Widget>(&mut self, widget: W, area: Rect) {
        widget.render(area, self.buffer);
    }

    /// Draw a stateful widget in `area`.
    pub fn render_stateful_widget<W: StatefulWidget>(
        &mut self,
        widget: W,
        area: Rect,
        state: &mut W::State,
    ) {
        widget.render(area, self.buffer, state);
    }

    /// Show the terminal cursor at this position (screen coordinates) for this frame.
    /// Without a call, the cursor is hidden.
    pub fn set_cursor_position(&mut self, position: impl Into<Position>) {
        self.cursor_position = Some(position.into());
    }

    /// Direct buffer access for drawing without a widget.
    ///
    /// Change the cells, not the buffer area: a buffer replaced or reset to another area is
    /// discarded (the frame is drawn blank) and `Terminal::draw` returns an error.
    pub fn buffer_mut(&mut self) -> &mut Buffer {
        self.buffer
    }
}

/// The terminal: a backend, the displayed buffer, and viewport state.
#[derive(Debug)]
pub struct Terminal<W: Write> {
    backend: Backend<W>,
    viewport: Viewport,
    scroll_mode: ScrollMode,
    /// Screen size known at the last `draw`.
    screen: Size,
    /// Viewport area in screen coordinates. The entire screen in fullscreen mode.
    area: Rect,
    /// What the terminal displays in `area`.
    previous: Buffer,
    /// Cursor position displayed by the last frame, or `None` if hidden.
    cursor: Option<Position>,
    /// Approximate row of the real cursor: used to reposition the viewport after
    /// resizing.
    cursor_row: u16,
    /// Requested inline viewport height (applied on the next `draw`).
    wanted_height: u16,
    /// Lines to insert above the viewport on the next `draw`, one after the other, each
    /// `pending_width` cells wide (the screen width when they were queued).
    pending: Vec<Cell>,
    pending_width: usize,
    /// True once lines were dropped because more than `MAX_PENDING_LINES` were pending:
    /// warn once until the pending lines are applied (a warning per `draw` could feed
    /// itself, in an application that shows its logs with `insert_before`).
    pending_overflowed: bool,
    /// Rows dropped by the limits since the last `take_dropped_rows`.
    dropped_rows: usize,
    /// A `clear_screen` waiting for the next `draw` (inline mode): the number of pending rows
    /// queued before it, written before the screen is erased.
    clear_requested: Option<usize>,
    /// True after a frame interrupted by a write error or a panic: what the terminal shows
    /// no longer matches `previous`, so the next `draw` starts over as after a resize (clear,
    /// then redraw everything).
    damaged: bool,
    /// A size whose cursor reply fell beyond the screen (the emulator already has another
    /// size, not yet reported to the pty): the resize was put off once for this size (see
    /// `cursor_after_resize`).
    stale_size: Option<Size>,
    /// Buffers kept from one frame to the next, so that a frame allocates nothing once they
    /// have the right size (see `Buffer::reset_to`): `next` is the one the frame renders
    /// into (in fullscreen mode, swapped with `previous` afterwards); `model` and `target`
    /// are the screen before and after an inline commit; `insert` receives `insert_before`.
    next: Buffer,
    model: Buffer,
    target: Buffer,
    insert: Buffer,
}

impl<W: Write> Terminal<W> {
    /// Fullscreen terminal (the caller must have enabled the alternate screen and raw mode:
    /// see `TerminalGuard`).
    ///
    /// # Errors
    ///
    /// Same as [`Terminal::with_options`].
    pub fn new(backend: Backend<W>) -> io::Result<Self> {
        Self::with_options(backend, TerminalOptions::default())
    }

    /// Terminal with a chosen viewport.
    ///
    /// In inline mode, **query the cursor position once**, reserve the viewport lines
    /// (scrolling the screen if too close to the bottom), and clear them. Then track the
    /// position ourselves. A nonzero starting column (the shell left a prompt) makes
    /// the viewport start on the next line.
    ///
    /// # Errors
    ///
    /// Returns an error if the screen size cannot be read, the cursor position query fails
    /// (inline mode), or writing to the terminal fails.
    pub fn with_options(mut backend: Backend<W>, options: TerminalOptions) -> io::Result<Self> {
        let screen = capped(backend.size()?, options.viewport);
        match options.viewport {
            Viewport::Fullscreen => {
                let area = Rect::new(0, 0, screen.width, screen.height);
                Ok(Self {
                    backend,
                    viewport: options.viewport,
                    scroll_mode: options.scroll_mode,
                    screen,
                    area,
                    previous: Buffer::empty(area),
                    cursor: None,
                    cursor_row: 0,
                    wanted_height: screen.height,
                    pending: Vec::new(),
                    pending_width: 0,
                    pending_overflowed: false,
                    dropped_rows: 0,
                    clear_requested: None,
                    damaged: false,
                    stale_size: None,
                    next: Buffer::empty(Rect::default()),
                    model: Buffer::empty(Rect::default()),
                    target: Buffer::empty(Rect::default()),
                    insert: Buffer::empty(Rect::default()),
                })
            }
            Viewport::Inline(height) => {
                let cursor = backend.cursor_position()?;
                let height = height.clamp(1, max_viewport_height(screen));
                let (append, top) = initial_placement(screen, cursor, height);

                let reserve = |backend: &mut Backend<W>| -> io::Result<()> {
                    backend.begin_sync()?;
                    backend.append_lines(append)?;
                    // Reserved lines may contain anything: clear them one by one
                    // (never `ESC[J`, which would also clear below the viewport).
                    for y in top..top + height {
                        backend.set_cursor_position(0, y)?;
                        backend.clear(ClearType::CurrentLine)?;
                    }
                    backend.set_cursor_position(0, top)?;
                    backend.end_sync()?;
                    backend.flush()
                };
                if let Err(error) = reserve(&mut backend) {
                    backend.abort_sync();
                    return Err(error);
                }
                // From here on, the cursor moves relative to where it stands (see
                // `Backend::set_relative`): the writes follow the content when the terminal
                // moves it on a resize the program has not learned yet.
                backend.set_relative(true);

                let area = Rect::new(0, top, screen.width, height);
                Ok(Self {
                    backend,
                    viewport: options.viewport,
                    scroll_mode: options.scroll_mode,
                    screen,
                    area,
                    previous: Buffer::empty(area),
                    cursor: None,
                    cursor_row: top,
                    wanted_height: height,
                    pending: Vec::new(),
                    pending_width: 0,
                    pending_overflowed: false,
                    dropped_rows: 0,
                    clear_requested: None,
                    damaged: false,
                    stale_size: None,
                    next: Buffer::empty(Rect::default()),
                    model: Buffer::empty(Rect::default()),
                    target: Buffer::empty(Rect::default()),
                    insert: Buffer::empty(Rect::default()),
                })
            }
        }
    }

    /// The backend (tests read emitted bytes here).
    pub fn backend(&self) -> &Backend<W> {
        &self.backend
    }

    /// Mutable access to the backend, for tests (`testing` feature): to change the size of a
    /// test backend, or take the bytes it received. Writing to the terminal through it would
    /// bypass what `Terminal` knows of the screen (a cursor moved there is not moved back
    /// by the next `draw`), hence no access outside tests.
    #[cfg(any(test, feature = "testing"))]
    pub fn backend_mut(&mut self) -> &mut Backend<W> {
        &mut self.backend
    }

    /// Viewport area in screen coordinates, as it was in the last frame.
    pub fn area(&self) -> Rect {
        self.area
    }

    /// The width to wrap text at before queuing it above the viewport
    /// ([`insert_rows`](Self::insert_rows), [`insert_before`](Self::insert_before)): the
    /// screen width known at the last `draw`, or the terminal's current width when it is
    /// narrower, after a resize the next `draw` will apply. That `draw` cuts the queued rows
    /// to the new width: rows wrapped at the width of the last frame would lose their end,
    /// and rows wider than it do not fit the buffer of `insert_before`. 0 while the screen
    /// has no columns.
    ///
    /// Asks the terminal for its size (the backend's [`size`](Backend::size)); if that
    /// fails, or reports no columns, the width of the last `draw`.
    #[must_use]
    pub fn wrap_width(&self) -> u16 {
        let known = self.screen.width;
        match self.backend.size() {
            Ok(size) if size.width > 0 => known.min(capped(size, self.viewport).width),
            _ => known,
        }
    }

    /// What the terminal displays in the viewport (the last frame's result). Useful for
    /// testing rendering without a terminal.
    pub fn buffer(&self) -> &Buffer {
        &self.previous
    }

    /// Request a new inline viewport height, clamped between 1 and the terminal
    /// height. Writes nothing: the change is applied on the next `draw`, along with
    /// inserted lines and the redraw. No effect in fullscreen mode.
    pub fn set_height(&mut self, height: u16) {
        if matches!(self.viewport, Viewport::Inline(_)) {
            self.wanted_height = height.clamp(1, max_viewport_height(self.screen));
        }
    }

    /// Draw a frame: `render` fills the buffer, then send the difference to the terminal.
    ///
    /// # Errors
    ///
    /// Returns an error if writing to the terminal fails, or an
    /// [`io::ErrorKind::InvalidInput`] error if `render` changed the frame buffer area
    /// (see [`Frame::buffer_mut`]): that frame is then drawn blank, and the terminal state
    /// stays consistent for the next one.
    ///
    /// `render` runs before anything is written: a panic in it writes nothing (no byte stays
    /// in a `BufWriter`, to be sent after the panic report) and keeps the pending lines for
    /// the next `draw`; the panic then goes on. A frame interrupted by a write error is closed
    /// on a best-effort basis (scroll region reset, synchronized update ended: see
    /// [`Backend::abort_sync`]), so that the terminal does not stay frozen. After either, the
    /// next `draw` starts over as after a resize (the viewport is cleared and redrawn
    /// entirely), since the screen may show part of the interrupted frame. In inline mode,
    /// the inserted lines of a frame interrupted by a write error that may not have been
    /// written are queued again: a line can then appear twice, but none is lost.
    pub fn draw(&mut self, render: impl FnOnce(&mut Frame<'_>)) -> io::Result<()> {
        let result = panic::catch_unwind(AssertUnwindSafe(|| match self.viewport {
            Viewport::Fullscreen => self.draw_fullscreen(render),
            Viewport::Inline(_) => self.draw_inline(render),
        }));
        match result {
            Ok(Ok(replaced)) => replaced_frame_result(replaced),
            Ok(Err(error)) => {
                self.backend.abort_sync();
                self.damaged = true;
                Err(error)
            }
            Err(payload) => {
                self.backend.abort_sync();
                self.damaged = true;
                panic::resume_unwind(payload)
            }
        }
    }

    // --- fullscreen ---------------------------------------------------------------------

    /// Return whether `render` replaced the frame buffer (see [`replaced_frame_result`]).
    fn draw_fullscreen(&mut self, render: impl FnOnce(&mut Frame<'_>)) -> io::Result<bool> {
        let size = capped(self.backend.size()?, self.viewport);
        // The terminal may have reflowed or lost lines, or shows part of an interrupted
        // frame: start with an empty screen, and the previous (empty) buffer then matches
        // what is displayed.
        let start_over = size != self.screen || self.damaged;
        if start_over {
            self.screen = size;
            self.area = Rect::new(0, 0, size.width, size.height);
            self.previous.reset_to(self.area);
            // Until the screen is cleared below: a panic of `render` leaves the next frame
            // to start over too.
            self.damaged = true;
        }

        // Render before writing anything (see `draw`): a panic of `render` leaves no byte
        // queued, that the writer would send after the panic report.
        self.next.reset_to(self.area);
        let mut frame = Frame {
            area: self.area,
            buffer: &mut self.next,
            cursor_position: None,
        };
        let mut replaced = false;
        render_checked(render, &mut frame, &mut replaced);
        let wanted_cursor = frame.cursor_position;
        // The diff needs the pairing of wide characters, which cells changed in place may
        // break (a head without its continuation, a continuation copied elsewhere).
        self.next.normalize_wide();

        // Start the synchronized block: everything that follows will appear at once.
        self.backend.begin_sync()?;
        if start_over {
            self.backend.set_cursor_position(0, 0)?;
            self.backend.clear(ClearType::All)?;
            self.damaged = false;
        }
        let mut changed = false;
        self.backend.draw_trimmed(
            self.next
                .diff_iter(&self.previous)
                .inspect(|_| changed = true),
            |y| blank_from(&self.next, y),
        )?;
        self.place_cursor(wanted_cursor, changed)?;

        self.backend.end_sync()?;
        self.backend.flush()?;
        // What was just drawn becomes “what the terminal displays”; the old buffer is
        // reused for the next frame (double buffering).
        std::mem::swap(&mut self.previous, &mut self.next);
        Ok(replaced)
    }

    // --- inline --------------------------------------------------------------------------

    /// Return whether `render` replaced the frame buffer (see [`replaced_frame_result`]).
    fn draw_inline(&mut self, render: impl FnOnce(&mut Frame<'_>)) -> io::Result<bool> {
        // Query the terminal (size, cursor position) **before** opening the synchronized
        // block: the reply arrives on input, not in our output stream.
        let size = capped(self.backend.size()?, self.viewport);
        // A screen with no rows (a pty whose height is set to 0) has no room for the
        // viewport: write nothing at all. No cursor query, and above all no erase: the
        // terminal may still display its rows, logs included. Only the size is noted (for
        // the width `insert_before` uses); the pending lines are kept. When rows come back,
        // the resize repositions the viewport and the lines are applied.
        if size.height == 0 {
            self.screen = size;
            self.limit_pending();
            return Ok(false);
        }
        // After an interrupted frame, start over as after a resize (see `damaged`).
        let resized = if size == self.screen && !self.damaged {
            None
        } else {
            // `None`: the size is out of date, write nothing until the next `draw`.
            let Some((area, row)) = self.area_after_resize(size) else {
                return Ok(false);
            };
            Some((size, area, row))
        };
        let (screen, area) =
            resized.map_or((self.screen, self.area), |(size, area, _)| (size, area));

        let new_height = self.wanted_height.clamp(1, max_viewport_height(screen));
        // How many inserted lines fit on screen with the viewport: apply larger batches
        // in chunks.
        let per_chunk = usize::from(screen.height.saturating_sub(new_height));
        // A zero-width screen (possible after a resize since `insert_before`) cannot show
        // the inserted lines, nor a viewport filling the screen: keep them pending for the
        // first draw with room for them (see the module header).
        let taken = screen.width > 0 && per_chunk > 0;
        let row_width = self.pending_width.max(1);
        let chunk_cells = per_chunk.max(1) * row_width;
        // A clear of the screen waits while the rows queued before it cannot be written.
        let clear_before = self
            .clear_requested
            .filter(|&before| screen.width > 0 && (before == 0 || taken))
            .map(|before| (before * row_width).min(if taken { self.pending.len() } else { 0 }));

        // Render before writing anything, and before taking the pending lines (see `draw`):
        // a panic of `render` leaves no byte queued, that the writer would send after the
        // panic report, and keeps every pending line. The frame is rendered where the
        // viewport will be once the lines are applied.
        let rows: &[Cell] = if taken { &self.pending } else { &[] };
        let frame_area = frame_area(
            screen,
            area,
            rows,
            clear_before,
            chunk_cells,
            row_width,
            new_height,
        );
        let mut replaced = false;
        let frame = match frame_area {
            Some(frame_area) => {
                self.next.reset_to(frame_area);
                let mut frame = Frame {
                    area: frame_area,
                    buffer: &mut self.next,
                    cursor_position: None,
                };
                render_checked(render, &mut frame, &mut replaced);
                let wanted_cursor = frame.cursor_position;
                // As in fullscreen: the diff needs the pairing of wide characters.
                self.next.normalize_wide();
                Some(RenderedFrame { wanted_cursor })
            }
            None => None,
        };

        self.backend.begin_sync()?;
        if let Some((size, area, row)) = resized {
            self.resize_inline(size, area, row)?;
            self.damaged = false;
        }
        let mut rows = if taken {
            self.pending_overflowed = false;
            std::mem::take(&mut self.pending)
        } else {
            self.limit_pending();
            Vec::new()
        };
        let mut applied = 0;
        let result = match clear_before {
            Some(before_cells) => self.commit_clearing(
                &rows,
                before_cells,
                row_width,
                chunk_cells,
                new_height,
                frame,
                &mut applied,
            ),
            None => self.commit_rows(
                &rows,
                row_width,
                chunk_cells,
                new_height,
                frame,
                false,
                &mut applied,
            ),
        };
        if taken {
            if result.is_err() {
                // The chunks not committed in full may not have reached the screen: queue
                // them again for the next frame (the interrupted one may show twice).
                rows.drain(..applied);
            } else {
                // Give the (now applied) lines' memory back for the next ones.
                rows.clear();
            }
            self.pending = rows;
        }
        result?;

        self.backend.end_sync()?;
        self.backend.flush()?;
        Ok(replaced)
    }

    // --- shared --------------------------------------------------------------------------

    /// Show, move, or hide the cursor as requested by the frame.
    ///
    /// `moved`: writes have moved the real cursor since its last placement; reposition
    /// it even if the desired position has not changed.
    fn place_cursor(&mut self, wanted: Option<Position>, moved: bool) -> io::Result<()> {
        match wanted {
            Some(position) => {
                if self.cursor.is_none() {
                    self.backend.show_cursor()?;
                }
                if moved || self.cursor != Some(position) {
                    self.backend.set_cursor_position(position.x, position.y)?;
                }
                self.cursor_row = position.y;
            }
            None if self.cursor.is_some() => self.backend.hide_cursor()?,
            None => {}
        }
        self.cursor = wanted;
        Ok(())
    }

    /// Clear the viewport and force the next `draw` to rewrite everything.
    ///
    /// Fullscreen: clear the entire screen. Inline: first write the lines still pending (see
    /// [`Terminal::insert_before`]: the viewport filled the screen, for instance) above a
    /// viewport shrunk to one row, so that they are not lost when the application quits;
    /// then clear only the viewport lines and leave the cursor at the viewport start, where
    /// the shell will resume. The requested height is kept for the next `draw`. Lines that
    /// still have no room (a screen of one row, or with no rows or columns) stay pending.
    ///
    /// # Errors
    ///
    /// Returns an error if writing to the terminal fails.
    pub fn clear(&mut self) -> io::Result<()> {
        if matches!(self.viewport, Viewport::Inline(_)) && !self.pending.is_empty() {
            let wanted = self.wanted_height;
            self.wanted_height = 1;
            let flushed = self.draw(|_| {});
            self.wanted_height = wanted;
            flushed?;
        }
        match self.viewport {
            Viewport::Fullscreen => {
                self.backend.set_cursor_position(0, 0)?;
                self.backend.clear(ClearType::All)?;
            }
            Viewport::Inline(_) => {
                let area = self.area;
                let clear = |backend: &mut Backend<W>| -> io::Result<()> {
                    backend.begin_sync()?;
                    for y in area.top()..area.bottom() {
                        backend.set_cursor_position(0, y)?;
                        backend.clear(ClearType::CurrentLine)?;
                    }
                    backend.set_cursor_position(0, area.y)?;
                    backend.end_sync()
                };
                if let Err(error) = clear(&mut self.backend) {
                    self.backend.abort_sync();
                    return Err(error);
                }
                self.cursor_row = self.area.y;
            }
        }
        // The “displayed” buffer becomes empty again, so the next diff includes everything.
        self.previous.reset_to(self.area);
        self.backend.flush()
    }
}

/// Initial placement of an inline viewport of `height` rows (1 to the screen height) when the
/// cursor is at `cursor`: the number of line feeds to write, and the top row of the viewport.
///
/// One line feed leaves the prompt line when the cursor is not in column 0, then
/// `height - 1` reserve the remaining rows; at the bottom of the screen each line feed
/// scrolls. Computed in `u32` (the sum overflows a `u16` at extreme sizes), with a cursor
/// reported below the screen taken as being on its last row.
fn initial_placement(screen: Size, cursor: Position, height: u16) -> (u16, u16) {
    let last_row = u32::from(screen.height.saturating_sub(1));
    let cursor_y = u32::from(cursor.y).min(last_row);
    let extra = u32::from(cursor.x > 0);
    let append = extra + u32::from(height) - 1;
    let scroll = (cursor_y + append).saturating_sub(last_row);
    let top = cursor_y + extra - scroll;
    // `height` is at most the screen height: `top + height` stays on screen, and
    // `append` below 65536.
    (
        u16::try_from(append).unwrap_or(u16::MAX),
        u16::try_from(top).unwrap_or(0),
    )
}

/// A frame rendered in `Terminal::next` before the commit that draws it.
#[derive(Debug, Clone, Copy)]
struct RenderedFrame {
    /// The cursor position the frame asked for (`None`: hidden).
    wanted_cursor: Option<Position>,
}

/// Run `render`, then check that it left the frame buffer covering the frame area. A buffer
/// replaced or reset through [`Frame::buffer_mut`] would no longer match the screen model
/// (diff length, viewport rows): it is reset, so the frame is drawn blank, and `*replaced`
/// is set for `draw` to report it.
fn render_checked(render: impl FnOnce(&mut Frame<'_>), frame: &mut Frame<'_>, replaced: &mut bool) {
    render(frame);
    if frame.buffer.area() != frame.area {
        frame.buffer.reset_to(frame.area);
        *replaced = true;
    }
}

/// The result of `draw` once the frame is written: an error if `render` replaced the buffer.
fn replaced_frame_result(replaced: bool) -> io::Result<()> {
    if replaced {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the render function changed the frame buffer area: frame drawn blank",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
