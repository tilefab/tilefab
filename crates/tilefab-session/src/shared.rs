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

use crate::options::AfterClose;
use crate::writer::encode_line;

/// One thing for the owner thread to do, in the order it was queued.
pub(crate) enum Item {
    /// The complete lines of one `write` call, and the bytes they count in the budget.
    Output {
        lines: Vec<String>,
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
    /// New status rows, after `lines` (printed in the same frame).
    Status {
        rows: Vec<crate::status::StatusRow>,
        lines: Vec<String>,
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
    /// `finish` was called.
    pub finish: Option<Finish>,
    /// Lines written by the owner thread itself while closing: printed after the
    /// restoration, as writes after close.
    pub late: Vec<String>,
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

    /// Queue the complete `lines` of one `write` call, following the writer rules.
    pub fn submit(&self, lines: Vec<String>) -> io::Result<()> {
        #[cfg(any(test, feature = "testing"))]
        if let Some(capture) = &self.capture {
            for line in lines {
                // The receiver may be gone: the lines are then dropped, as it asked.
                let _ = capture.send(Line::from_ansi(&line));
            }
            return Ok(());
        }
        let bytes = lines.iter().map(|line| line.len() + 1).sum();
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
                    state.items.push_back(Item::Output { lines, bytes });
                    drop(state);
                    self.owner_wake.notify_one();
                    return Ok(());
                }
                // The owner thread restores the terminal: it cannot wait for itself.
                WriterState::Closing if mine => {
                    state.late.extend(lines);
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
                    return self.write_after_close(&lines);
                }
            }
        }
    }

    /// The writes of a closed session (see [`AfterClose`]).
    pub fn write_after_close(&self, lines: &[String]) -> io::Result<()> {
        let lines: Vec<Line<'static>> = lines.iter().map(|line| Line::from_ansi(line)).collect();
        self.write_lines_after_close(&lines)
    }

    /// [`write_after_close`](Self::write_after_close) for lines already filtered.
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

/// Write `lines` (filtered by `Line::from_ansi`): styled again with SGR when `styled`, as plain
/// text otherwise. The original bytes never reach `out`.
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
