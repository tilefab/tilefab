// The crate documentation (the docs.rs front page) is README.md, also the crates.io page:
// one text for both, and its example is compiled as a doctest. That example needs the
// `widget` feature; without it, a short description stands in.
#![cfg_attr(feature = "widget", doc = include_str!("../README.md"))]
#![cfg_attr(
    not(feature = "widget"),
    doc = "Small TUI library on crossterm with a variable-height inline viewport (built \
           without the `widget` feature: see README.md for the full introduction)."
)]
// The entire public API is documented; the lint catches omissions.
#![warn(missing_docs)]

// The quickstart (QUICKSTART.md) and the guide (GUIDE.md), shown on docs.rs as two empty
// modules: their examples are compiled and run by `cargo test` as doctests, so that the
// documents cannot drift from the API. They use both optional features.
#[cfg(all(any(doc, doctest), feature = "widget", feature = "input"))]
pub mod quickstart {
    #![doc = include_str!("../QUICKSTART.md")]
}

#[cfg(all(any(doc, doctest), feature = "widget", feature = "input"))]
pub mod guide {
    #![doc = include_str!("../GUIDE.md")]
}

/// The crossterm version tilefab is built on, for key events (`LineEditor::handle_key`,
/// `KeyBinding`) and terminal queries: use it instead of a separate `crossterm` dependency,
/// so that both always match.
pub use crossterm;

pub use tilefab_core::{
    Alignment, Buffer, Cell, Color, Constraint, Direction, Grapheme, Layout, Line, Margin,
    Modifier, Position, Rect, Size, Span, StatefulWidget, Style, Stylize, Text, Widget, convert,
    grapheme_width, graphemes, is_forbidden, is_unsafe_format, str_width, wrap,
};
#[cfg(feature = "input")]
pub use tilefab_input::{
    Candidate, Command as EditorCommand, Completer, Completions, EditorConfig, EditorEvent,
    EditorStyles, Hinter, History, HistoryHinter, KeyBinding, Keymap, LineEditor, Mask,
};
#[cfg(feature = "tokio")]
pub use tilefab_session::{
    AfterClose, DEFAULT_OUTPUT_BUDGET, Secret, Session, SessionControl, SessionEvent,
    SessionOptions, SessionStatus, SessionWriter, StatusRow,
};
#[cfg(all(feature = "tokio", feature = "testing"))]
pub use tilefab_session::{CapturedLines, CapturedStatus, SimulatedTerminal, StatusUpdate};
#[cfg(feature = "signals")]
pub use tilefab_session::{FORCE_EXIT_GRACE, SecondSignal, Signal};
pub use tilefab_term::{
    Backend, ClearType, DefaultTerminal, Frame, MAX_PENDING_LINES, MAX_SCREEN_HEIGHT,
    MAX_SCREEN_WIDTH, ScrollMode, Terminal, TerminalGuard, TerminalOptions, Viewport,
    init_fullscreen, init_inline, init_with_options, install_fatal_panic_hook, install_panic_hook,
    is_ctrl_c, poll_key, restore, viewport,
};
#[cfg(feature = "widget")]
pub use tilefab_widget::{
    BuildError, DEFAULT_TARGET_WIDTH, Entry, EntryProblem, LineWidget, LineWidgetBuilder, ListName,
    MAX_ENTRIES, MAX_NAMES, MAX_VALUE_DECIMALS, Rank, TimeField, TokenProblem, UpdateError,
    ValueShape, WallTime, Warning, symbols,
};
