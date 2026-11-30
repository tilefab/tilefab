# Changelog

All notable changes to the published crates (`tilefab`, its `tilefab-*` layers and
`widget-demo`) are listed here. Up to 0.1.99 the crates shared one version; since then each crate
has its own, whose patch number goes up at each commit that changes it: the entries name their
crate, and a dated section lists the versions published. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and the project follows [Semantic Versioning](https://semver.org/) (in `0.x`, a minor version may
break the API).

## [Unreleased]

### Changed

- Each crate has its own version (all start at 0.1.99), raised at each commit that changes it;
  the requirements between them name the major and minor numbers only (`"0.1"`).

## [0.1.99] - 2026-11-30

### Added

- `SessionStatus` (`tilefab-session`, re-exported by `tilefab`), from `Session::status()`: a
  `Clone + Send + Sync` handle that replaces the status rows from any thread or task (`set`,
  `print_and_set`, `clear`), in order with the output, without going through the code that
  awaits the session's events. After `finish`, `set` and `clear` do nothing. With the
  `testing` feature, `SessionStatus::capture()` gives a handle and its `CapturedStatus`
  updates (`StatusUpdate`). The `session` example drives its rows this way (`--ticker` adds
  a row that moves without input), checked by `tools/check_session.py`.

### Changed

- Pending status updates are coalesced: a new set of rows replaces the previous one when the
  session has not drawn it yet and no output was queued in between, so frequent refreshes no
  longer pile up stale frames. `print_and_set_status` now counts its lines in the output
  budget, like a `SessionWriter`. `tools/record_check.sh` passes extra arguments to its
  command.

## [0.1.98] - 2026-11-30

### Added

- `symbols` module (`tilefab-widget`, re-exported by `tilefab`): ready-made sets of symbols for
  the `symbols` list of a `LineWidget`, named after their shape (`CIRCLES_4`, `MOON_5`,
  `CLOCK_6`, `BOX_CHECK`, `SEVERITY`, `MEDIA`, `CIRCLED_DIGITS`, `PIE_5`, `ARROWS_5`,
  `BRAILLE_SPINNER`…), index 0 being the initial state; every set has a single width, and the
  sets of ambiguous width say so, both checked by the tests.

## [0.1.97] - 2026-11-29

## [0.1.96] - 2026-11-29

## [0.1.95] - 2026-11-29

## [0.1.94] - 2026-11-29

### Added

- `graphemes(text)` and `Grapheme` (`tilefab-core`): the grapheme clusters of a text with
  their byte offsets and widths, segmented exactly as `Buffer::set_string` and `wrap` do.
- `EditorConfig::auto_history` and `LineEditor::add_history` (`tilefab-input`): turn off the
  recording of every submitted line, and record the chosen ones, hints and history file
  included.
- `Text::from_ansi` and `Line::from_ansi` (`tilefab-core`): text styled with SGR sequences
  (attributes, 16, 256 and true colors) turned into styled spans; every other escape sequence,
  control character and bidi control is removed with its payload.
- `Terminal::insert_rows`, `pending_rows`, `pending_room` and `take_dropped_rows`
  (`tilefab-term`): hand rows over without ever dropping one, as many as there is room for,
  and count the rows the limits dropped.
- `Terminal::clear_screen` (`tilefab-term`): a queued clear of the visible screen, applied by
  the next `draw` after the pending rows, with the inline viewport moved to the top row.
- `widget-demo`: a `clear` command.
- `widget-demo --version`: the version and, in a build from a clone of the repository, the
  commit it was built from (`0.2.0+12.g8d0ce0c`).
- `Session` (new crate `tilefab-session`, feature `tokio` of `tilefab`): a readline-style
  prompt session. An owner thread draws the terminal and runs the line editor, a keyboard
  thread reads input; cloneable `SessionWriter`s print above the prompt from any thread or
  task (atomic writes, backpressure instead of loss, SGR-only filtering, stderr after the
  close); `next_event` is a cancel-safe `SessionEvent` stream; `finish` drains and restores.
  Feature `signals`: SIGTERM and SIGHUP as `SessionEvent::Terminated`, with a forced exit on a
  later SIGTERM (`SecondSignal`). Feature `testing`: `SessionWriter::capture` and
  `Session::open_simulated`. A `session` example and `tools/check_session.py`.
- `Session`: after a failure, the output not yet drawn and the `finish` message go to the
  after-close destination (stderr by default) instead of being dropped.
  `SimulatedTerminal::fail_writes` makes every write fail, for tests of that case.
- `Session` (`signals`): after `finish`, SIGTERM and SIGHUP end the process at once with their
  exit code, instead of being ignored for the rest of the process.
- `Session::size` and `SessionWriter::terminal_size`: the terminal size, from the start and
  updated before `SessionEvent::Resized`; `SessionWriter::capture_with_size` for tests.
- Ctrl+L clears the screen: `EditorCommand::ClearScreen` in the default keymap gives
  `EditorEvent::ClearScreen`, which the session turns into a clear of the screen;
  widget-demo too.

- Status rows in a session: `Session::set_status` and `StatusRow` (`Line`, or `Widget` for a
  `LineWidget` with the `widget` feature) between the output and the prompt, at most half the
  screen (`+n more` beyond), redrawn every `SessionOptions::status_tick`;
  `Session::print_and_set_status` prints a last line and changes the rows in one frame. The
  `session` example's `task` command and a `status` scenario in `tools/check_session.py`.
- `SessionOptions::completer` and `SessionOptions::hinter` (a session's editor can complete,
  and its hints be replaced or turned off), `Session::take_history_error` (history file
  write errors after the load); `LineEditor::without_hinter`; `Box<dyn Completer>` and
  `Box<dyn Hinter>` implement their traits.
- `is_unsafe_format` and `is_forbidden` (`tilefab-core`): the characters tilefab never shows.

### Changed

- Bidi controls (embeddings, overrides, isolates, marks) and the line and paragraph
  separators are filtered on every path to the screen, like control characters: cells and
  `set_string` skip them (columns unchanged), the line widget's log drops them and its entries
  refuse them, the line editor ignores them when typed, pasted or completed, the history
  refuses them and skips them when loading a file; `Text::from_ansi` and pastes read the
  separators as line breaks.

- Ctrl+C abandons the line, readline-style: `EditorEvent::Interrupt { abandoned }` and
  `SessionEvent::Interrupted { abandoned }` carry the text that was on the line, which is
  cleared (`EditorConfig::interrupt_clears_line`, default true) and never recorded in the
  history; the session prints it above with `^C`.

- `EditorConfig::tab_accepts_hint`: Tab accepts the next word of the hint, like Alt+F,
  instead of the whole hint, so that a line recalled from the history can be taken word by
  word; → still accepts all of it.

## [0.1.0] - 2026-11-28

First release. The changes made before it, while nothing was published, are in the git history.

### Added

- `tilefab`: the crate to depend on, a façade over the `tilefab-*` layers. Features `widget`
  and `input` (on by default) and `testing` (a test backend, for dev-dependencies). Re-exports
  `crossterm`, a public dependency, as `tilefab::crossterm`.
- Terminal setup in one call: `init_inline(height)`, `init_fullscreen()` and
  `init_with_options(options)` check that stdin and stdout are terminals, install a panic hook
  that restores the terminal, and return a `DefaultTerminal` that restores it when dropped.
- Terminal layer (`tilefab-term`): crossterm backend, double-buffered `Terminal`, fullscreen
  and inline viewports. The inline viewport, anchored at the bottom of the screen, can change
  its height at every frame; `insert_line` and `insert_lines` print wrapped lines above it,
  which reach the terminal history (`ScrollMode::Screen`, `Region`, `Fallback`). Each frame
  is a single synchronized write of the changed cells. `poll_key` and `is_ctrl_c` for simple
  keyboard loops.
- Common base (`tilefab-core`): cells, buffer, styles, geometry and `Layout`, styled text
  (`Span`, `Line`, `Text`), line wrapping (`wrap`), and the `Widget` and `StatefulWidget`
  traits.
- Line widget (`tilefab-widget`, feature `widget`): `LineWidget`, one row described by a short
  composition (`"N B0 I B0 P"`: name, barrier, progress bar, percentage) with names, symbols,
  keywords, date and time, values, a log text and progress illustrations in eleven looks, laid
  out again at every draw to fit the width. Built with `LineWidget::builder(…)…build()`,
  updated by setters that report invalid calls and keep the previous value. Drawing does not
  allocate.
- Line editor (`tilefab-input`, feature `input`): `LineEditor`, a readline-style prompt drawn as
  a widget, with keymap, kill ring, undo and redo, history file, hints, completion,
  bracketed paste and horizontal scrolling.
- Documentation: a quickstart and a guide, shown on docs.rs as the `tilefab::quickstart` and
  `tilefab::guide` modules; their examples are compiled and run as doctests.
- `widget-demo`: a demo application, `cargo install widget-demo`.

[Unreleased]: https://github.com/tilefab/tilefab/compare/v0.1.99...HEAD
[0.1.99]: https://github.com/tilefab/tilefab/compare/v0.1.98...v0.1.99
[0.1.98]: https://github.com/tilefab/tilefab/compare/v0.1.97...v0.1.98
[0.1.97]: https://github.com/tilefab/tilefab/compare/v0.1.96...v0.1.97
[0.1.96]: https://github.com/tilefab/tilefab/compare/v0.1.95...v0.1.96
[0.1.95]: https://github.com/tilefab/tilefab/compare/v0.1.94...v0.1.95
[0.1.94]: https://github.com/tilefab/tilefab/compare/v0.1.0...v0.1.94
[0.1.0]: https://github.com/tilefab/tilefab/releases/tag/v0.1.0
