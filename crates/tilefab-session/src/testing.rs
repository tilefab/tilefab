//! The session without a terminal (`testing` feature): [`SessionWriter::capture`],
//! [`SessionStatus::capture`] and [`Session::open_simulated`].
//!
//! [`SessionWriter::capture`]: crate::SessionWriter::capture
//! [`SessionStatus::capture`]: crate::SessionStatus::capture

use std::io::{self, Write};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crossterm::event::Event;
use tilefab_core::layout::{Position, Size};
use tilefab_core::text::Line;
use tilefab_term::sim::Sim;
use tilefab_term::{Backend, Terminal, TerminalOptions, Viewport};

use crate::options::SessionOptions;
use crate::owner::Screen;
use crate::session::{Session, item_of};
use crate::shared::{Item, Shared};
use crate::status::StatusRow;

/// The receiving end of [`SessionWriter::capture`](crate::SessionWriter::capture): each line
/// the writer (and its clones) queued, converted with [`Line::from_ansi`], or unchanged when
/// it was given styled ([`write_lines`](crate::SessionWriter::write_lines)).
///
/// As an iterator, it waits for the next line, and ends once every writer is dropped.
#[derive(Debug)]
pub struct CapturedLines {
    receiver: Receiver<Line<'static>>,
}

impl CapturedLines {
    pub(crate) fn new(receiver: Receiver<Line<'static>>) -> Self {
        Self { receiver }
    }

    /// The next line already queued, without waiting.
    pub fn try_next(&mut self) -> Option<Line<'static>> {
        self.receiver.try_recv().ok()
    }
}

impl Iterator for CapturedLines {
    type Item = Line<'static>;

    fn next(&mut self) -> Option<Line<'static>> {
        self.receiver.recv().ok()
    }
}

/// The receiving end of [`SessionStatus::capture`](crate::SessionStatus::capture): each
/// update the handle (and its clones) made, in order.
#[derive(Debug)]
pub struct CapturedStatus {
    receiver: Receiver<StatusUpdate>,
}

impl CapturedStatus {
    pub(crate) fn new(receiver: Receiver<StatusUpdate>) -> Self {
        Self { receiver }
    }

    /// The next update already queued, without waiting.
    pub fn try_next(&mut self) -> Option<StatusUpdate> {
        self.receiver.try_recv().ok()
    }
}

/// One update captured by [`CapturedStatus`]: the printed lines (converted with
/// [`Line::from_ansi`], or unchanged when given styled; none for
/// [`set`](crate::SessionStatus::set) and
/// [`clear`](crate::SessionStatus::clear)) and the new rows.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct StatusUpdate {
    /// The lines printed before the rows were replaced.
    pub lines: Vec<Line<'static>>,
    /// The new status rows.
    pub rows: Vec<StatusRow>,
}

impl StatusUpdate {
    pub(crate) fn new(lines: Vec<Line<'static>>, rows: Vec<StatusRow>) -> Self {
        Self { lines, rows }
    }
}

/// Modes of [`SimWriter::fail`].
const WORK: u8 = 0;
const FAIL_ONCE: u8 = 1;
const FAIL_ALWAYS: u8 = 2;

/// The stream of a simulated terminal: fed to the emulator, or failing once on request.
struct SimWriter {
    sim: Arc<Mutex<Sim>>,
    fail: Arc<AtomicU8>,
}

impl Write for SimWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.fail.load(Ordering::SeqCst) {
            FAIL_ONCE => {
                self.fail.store(WORK, Ordering::SeqCst);
                return Err(io::Error::other("injected write error"));
            }
            FAIL_ALWAYS => return Err(io::Error::other("injected write error")),
            _ => {}
        }
        lock(&self.sim).feed(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn lock(sim: &Mutex<Sim>) -> MutexGuard<'_, Sim> {
    sim.lock().unwrap_or_else(PoisonError::into_inner)
}

struct SimScreen(Terminal<SimWriter>);

impl Screen for SimScreen {
    type Writer = SimWriter;

    fn terminal(&mut self) -> &mut Terminal<SimWriter> {
        &mut self.0
    }

    fn set_size(&mut self, size: Size) {
        self.0.backend_mut().set_fixed_size(size);
    }

    fn finish(mut self) -> io::Result<()> {
        self.0.clear()
    }
}

/// The simulated terminal of [`Session::open_simulated`]: push input events, resize it,
/// read what it shows.
pub struct SimulatedTerminal {
    shared: Arc<Shared>,
    sim: Arc<Mutex<Sim>>,
    fail: Arc<AtomicU8>,
}

impl std::fmt::Debug for SimulatedTerminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimulatedTerminal")
            .field("screen", &self.screen_lines())
            .finish_non_exhaustive()
    }
}

impl SimulatedTerminal {
    /// Send an input event, as the keyboard would: key presses and repeats, pastes and
    /// resizes (see [`resize`](Self::resize)); the others are ignored.
    pub fn push(&self, event: Event) {
        if let Event::Resize(cols, rows) = event {
            self.resize(Size::new(cols, rows));
        } else if let Some(item) = item_of(event) {
            self.shared.push(item);
        }
    }

    /// Change the size of the screen, as a window resize would.
    pub fn resize(&self, size: Size) {
        lock(&self.sim).resize(size.width, size.height);
        self.shared.push(Item::Resize {
            cols: size.width,
            rows: size.height,
            apply: true,
        });
    }

    /// The rows of the screen, without their trailing spaces.
    #[must_use]
    pub fn screen_lines(&self) -> Vec<String> {
        lock(&self.sim).screen_lines()
    }

    /// The terminal history then the screen: every row printed so far that is still there.
    #[must_use]
    pub fn all_lines(&self) -> Vec<String> {
        lock(&self.sim).all_lines()
    }

    /// Make the next write to the terminal fail, as a terminal that went away would.
    pub fn fail_next_write(&self) {
        // The frame cut by the error leaves an unbalanced synchronized update.
        lock(&self.sim).lenient = true;
        self.fail.store(FAIL_ONCE, Ordering::SeqCst);
    }

    /// Make every write to the terminal fail from now on, as a terminal that is gone for good.
    pub fn fail_writes(&self) {
        lock(&self.sim).lenient = true;
        self.fail.store(FAIL_ALWAYS, Ordering::SeqCst);
    }
}

impl Session {
    /// A session on a simulated terminal of `size` (an emulator of the sequences tilefab
    /// writes), and a handle to push input events and read the screen. No keyboard thread
    /// runs, and termination signals are not listened to.
    ///
    /// ```
    /// use tilefab_core::layout::Size;
    /// use tilefab_session::{Session, SessionOptions};
    ///
    /// let (session, terminal) = Session::open_simulated(SessionOptions::new("> "), Size::new(40, 5))?;
    /// let mut out = session.writer();
    /// std::io::Write::write_all(&mut out, b"hello\n")?;
    /// session.finish_blocking(None)?;
    /// assert!(terminal.all_lines().iter().any(|line| line == "hello"));
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// The errors of starting the threads.
    pub fn open_simulated(
        options: SessionOptions,
        size: Size,
    ) -> io::Result<(Session, SimulatedTerminal)> {
        let sim = Arc::new(Mutex::new(Sim::new(size.width, size.height)));
        let fail = Arc::new(AtomicU8::new(WORK));
        let writer = SimWriter {
            sim: Arc::clone(&sim),
            fail: Arc::clone(&fail),
        };
        let backend = Backend::with_fixed(writer, size, Position::new(0, 0));
        let terminal = Terminal::with_options(
            backend,
            TerminalOptions::default()
                .viewport(Viewport::Inline(1))
                .scroll_mode(options.scroll_mode),
        )?;
        let (session, _events) = Session::start(options, SimScreen(terminal), false)?;
        let shared = Arc::clone(session.shared());
        Ok((session, SimulatedTerminal { shared, sim, fail }))
    }
}
