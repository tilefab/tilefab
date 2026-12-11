//! [`SessionOptions`], [`AfterClose`] and [`SessionEvent`].

use std::time::Duration;

use tilefab_core::text::Line;
use tilefab_input::{Completer, EditorConfig, Hinter, History};
use tilefab_term::ScrollMode;

#[cfg(feature = "signals")]
use crate::signals::{SecondSignal, Signal};

/// Default of [`SessionOptions::output_budget`]: 16 MiB.
pub const DEFAULT_OUTPUT_BUDGET: usize = 16 * 1024 * 1024;

/// Settings of a [`Session`](crate::Session). Start from [`SessionOptions::new`] and chain
/// the setters.
///
/// New fields may come in minor versions, so it cannot be written as a struct literal outside
/// this crate.
#[non_exhaustive]
pub struct SessionOptions {
    /// Prompt drawn before the edited line. Build it with
    /// [`Line::from_ansi`] when the application describes it with SGR sequences.
    pub prompt: Line<'static>,
    /// Line editor settings. The session changes none of them.
    pub editor: EditorConfig,
    /// Initial history (for instance one loaded by [`History::with_file`]); default: an empty
    /// history in memory, of [`EditorConfig::history_capacity`] entries.
    pub history: Option<History>,
    /// Print the prompt and the submitted line above the viewport when Enter is pressed,
    /// before sending [`SessionEvent::Line`] (default true: what a shell or a readline
    /// library shows).
    pub echo_submitted: bool,
    /// Most bytes of output queued by the writers and not yet drawn (default
    /// [`DEFAULT_OUTPUT_BUDGET`], 16 MiB). Beyond it, writes wait for the terminal, and a
    /// larger `write` call is queued in parts of at most this size (64 KiB at least): see
    /// [`SessionWriter`](crate::SessionWriter). It counts the bytes written, not the memory
    /// the lines take once styled and wrapped.
    pub output_budget: usize,
    /// Scroll mode of the inline terminal (default [`ScrollMode::Screen`]).
    pub scroll_mode: ScrollMode,
    /// Redraw period while status rows exist (default 100 ms), for rows that change on their
    /// own (a time, a spinner); no periodic redraw without status rows.
    pub status_tick: Duration,
    /// Where writes go once the session has closed (default [`AfterClose::Stderr`]).
    pub after_close: AfterClose,
    /// Report termination signals as [`SessionEvent::Terminated`] (default true).
    #[cfg(feature = "signals")]
    pub handle_signals: bool,
    /// What a later termination signal does (default [`SecondSignal::ForceExit`]).
    #[cfg(feature = "signals")]
    pub second_signal: SecondSignal,
    /// Set by [`completer`](Self::completer).
    pub(crate) completer: Option<Box<dyn Completer>>,
    /// Set by [`hinter`](Self::hinter).
    pub(crate) hinter: HinterChoice,
}

/// The hint source of the session's editor.
pub(crate) enum HinterChoice {
    /// The editor's default, [`HistoryHinter`](tilefab_input::HistoryHinter).
    Default,
    Custom(Box<dyn Hinter>),
    /// No hints.
    Off,
}

impl std::fmt::Debug for SessionOptions {
    /// The completer and the hinter are shown as present or absent.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hinter = match self.hinter {
            HinterChoice::Default => "default",
            HinterChoice::Custom(_) => "custom",
            HinterChoice::Off => "none",
        };
        let mut debug = f.debug_struct("SessionOptions");
        debug
            .field("prompt", &self.prompt)
            .field("editor", &self.editor)
            .field("history", &self.history)
            .field("echo_submitted", &self.echo_submitted)
            .field("output_budget", &self.output_budget)
            .field("scroll_mode", &self.scroll_mode)
            .field("status_tick", &self.status_tick)
            .field("after_close", &self.after_close);
        #[cfg(feature = "signals")]
        debug
            .field("handle_signals", &self.handle_signals)
            .field("second_signal", &self.second_signal);
        debug
            .field("completer", &self.completer.is_some())
            .field("hinter", &hinter)
            .finish()
    }
}

impl SessionOptions {
    /// The default settings, with `prompt`.
    #[must_use]
    pub fn new(prompt: impl Into<Line<'static>>) -> Self {
        Self {
            prompt: prompt.into(),
            editor: EditorConfig::default(),
            history: None,
            echo_submitted: true,
            output_budget: DEFAULT_OUTPUT_BUDGET,
            scroll_mode: ScrollMode::default(),
            after_close: AfterClose::default(),
            status_tick: Duration::from_millis(100),
            #[cfg(feature = "signals")]
            handle_signals: true,
            #[cfg(feature = "signals")]
            second_signal: SecondSignal::default(),
            completer: None,
            hinter: HinterChoice::Default,
        }
    }

    /// Tab completion on the session's line editor (none by default). The completer runs on
    /// the session's thread, at each Tab: it must answer quickly and never block (no I/O
    /// that can wait, no lock held by a slow task), or the prompt freezes meanwhile.
    #[must_use]
    pub fn completer(mut self, completer: impl Completer + 'static) -> Self {
        self.completer = Some(Box::new(completer));
        self
    }

    /// Replace the hint source (default
    /// [`HistoryHinter`](tilefab_input::HistoryHinter)); `None` turns hints off. Like the
    /// completer, it runs on the session's thread and must not block.
    #[must_use]
    pub fn hinter(mut self, hinter: Option<Box<dyn Hinter>>) -> Self {
        self.hinter = hinter.map_or(HinterChoice::Off, HinterChoice::Custom);
        self
    }

    /// Set [`editor`](Self::editor).
    #[must_use]
    pub fn editor(mut self, editor: EditorConfig) -> Self {
        self.editor = editor;
        self
    }

    /// Set [`history`](Self::history).
    #[must_use]
    pub fn history(mut self, history: History) -> Self {
        self.history = Some(history);
        self
    }

    /// Set [`echo_submitted`](Self::echo_submitted).
    #[must_use]
    pub fn echo_submitted(mut self, echo: bool) -> Self {
        self.echo_submitted = echo;
        self
    }

    /// Set [`output_budget`](Self::output_budget).
    #[must_use]
    pub fn output_budget(mut self, bytes: usize) -> Self {
        self.output_budget = bytes;
        self
    }

    /// Set [`scroll_mode`](Self::scroll_mode).
    #[must_use]
    pub fn scroll_mode(mut self, mode: ScrollMode) -> Self {
        self.scroll_mode = mode;
        self
    }

    /// Set [`status_tick`](Self::status_tick).
    #[must_use]
    pub fn status_tick(mut self, period: Duration) -> Self {
        self.status_tick = period;
        self
    }

    /// Set [`after_close`](Self::after_close).
    #[must_use]
    pub fn after_close(mut self, after: AfterClose) -> Self {
        self.after_close = after;
        self
    }

    /// Set [`handle_signals`](Self::handle_signals).
    #[cfg(feature = "signals")]
    #[must_use]
    pub fn handle_signals(mut self, enabled: bool) -> Self {
        self.handle_signals = enabled;
        self
    }

    /// Set [`second_signal`](Self::second_signal).
    #[cfg(feature = "signals")]
    #[must_use]
    pub fn second_signal(mut self, policy: SecondSignal) -> Self {
        self.second_signal = policy;
        self
    }
}

/// Destination of [`SessionWriter`](crate::SessionWriter) output once the session has
/// closed.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AfterClose {
    /// Write complete lines to stderr, still filtered by
    /// [`Text::from_ansi`](tilefab_core::Text::from_ansi): with their colors when stderr is a
    /// terminal, as plain text otherwise.
    #[default]
    Stderr,
    /// Discard them: `write` returns an [`io::ErrorKind::BrokenPipe`](std::io::ErrorKind)
    /// error.
    Discard,
}

/// A line typed as a secret ([`SessionEvent::Secret`]). Its `Debug` output does not show it,
/// so that logging an event cannot leak it: read it with [`expose`](Self::expose) or
/// [`into_string`](Self::into_string).
///
/// tilefab does not wipe the memory that held it: the line editor's buffer and this value
/// are freed as any `String` is.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub(crate) fn new(text: String) -> Self {
        Self(text)
    }

    /// The text typed.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The text typed, as an owned `String`.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// What the user did, in application terms: what [`Session::next_event`] returns.
///
/// [`Session::next_event`]: crate::Session::next_event
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    /// Enter: the submitted line (possibly empty).
    Line(String),
    /// The terminal size changed; the viewport is already drawn at the new size.
    Resized {
        /// New width, in columns.
        cols: u16,
        /// New height, in rows.
        rows: u16,
    },
    /// Ctrl+C in normal editing mode. The line was cleared (unless
    /// [`EditorConfig::interrupt_clears_line`] is off) and, with
    /// [`echo_submitted`](SessionOptions::echo_submitted), printed above with a `^C` mark,
    /// as bash does.
    Interrupted {
        /// The text that was on the line (empty if none). Never recorded in the history.
        abandoned: String,
    },
    /// Ctrl+D on an empty line.
    Eof,
    /// Enter on the secret asked by [`SessionControl::ask_secret`]: its text (possibly empty).
    /// The prompt line is back to normal.
    ///
    /// [`SessionControl::ask_secret`]: crate::SessionControl::ask_secret
    Secret(Secret),
    /// The secret asked by [`SessionControl::ask_secret`] was abandoned: Ctrl+C, Ctrl+D on an
    /// empty line, or [`SessionControl::cancel_secret`]. The prompt line is back to normal.
    ///
    /// [`SessionControl::ask_secret`]: crate::SessionControl::ask_secret
    /// [`SessionControl::cancel_secret`]: crate::SessionControl::cancel_secret
    SecretCancelled,
    /// A termination signal: the application should [`finish`](crate::Session::finish) and
    /// exit with [`signal.exit_code()`](Signal::exit_code). The session keeps running until
    /// then.
    #[cfg(feature = "signals")]
    Terminated {
        /// The signal received.
        signal: Signal,
    },
}
