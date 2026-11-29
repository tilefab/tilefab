//! [`SessionOptions`], [`AfterClose`] and [`SessionEvent`].

use std::time::Duration;

use tilefab_core::text::Line;
use tilefab_input::{EditorConfig, History};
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
#[derive(Debug)]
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
    /// [`DEFAULT_OUTPUT_BUDGET`], 16 MiB). Beyond it, writes wait for the terminal: see
    /// [`SessionWriter`](crate::SessionWriter).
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
        }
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
    /// A termination signal: the application should [`finish`](crate::Session::finish) and
    /// exit with [`signal.exit_code()`](Signal::exit_code). The session keeps running until
    /// then.
    #[cfg(feature = "signals")]
    Terminated {
        /// The signal received.
        signal: Signal,
    },
}
