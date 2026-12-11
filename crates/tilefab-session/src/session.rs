//! [`Session`]: the terminal owner, its threads, and its events.

use std::io::{self, BufWriter, Stdout};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::Duration;

use crossterm::event::{self, Event, KeyEventKind};
use tilefab_core::layout::Size;
use tilefab_core::text::Line;
use tilefab_input::{Completer, Hinter, LineEditor, Mask};
use tilefab_term::{DefaultTerminal, Terminal, TerminalOptions, Viewport, init_with_options};
use tokio::sync::{mpsc, oneshot};

use crate::control::SessionControl;
use crate::options::{HinterChoice, SessionEvent, SessionOptions};
use crate::owner::{Owner, Screen};
use crate::shared::{Finish, Item, Lines, Shared, WriterState, broken_pipe, panicked};
use crate::status::{SessionStatus, StatusRow};
use crate::writer::SessionWriter;

/// How long the keyboard thread waits for an event before checking whether it must stop,
/// and releasing crossterm's input lock (the cursor position query after a resize needs it).
const KEYBOARD_POLL: Duration = Duration::from_millis(50);

/// A readline-style prompt session: a prompt at the bottom of the terminal, output printed
/// above it from any thread or task through [`SessionWriter`]s, and the user's input as
/// awaitable [`SessionEvent`]s.
///
/// The session owns the terminal. Two threads do the work: `tilefab-session`, the only code
/// that writes to the terminal (it holds the [`Terminal`] and the [`LineEditor`], and draws
/// one frame per batch of queued output and keys), and `tilefab-keys`, which reads the
/// keyboard. The session spawns no tokio task and needs no runtime (except with the
/// `signals` feature): it works from any executor, and from synchronous code with
/// [`finish_blocking`](Self::finish_blocking).
///
/// Not `Clone`; `Send + Sync`. End it with [`finish`](Self::finish), which reports the
/// errors; dropping it shuts it down the same way, blocking the dropping thread, and ignores
/// them.
///
/// ```no_run
/// use std::io::Write;
///
/// use tilefab_core::text::Line;
/// use tilefab_session::{Session, SessionEvent, SessionOptions};
///
/// # async fn run() -> std::io::Result<()> {
/// let Some(mut session) = Session::open(SessionOptions::new(Line::from_ansi("\x1b[1;32m>\x1b[0m ")))?
/// else {
///     return Ok(()); // not a terminal: run without the prompt
/// };
/// let mut out = session.writer();
/// loop {
///     match session.next_event().await? {
///         SessionEvent::Line(line) if line == "quit" => break,
///         SessionEvent::Line(line) => writeln!(out, "you typed {line:?}")?,
///         SessionEvent::Interrupted { .. } | SessionEvent::Eof => break,
///         _ => {}
///     }
/// }
/// session.finish(Some("bye")).await
/// # }
/// ```
pub struct Session {
    shared: Arc<Shared>,
    events: mpsc::UnboundedReceiver<io::Result<SessionEvent>>,
    /// `next_event` returned the error of the session: later calls get `BrokenPipe`.
    failed: bool,
    owner: Option<JoinHandle<()>>,
    /// The result of the shutdown; `None` once `finish` took it.
    done: Option<oneshot::Receiver<io::Result<()>>>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("failed", &self.failed)
            .finish_non_exhaustive()
    }
}

/// The real terminal: stdout, with the guard that set raw mode up.
struct RealScreen(DefaultTerminal);

impl Screen for RealScreen {
    type Writer = BufWriter<Stdout>;

    fn terminal(&mut self) -> &mut Terminal<Self::Writer> {
        &mut self.0
    }

    fn finish(self) -> io::Result<()> {
        // Clears the viewport (writing the rows still pending), then restores raw mode,
        // the cursor and bracketed paste.
        self.0.finish()
    }
}

impl Session {
    /// Set the terminal up (raw mode, an inline viewport, bracketed paste) and start the
    /// owner and keyboard threads.
    ///
    /// # Errors
    ///
    /// `Ok(None)` when stdin or stdout is not a terminal; every other error is returned: an
    /// [`io::ErrorKind::AlreadyExists`] error when a terminal guard (another session, a
    /// `DefaultTerminal`) is alive, the errors of setting the terminal up and of starting
    /// the threads, and, with the `signals` feature and
    /// `SessionOptions::handle_signals`, an
    /// [`io::ErrorKind::InvalidInput`] error outside a tokio runtime (or the error of
    /// registering the signal handlers). The terminal is restored before an error is
    /// returned.
    pub fn open(options: SessionOptions) -> io::Result<Option<Session>> {
        #[cfg(feature = "signals")]
        let runtime = crate::signals::runtime(&options)?;
        let terminal_options = TerminalOptions::default()
            .viewport(Viewport::Inline(1))
            .scroll_mode(options.scroll_mode);
        let terminal = match init_with_options(terminal_options) {
            Ok(terminal) => terminal,
            Err(error) if error.kind() == io::ErrorKind::Unsupported => return Ok(None),
            Err(error) => return Err(error),
        };
        // `ESC[?2004h`: a paste arrives as one `Event::Paste`, not as keys (the restoration
        // turns it off). Ignored by terminals without it, as its error is here.
        let _ = crossterm::execute!(io::stdout(), crossterm::event::EnableBracketedPaste);
        let (session, events) = Self::start(options, RealScreen(terminal), true)?;
        #[cfg(feature = "signals")]
        if let Some((runtime, second)) = runtime
            && let Err(error) = crate::signals::listen(&runtime, &session.shared, events, second)
        {
            drop(session);
            return Err(error);
        }
        #[cfg(not(feature = "signals"))]
        drop(events);
        Ok(Some(session))
    }

    /// Start the threads on `screen`; also return a sender of events, for the signal
    /// listener.
    pub(crate) fn start<S: Screen>(
        options: SessionOptions,
        screen: S,
        keyboard: bool,
    ) -> io::Result<(Session, mpsc::UnboundedSender<io::Result<SessionEvent>>)> {
        let mut screen = screen;
        let shared = Arc::new(Shared::new(options.output_budget, options.after_close));
        // The size at the start; the owner thread updates it on each resize.
        shared.set_size(screen.terminal().backend().size()?);
        let (events_tx, events) = mpsc::unbounded_channel();
        // Created before the threads: the result of the shutdown cannot be missed.
        let (done_tx, done) = oneshot::channel();
        let mut editor = LineEditor::new(options.editor);
        if let Some(history) = options.history {
            editor = editor.with_history(history);
        }
        if let Some(completer) = options.completer {
            editor = editor.with_completer(completer);
        }
        editor = match options.hinter {
            HinterChoice::Default => editor,
            HinterChoice::Custom(hinter) => editor.with_hinter(hinter),
            HinterChoice::Off => editor.without_hinter(),
        };
        let mut owner = Owner::new(
            Arc::clone(&shared),
            screen,
            editor,
            options.prompt,
            options.echo_submitted,
            events_tx.clone(),
        );
        owner.status_tick = options.status_tick;
        if keyboard {
            let shared = Arc::clone(&shared);
            owner.keyboard = Some(
                std::thread::Builder::new()
                    .name("tilefab-keys".into())
                    .spawn(move || read_keys(&shared))?,
            );
        }
        let spawned = std::thread::Builder::new()
            .name("tilefab-session".into())
            .spawn(move || owner.run(done_tx));
        let owner = match spawned {
            Ok(owner) => owner,
            Err(error) => {
                // The owner (and the terminal it held) was dropped: the terminal is
                // restored. The keyboard thread stops at its next poll.
                shared.stop_input.store(true, Ordering::SeqCst);
                return Err(error);
            }
        };
        Ok((
            Session {
                shared,
                events,
                failed: false,
                owner: Some(owner),
                done: Some(done),
            },
            events_tx,
        ))
    }

    /// The terminal size known to the session: read at `open`, updated by the owner thread
    /// before it sends [`SessionEvent::Resized`], `0 × 0` once the session is closed.
    #[must_use]
    pub fn size(&self) -> Size {
        self.shared.size()
    }

    /// A new writer printing above the prompt.
    #[must_use]
    pub fn writer(&self) -> SessionWriter {
        SessionWriter::new(Arc::clone(&self.shared))
    }

    /// Wait for the next event.
    ///
    /// Cancel-safe: dropping the future loses nothing, so it can be raced in `select!` or
    /// created again at every loop iteration.
    ///
    /// # Errors
    ///
    /// A terminal write error, a keyboard read error or a panic of a session thread ends
    /// the session: that error is returned once (a panic as an [`io::ErrorKind::Other`]
    /// error, *session thread panicked*), then [`io::ErrorKind::BrokenPipe`] errors.
    /// [`finish`](Self::finish) returns the same first error.
    pub async fn next_event(&mut self) -> io::Result<SessionEvent> {
        if self.failed {
            return Err(broken_pipe());
        }
        match self.events.recv().await {
            Some(Ok(event)) => Ok(event),
            Some(Err(error)) => {
                self.failed = true;
                Err(error)
            }
            None => {
                self.failed = true;
                Err(broken_pipe())
            }
        }
    }

    /// Record `line` in the history (filtered as `History::add`), after everything already
    /// queued. With [`EditorConfig::auto_history`](tilefab_input::EditorConfig::auto_history)
    /// turned off, the application records the lines it wants this way.
    pub fn add_history(&self, line: &str) {
        self.control().add_history(line);
    }

    /// Clear the screen and put the prompt on the top row, once the output queued before
    /// this call has been printed (see `Terminal::clear_screen`). The terminal history is
    /// kept.
    pub fn clear_screen(&self) {
        self.control().clear_screen();
    }

    /// Replace the status rows drawn between the output and the prompt (none by default),
    /// from the next frame on, in order with the output written before this call. At least
    /// half the screen stays for the output: rows beyond that are summarized on a last
    /// `+n more` row.
    ///
    /// While there are status rows, the session also redraws every
    /// [`status_tick`](SessionOptions::status_tick).
    pub fn set_status(&self, rows: Vec<StatusRow>) {
        self.status().set(rows);
    }

    /// Print `text` (its lines, filtered like a [`SessionWriter`]'s) then replace the status
    /// rows, in the same frame: the printed lines fill the rows the status area gives back, so
    /// a finished task prints its last line and leaves the status area at once, without a
    /// blank row. A write followed by [`set_status`](Self::set_status) may be drawn in two
    /// frames.
    pub fn print_and_set_status(&self, text: &str, rows: Vec<StatusRow>) {
        // Only fails once the session is closed, which this session is not.
        let _ = self.status().print_and_set(text, rows);
    }

    /// [`print_and_set_status`](Self::print_and_set_status), with lines already styled:
    /// nothing is decoded, each item is one line (see [`SessionWriter::write_lines`]).
    pub fn print_lines_and_set_status<I>(&self, lines: I, rows: Vec<StatusRow>)
    where
        I: IntoIterator<Item = Line<'static>>,
    {
        // Only fails once the session is closed, which this session is not.
        let _ = self.status().print_lines_and_set(lines, rows);
    }

    /// A handle on the status rows of this session, to update them from any thread or task
    /// (see [`SessionStatus`]).
    #[must_use]
    pub fn status(&self) -> SessionStatus {
        SessionStatus::new(Arc::clone(&self.shared))
    }

    /// The last error writing the history file, once (see `History::take_error`): the
    /// session checks after each submitted line and each [`add_history`](Self::add_history).
    /// The history keeps working in memory after it (no more writes to the file).
    #[must_use]
    pub fn take_history_error(&self) -> Option<io::Error> {
        self.shared
            .history_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// Replace the prompt from the next frame on.
    pub fn set_prompt(&self, prompt: Line<'static>) {
        self.control().set_prompt(prompt);
    }

    /// Replace the completer of the line editor, from the next key on (see
    /// [`SessionControl::set_completer`]).
    pub fn set_completer(&self, completer: Option<Box<dyn Completer>>) {
        self.control().set_completer(completer);
    }

    /// Replace the hinter of the line editor, from the next frame on (see
    /// [`SessionControl::set_hinter`]).
    pub fn set_hinter(&self, hinter: Option<Box<dyn Hinter>>) {
        self.control().set_hinter(hinter);
    }

    /// Read the next line as a secret (see [`SessionControl::ask_secret`]).
    pub fn ask_secret(&self, prompt: Line<'static>, mask: Mask) {
        self.control().ask_secret(prompt, mask);
    }

    /// Abandon the secret being read, if any (see [`SessionControl::cancel_secret`]).
    pub fn cancel_secret(&self) {
        self.control().cancel_secret();
    }

    /// A handle controlling the prompt line of this session from any thread or task: the
    /// prompt, the completer, the hinter, the history and the screen (see
    /// [`SessionControl`]).
    #[must_use]
    pub fn control(&self) -> SessionControl {
        SessionControl::new(Arc::clone(&self.shared))
    }

    /// Orderly shutdown, on the owner thread: stop the keyboard thread; print everything
    /// queued, including what writers send meanwhile; then make new writes wait; print
    /// `message` (filtered by `Text::from_ansi`) above the viewport; clear the viewport and
    /// restore the terminal (the shell continues where the viewport was); let the waiting
    /// writes through (see [`AfterClose`](crate::AfterClose)). With the `signals` feature, a
    /// termination signal received after that ends the process at once with its exit code
    /// (the terminal is already restored): a program that hangs after `finish` stays killable.
    ///
    /// # Errors
    ///
    /// The first error met since the session opened (see [`next_event`](Self::next_event)),
    /// or by the shutdown itself.
    pub async fn finish(mut self, message: Option<&str>) -> io::Result<()> {
        self.request_finish(message);
        let done = self.done.take();
        // The owner thread ends right after sending the result: not joined, so that this
        // future never blocks its executor.
        self.owner = None;
        match done {
            Some(done) => done.await.unwrap_or_else(|_| Err(panicked())),
            None => Err(broken_pipe()),
        }
    }

    /// [`finish`](Self::finish), blocking the calling thread: for synchronous programs.
    /// Do not call it from an async task (it would block a worker of the executor).
    ///
    /// # Errors
    ///
    /// The same as [`finish`](Self::finish).
    pub fn finish_blocking(mut self, message: Option<&str>) -> io::Result<()> {
        self.request_finish(message);
        self.wait_for_owner()
    }

    fn request_finish(&self, message: Option<&str>) {
        let mut state = self.shared.lock();
        // The `SessionControl`s stop taking changes from now on.
        state.finish_requested = true;
        if state.writers == WriterState::Closed {
            // The session already ended (it failed): the message goes where late output goes.
            drop(state);
            if let Some(message) = message {
                let _ = self
                    .shared
                    .write_after_close(Lines::Ansi(vec![message.to_string()]));
            }
            return;
        }
        if state.finish.is_none() {
            state.finish = Some(Finish {
                message: message.map(str::to_string),
            });
        }
        drop(state);
        self.shared.owner_wake.notify_one();
    }

    /// Join the owner thread, and take the result it sent.
    fn wait_for_owner(&mut self) -> io::Result<()> {
        let joined = self.owner.take().map(JoinHandle::join);
        let result = self.done.take().map(|mut done| done.try_recv());
        match (joined, result) {
            (Some(Err(_)), _) | (_, Some(Err(_))) => Err(panicked()),
            (_, Some(Ok(result))) => result,
            (_, None) => Err(broken_pipe()),
        }
    }

    /// The shared state (tests and the simulated terminal).
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }
}

impl Drop for Session {
    /// Without [`finish`](Session::finish): the same shutdown, waited for on this thread,
    /// its errors ignored.
    fn drop(&mut self) {
        if self.done.is_some() {
            self.request_finish(None);
            let _ = self.wait_for_owner();
        }
    }
}

/// The keyboard thread: poll then read crossterm events, until the session stops it or a
/// read fails (pushed as an error, which ends the session).
fn read_keys(shared: &Shared) {
    loop {
        if shared.stop_input.load(Ordering::SeqCst) {
            return;
        }
        let event = match event::poll(KEYBOARD_POLL) {
            Ok(true) => event::read(),
            Ok(false) => continue,
            Err(error) => Err(error),
        };
        match event {
            Ok(event) => {
                if let Some(item) = item_of(event) {
                    shared.push(item);
                }
            }
            Err(error) => {
                shared.push(Item::InputError(error));
                return;
            }
        }
    }
}

/// The item of a crossterm event: key presses and repeats, pastes and resizes; `None` for
/// the others (key releases, mouse, focus).
pub(crate) fn item_of(event: Event) -> Option<Item> {
    match event {
        Event::Key(key) if key.kind != KeyEventKind::Release => Some(Item::Key(key)),
        Event::Paste(text) => Some(Item::Paste(text)),
        Event::Resize(cols, rows) => Some(Item::Resize {
            cols,
            rows,
            apply: false,
        }),
        _ => None,
    }
}
