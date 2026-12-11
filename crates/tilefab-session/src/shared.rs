//! The state shared by the session, its writers, the owner thread and the keyboard thread:
//! one queue of items behind a mutex, and two condition variables.
//!
//! The mutex is held only to push or pop items, never while drawing or writing to the
//! terminal: a write made from the owner thread itself (a `tracing` event raised while it
//! draws, routed back to a writer) never waits for it.

use std::collections::VecDeque;
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::ThreadId;

use crossterm::event::KeyEvent;
use tilefab_core::layout::Size;
use tilefab_core::text::Line;
use tilefab_input::{Completer, Hinter, Mask};

use crate::options::AfterClose;
use crate::status::StatusRow;
use crate::writer::encode_line;

/// The complete lines of one queue item: one kind of content per item.
pub(crate) enum Lines {
    /// Raw lines from `io::Write`, decoded by `Line::from_ansi` on the owner thread.
    Ansi(Vec<String>),
    /// Lines already styled.
    Styled(Vec<Line<'static>>),
}

impl Lines {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Ansi(lines) => lines.is_empty(),
            Self::Styled(lines) => lines.is_empty(),
        }
    }

    /// The bytes they count in the budget: each line and its `\n` (styles count nothing).
    pub fn bytes(&self) -> usize {
        match self {
            Self::Ansi(lines) => lines.iter().map(|line| line.len() + 1).sum(),
            Self::Styled(lines) => lines.iter().map(line_bytes).sum(),
        }
    }

    /// The lines to draw: the raw ones filtered by `Line::from_ansi`, the styled ones as
    /// they are (the cell layer filters every path to the screen).
    pub fn into_lines(self) -> Vec<Line<'static>> {
        match self {
            Self::Ansi(lines) => lines.iter().map(|line| Line::from_ansi(line)).collect(),
            Self::Styled(lines) => lines,
        }
    }
}

/// The bytes a styled line counts in the budget: those of its text, and one for its `\n`.
pub(crate) fn line_bytes(line: &Line<'_>) -> usize {
    line.spans
        .iter()
        .map(|span| span.content.len())
        .sum::<usize>()
        + 1
}

/// One thing for the owner thread to do, in the order it was queued.
pub(crate) enum Item {
    /// The complete lines of one `write` call, and the bytes they count in the budget.
    Output {
        lines: Lines,
        bytes: usize,
    },
    Key(KeyEvent),
    Paste(String),
    /// The terminal size changed. `apply`: a simulated terminal, whose backend must be
    /// given the new size.
    Resize {
        cols: u16,
        rows: u16,
        apply: bool,
    },
    History(String),
    ClearScreen,
    Prompt(Line<'static>),
    /// A new completer for the line editor (`SessionControl::set_completer`).
    Completer(Option<Box<dyn Completer>>),
    /// A new hinter for the line editor (`SessionControl::set_hinter`).
    Hinter(Option<Box<dyn Hinter>>),
    /// Read the next line as a secret (`SessionControl::ask_secret`).
    AskSecret {
        prompt: Line<'static>,
        mask: Mask,
    },
    /// Abandon the secret being read, if any (`SessionControl::cancel_secret`).
    CancelSecret,
    /// New status rows, after `lines` (printed in the same frame), and the bytes these
    /// lines count in the budget.
    Status {
        rows: Vec<StatusRow>,
        lines: Lines,
        bytes: usize,
    },
    /// The keyboard thread could not read: the session ends.
    InputError(io::Error),
    /// Run a function on the owner thread (tests).
    #[cfg(test)]
    Run(Box<dyn FnOnce() + Send>),
}

/// What a `SessionWriter::write` does (see the writer rules).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriterState {
    /// Queue the lines for the owner thread.
    Open,
    /// The terminal is being restored: wait, so that nothing reaches stderr while raw mode
    /// and the viewport are still active.
    Closing,
    /// The session is over: see [`AfterClose`].
    Closed,
}

pub(crate) struct State {
    pub items: VecDeque<Item>,
    /// Bytes of output queued here or waiting in the owner thread, not yet handed to the
    /// terminal.
    pub bytes: usize,
    pub writers: WriterState,
    /// `finish` was called, and not taken by the owner thread yet.
    pub finish: Option<Finish>,
    /// `finish` was called (it stays true once the owner thread takes it).
    pub finish_requested: bool,
    /// Lines written by the owner thread itself while closing: printed after the
    /// restoration, as writes after close.
    pub late: Vec<Lines>,
}

impl State {
    /// Whether the session still takes changes of the prompt line: not once `finish` was
    /// called, nor once the session is closing.
    pub fn is_open(&self) -> bool {
        self.writers == WriterState::Open && !self.finish_requested
    }
}

/// A call to `finish`, with its message.
pub(crate) struct Finish {
    pub message: Option<String>,
}

/// Where writes after close go.
pub(crate) enum LateSink {
    Stderr,
    /// A buffer standing for stderr, and whether it is a terminal (tests).
    #[cfg(test)]
    Memory {
        buffer: std::sync::Arc<Mutex<Vec<u8>>>,
        terminal: bool,
    },
}

pub(crate) struct Shared {
    pub state: Mutex<State>,
    /// Wakes the owner thread: an item was queued, or `finish` was called.
    pub owner_wake: Condvar,
    /// Wakes the writers waiting for room in the budget or for the end of the closing.
    pub writers_wake: Condvar,
    pub budget: usize,
    pub after_close: AfterClose,
    /// The owner thread, whose writes never wait.
    pub owner: OnceLock<ThreadId>,
    /// Asks the keyboard thread to stop.
    pub stop_input: AtomicBool,
    /// The terminal size known to the session (0 × 0 once it is closed).
    cols: AtomicU16,
    rows: AtomicU16,
    pub late_sink: Mutex<LateSink>,
    /// The last error writing the history file, for `Session::take_history_error`.
    pub history_error: Mutex<Option<io::Error>>,
    /// A writer of `SessionWriter::capture`: lines go here instead of a terminal.
    #[cfg(any(test, feature = "testing"))]
    pub capture: Option<std::sync::mpsc::Sender<Line<'static>>>,
    /// A handle of `SessionStatus::capture`: updates go here instead of a terminal.
    #[cfg(any(test, feature = "testing"))]
    pub status_capture: Option<std::sync::mpsc::Sender<crate::testing::StatusUpdate>>,
    /// The session is over: the signal listener now ends the process on any signal.
    #[cfg(feature = "signals")]
    pub signals_exit: AtomicBool,
}

impl Shared {
    pub fn new(budget: usize, after_close: AfterClose) -> Self {
        Self {
            state: Mutex::new(State {
                items: VecDeque::new(),
                bytes: 0,
                writers: WriterState::Open,
                finish: None,
                finish_requested: false,
                late: Vec::new(),
            }),
            owner_wake: Condvar::new(),
            writers_wake: Condvar::new(),
            budget,
            after_close,
            owner: OnceLock::new(),
            stop_input: AtomicBool::new(false),
            cols: AtomicU16::new(0),
            rows: AtomicU16::new(0),
            late_sink: Mutex::new(LateSink::Stderr),
            history_error: Mutex::new(None),
            #[cfg(any(test, feature = "testing"))]
            capture: None,
            #[cfg(any(test, feature = "testing"))]
            status_capture: None,
            #[cfg(feature = "signals")]
            signals_exit: AtomicBool::new(false),
        }
    }

    /// The terminal size known to the session.
    pub fn size(&self) -> Size {
        Size::new(
            self.cols.load(Ordering::SeqCst),
            self.rows.load(Ordering::SeqCst),
        )
    }

    pub fn set_size(&self, size: Size) {
        self.cols.store(size.width, Ordering::SeqCst);
        self.rows.store(size.height, Ordering::SeqCst);
    }

    /// The state, even if a thread panicked while holding it: the queue stays usable, and
    /// the panic is reported by the owner thread itself.
    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queue `item` for the owner thread (no budget: only output counts).
    pub fn push(&self, item: Item) {
        self.lock().items.push_back(item);
        self.owner_wake.notify_one();
    }

    /// Whether the calling thread is the owner thread.
    fn on_owner_thread(&self) -> bool {
        self.owner.get() == Some(&std::thread::current().id())
    }

    /// Queue `item` if the session still takes changes (see [`State::is_open`]); return
    /// whether it was queued. Never waits.
    pub fn push_if_open(&self, item: Item) -> bool {
        let mut state = self.lock();
        if !state.is_open() {
            // `item` (a completer, a hinter) is dropped after the lock is released.
            return false;
        }
        state.items.push_back(item);
        drop(state);
        self.owner_wake.notify_one();
        true
    }

    /// Send `lines` to the receiver of `SessionWriter::capture`, if this writer has one;
    /// give them back otherwise.
    #[cfg(any(test, feature = "testing"))]
    fn to_capture(&self, lines: Lines) -> Option<Lines> {
        let Some(capture) = &self.capture else {
            return Some(lines);
        };
        for line in lines.into_lines() {
            // The receiver may be gone: the lines are then dropped, as it asked.
            let _ = capture.send(line);
        }
        None
    }

    /// Without the `testing` feature, no writer captures its lines.
    #[cfg(not(any(test, feature = "testing")))]
    #[expect(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        reason = "the same signature as with the `testing` feature"
    )]
    fn to_capture(&self, lines: Lines) -> Option<Lines> {
        Some(lines)
    }

    /// Queue the complete `lines` of one `write` call, following the writer rules.
    pub fn submit(&self, lines: Lines) -> io::Result<()> {
        let Some(lines) = self.to_capture(lines) else {
            return Ok(());
        };
        self.submit_with(lines, None)
    }

    /// Queue `lines` as one item without waiting (`SessionWriter::try_write`): refused with
    /// `WouldBlock` when the budget is exceeded or the session is closing, except on the
    /// owner thread; after the close, a write after close.
    pub fn try_submit(&self, lines: Lines) -> io::Result<()> {
        let Some(lines) = self.to_capture(lines) else {
            return Ok(());
        };
        let bytes = lines.bytes();
        let mine = self.on_owner_thread();
        let mut state = self.lock();
        match state.writers {
            WriterState::Open if mine || state.bytes <= self.budget => {
                state.bytes += bytes;
                state.items.push_back(Item::Output { lines, bytes });
                drop(state);
                self.owner_wake.notify_one();
                Ok(())
            }
            WriterState::Closing if mine => {
                state.late.push(lines);
                Ok(())
            }
            WriterState::Open | WriterState::Closing => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "the session is busy: output not queued",
            )),
            WriterState::Closed => {
                drop(state);
                self.write_after_close(lines)
            }
        }
    }

    /// Replace the status rows (`SessionStatus::set`): never waits, does nothing once the
    /// session is closing, and replaces the last queued item when it is a status update
    /// without lines (latest wins).
    pub fn set_status(&self, rows: Vec<StatusRow>) {
        #[cfg(any(test, feature = "testing"))]
        if let Some(capture) = &self.status_capture {
            let _ = capture.send(crate::testing::StatusUpdate::new(Vec::new(), rows));
            return;
        }
        let mut state = self.lock();
        if state.writers != WriterState::Open {
            return;
        }
        if let Some(Item::Status {
            rows: pending,
            lines,
            ..
        }) = state.items.back_mut()
            && lines.is_empty()
        {
            // Not taken yet: the owner thread was woken when it was queued.
            *pending = rows;
            return;
        }
        state.items.push_back(Item::Status {
            rows,
            lines: Lines::Ansi(Vec::new()),
            bytes: 0,
        });
        drop(state);
        self.owner_wake.notify_one();
    }

    /// Queue `lines` then the status `rows`, in the same frame (`SessionStatus::print_and_set`):
    /// the lines follow the writer rules, the rows are dropped once the session is closing.
    pub fn print_and_set_status(&self, lines: Lines, rows: Vec<StatusRow>) -> io::Result<()> {
        #[cfg(any(test, feature = "testing"))]
        if let Some(capture) = &self.status_capture {
            let lines = lines.into_lines();
            let _ = capture.send(crate::testing::StatusUpdate::new(lines, rows));
            return Ok(());
        }
        self.submit_with(lines, Some(rows))
    }

    /// Queue `lines`, with status `rows` when given, following the writer rules: wait for
    /// room in the budget (except on the owner thread), wait during the closing, then go to
    /// the after-close destination. The rows are dropped once the session is closing.
    fn submit_with(&self, lines: Lines, rows: Option<Vec<StatusRow>>) -> io::Result<()> {
        let bytes = lines.bytes();
        let mine = self.on_owner_thread();
        let mut state = self.lock();
        loop {
            match state.writers {
                WriterState::Open if !mine && state.bytes > self.budget => {
                    state = self
                        .writers_wake
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                WriterState::Open => {
                    state.bytes += bytes;
                    let item = match rows {
                        Some(rows) => Item::Status { rows, lines, bytes },
                        None => Item::Output { lines, bytes },
                    };
                    state.items.push_back(item);
                    drop(state);
                    self.owner_wake.notify_one();
                    return Ok(());
                }
                // The owner thread restores the terminal: it cannot wait for itself.
                WriterState::Closing if mine => {
                    state.late.push(lines);
                    return Ok(());
                }
                WriterState::Closing => {
                    state = self
                        .writers_wake
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                WriterState::Closed => {
                    drop(state);
                    return self.write_after_close(lines);
                }
            }
        }
    }

    /// The writes of a closed session (see [`AfterClose`]).
    pub fn write_after_close(&self, lines: Lines) -> io::Result<()> {
        self.write_lines_after_close(&lines.into_lines())
    }

    /// [`write_after_close`](Self::write_after_close) for lines already converted.
    pub fn write_lines_after_close(&self, lines: &[Line<'_>]) -> io::Result<()> {
        if self.after_close == AfterClose::Discard {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the session is closed: output discarded",
            ));
        }
        let mut sink = self
            .late_sink
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match &mut *sink {
            LateSink::Stderr => {
                let stderr = io::stderr();
                let styled = stderr.is_terminal();
                // One lock of stderr per call: its lines stay together.
                write_lines(&mut stderr.lock(), lines, styled)
            }
            #[cfg(test)]
            LateSink::Memory { buffer, terminal } => {
                let mut buffer = buffer.lock().unwrap_or_else(PoisonError::into_inner);
                write_lines(&mut *buffer, lines, *terminal)
            }
        }
    }

    /// Release `bytes` of the budget, and wake the writers waiting for room.
    pub fn release(&self, bytes: usize) {
        if bytes > 0 {
            let mut state = self.lock();
            state.bytes = state.bytes.saturating_sub(bytes);
        }
        self.writers_wake.notify_all();
    }
}

/// Write `lines`, without the characters tilefab never shows (see `encode_line`): styled again
/// with SGR when `styled`, as plain text otherwise. The original bytes never reach `out`.
fn write_lines(out: &mut impl Write, lines: &[Line<'_>], styled: bool) -> io::Result<()> {
    for line in lines {
        out.write_all(encode_line(line, styled).as_bytes())?;
        out.write_all(b"\n")?;
    }
    out.flush()
}

/// A copy of `error` (`io::Error` is not `Clone`): its kind and its message.
pub(crate) fn copy_error(error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), error.to_string())
}

/// The error of a session whose thread panicked.
pub(crate) fn panicked() -> io::Error {
    io::Error::other("session thread panicked")
}

/// The error of a session that has ended.
pub(crate) fn broken_pipe() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the session has ended")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared() -> Shared {
        Shared::new(usize::MAX, AfterClose::Discard)
    }

    fn rows(name: &str) -> Vec<StatusRow> {
        vec![StatusRow::Line(Line::from(name.to_string()))]
    }

    fn ansi(lines: &[&str]) -> Lines {
        Lines::Ansi(lines.iter().map(|line| (*line).to_string()).collect())
    }

    /// The text of `lines`, joined with `,`.
    fn joined(lines: &Lines) -> String {
        match lines {
            Lines::Ansi(lines) => lines.join(","),
            Lines::Styled(lines) => lines
                .iter()
                .map(|line| {
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect()
                })
                .collect::<Vec<String>>()
                .join(","),
        }
    }

    /// The queued items, as text: `out:<lines>` or `status:<rows>|<lines>`.
    fn queued(shared: &Shared) -> Vec<String> {
        let text = |row: &StatusRow| match row {
            StatusRow::Line(line) => line
                .spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>(),
            #[cfg(feature = "widget")]
            StatusRow::Widget(_) => "widget".to_string(),
        };
        shared
            .lock()
            .items
            .iter()
            .map(|item| match item {
                Item::Output { lines, .. } => format!("out:{}", joined(lines)),
                Item::Status { rows, lines, .. } => format!(
                    "status:{}|{}",
                    rows.iter().map(text).collect::<Vec<_>>().join(","),
                    joined(lines)
                ),
                _ => "other".to_string(),
            })
            .collect()
    }

    #[test]
    fn the_latest_pending_rows_win() {
        let shared = shared();
        shared.set_status(rows("10%"));
        shared.set_status(rows("20%"));
        assert_eq!(queued(&shared), ["status:20%|"]);
    }

    #[test]
    fn rows_stay_in_order_with_the_output() {
        let shared = shared();
        shared.set_status(rows("10%"));
        shared.submit(ansi(&["line"])).unwrap();
        shared.set_status(rows("20%"));
        assert_eq!(queued(&shared), ["status:10%|", "out:line", "status:20%|"]);
    }

    #[test]
    fn an_update_with_lines_is_never_replaced() {
        let shared = shared();
        shared
            .print_and_set_status(ansi(&["done"]), rows("a"))
            .unwrap();
        shared.set_status(rows("b"));
        assert_eq!(queued(&shared), ["status:a|done", "status:b|"]);
    }

    #[test]
    fn rows_are_dropped_once_the_session_closes() {
        for state in [WriterState::Closing, WriterState::Closed] {
            let shared = shared();
            shared.lock().writers = state;
            shared.set_status(rows("late"));
            shared.set_status(Vec::new());
            assert_eq!(queued(&shared), Vec::<String>::new(), "{state:?}");
        }
    }

    #[test]
    fn printed_lines_count_in_the_budget() {
        let shared = shared();
        shared
            .print_and_set_status(ansi(&["abc", "de"]), Vec::new())
            .unwrap();
        // Each line and its `\n`.
        assert_eq!(shared.lock().bytes, 7);
        assert!(matches!(
            shared.lock().items.back(),
            Some(Item::Status { bytes: 7, .. })
        ));
        shared.set_status(rows("x"));
        assert_eq!(shared.lock().bytes, 7, "rows count nothing");
    }

    #[test]
    fn print_and_set_after_the_close_is_a_late_write() {
        let shared = shared();
        shared.lock().writers = WriterState::Closed;
        let error = shared
            .print_and_set_status(ansi(&["late"]), rows("x"))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(queued(&shared), Vec::<String>::new());
    }
}
