# Changelog

All notable changes to the published crates (`tilefab`, its `tilefab-*` layers, `tilefab-demo`
and `tilefab-quickstart`) are listed here. Each crate has its own version, whose patch number goes up at
each commit that changes it: the entries name their crate, and a dated section lists the
versions published. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and the project follows [Semantic Versioning](https://semver.org/) (in `0.x`, a minor version may
break the API).

## [Unreleased]

## [tilefab 0.1.6] - 2026-12-23

`tilefab-term` 0.1.6 and `tilefab` 0.1.6. The other crates are unchanged.

### Added

- `tilefab-term`: `ClearType::UntilNewLine`, the erase from the cursor to the end of its line
  (`ESC[K`).

### Fixed

- `tilefab-term`: the blank end of a row is erased (`ESC[K`) instead of written over with
  spaces. A line inserted above the viewport where a longer viewport row stood
  (`ScrollMode::Screen`) used to end with spaces, which terminals keep as content: they showed
  up in a copy and paste and stayed in the scrollback. The same goes for the frames of the
  viewport and of the fullscreen mode. A blank with a style (a background color, an
  inversion…) is still written, and the erase comes at the default style.
- `tilefab`: requires `tilefab-term` 0.1.6, for the fix above.
- `tilefab-term` (`testing` feature): `Sim` tells an erased cell from a printed space, like a
  terminal: `Sim::screen_lines` and the scrollback keep the spaces printed at the end of a
  line, and the simulator handles `ESC[K`.

## [tilefab 0.1.5] - 2026-12-11

`tilefab-input` 0.1.6, `tilefab-session` 0.1.8 and `tilefab` 0.1.5. The other crates are
unchanged.

### Added

- `tilefab-session`: reading a secret (a password, a token) on the prompt line.
  `SessionControl::ask_secret(prompt, mask)` (and `Session::ask_secret`) reads the next line
  masked; the answer is `SessionEvent::Secret`, whose `Secret` value hides its text in `Debug`
  (`expose`, `into_string`), or `SessionEvent::SecretCancelled` on Ctrl+C, Ctrl+D on an empty
  secret, or `SessionControl::cancel_secret`. The echo prints the prompt alone; the line the
  user was typing before comes back afterwards. `Secret` is re-exported by `tilefab`.
- `tilefab-input`: `LineEditor::set_mask` and `Mask` (`Char`, `Hidden`): a secret line is
  drawn masked, gets no hint nor completion, reaches neither the history, nor the kill ring,
  nor the undo stack, and is left out of the `Debug` output; Ctrl+C always clears it without
  handing its text over. Re-exported by `tilefab`.

## [tilefab 0.1.4] - 2026-12-09

`tilefab-input` 0.1.5, `tilefab-session` 0.1.7 and `tilefab` 0.1.4. The other crates are
unchanged.

### Added

- `tilefab-session`: styled lines are printed as they are, without an ANSI round trip.
  `SessionWriter::write_lines`, `SessionStatus::print_lines_and_set` and
  `Session::print_lines_and_set_status` take `Line<'static>` values: each one is exactly one
  line (a `\n` inside a span does not start a new one), in order with every other writer, in
  the same output budget (the bytes of its text plus one; styles count nothing). A partial line
  of the writer is printed first.
- `tilefab-session`: `SessionControl`, a cloneable handle (`Session::control`) that controls
  the prompt line from any thread or task: `set_prompt`, `set_completer`, `set_hinter`,
  `add_history`, `clear_screen` and `is_open`. Its changes are queued in order with the keys
  and the output, and never wait; from the start of `finish`, they do nothing.
  `Session::set_completer` and `Session::set_hinter` are shortcuts. Re-exported by `tilefab`.
- `tilefab-input`: `LineEditor::set_completer` and `LineEditor::set_hinter` replace the
  completer and the hinter of an editor in use. An open completion menu keeps its candidates;
  the hint is computed again.
- `tilefab-session`: `SessionWriter::try_write` and `SessionWriter::try_write_lines` return an
  `io::ErrorKind::WouldBlock` error, and write nothing, where `write` would wait for the
  terminal: a producer that must never be slowed down by its view decides what to drop.

### Fixed

- `tilefab-session`: the writes after the close (stderr) leave out the characters tilefab
  never shows (`is_forbidden`), as the screen does, whatever the path they came by.
- `tilefab-input`: `LineEditor::with_hinter` invalidates the hint computed for the current
  line, as `without_hinter` does.

## [tilefab 0.1.3] - 2026-12-07

`tilefab-core` 0.1.4, `tilefab-term` 0.1.5, `tilefab-input` 0.1.4, `tilefab-session` 0.1.6,
`tilefab` 0.1.3 and `tilefab-demo` 0.1.3. `tilefab-widget` and `tilefab-quickstart` are
unchanged (0.1.1).

### Security

- `tilefab-core`: `Text::from_ansi` and `Line::from_ansi` ignore SGR `8` (*hidden*,
  *concealed*). Terminals keep concealed text and copy it with a selection: hostile input could
  show `ls` while the user copied `curl …|sh; ls`. `Modifier::HIDDEN` stays available in a
  `Style` set by the application.
- `tilefab-session`: a `SessionWriter` no longer holds an unbounded partial line, nor queues an
  unbounded `write` at once. A line is cut after 64 KiB without `\n` (never inside a UTF-8
  character, nor inside an escape sequence started in its last 4 KiB), and the lines of a
  `write` call larger than `output_budget` (64 KiB at least) are queued in parts of at most
  that size, so the other threads never have more than the budget plus one part waiting.
  Output relayed from a program that writes no line break (a progress bar redrawn with `\r`,
  binary data) used to grow without bound.

### Fixed

- `tilefab-demo`: a relative `HOME` no longer puts the history file under the current
  directory (`HOME=tmp` gave `./tmp/.local/state/tilefab/history`, a different file from one
  directory to the next): like `XDG_STATE_HOME` and `LOCALAPPDATA`, it is used only when it
  is an absolute path, and the demo runs without a history file otherwise.
- `tilefab-input`: when the history file is compacted, the lines another instance wrote since
  the load are read again from the start of a line. If another instance rewrote the file
  meanwhile (recognized by its identity on Unix, by a shorter length elsewhere), its new file is
  read instead of from the old length. Before, a fragment of a line could become an entry.
- `tilefab-term`, `tilefab-session`, `tilefab-demo`: output queued while the terminal gets
  narrower is no longer cut. Rows were wrapped at the width of the last frame, and the next
  frame, at the new width, cut their ends: a line of 160 columns queued during a resize from 80
  to 30 columns kept 60 of them. `insert_lines` and `insert_rows` wrap at the new
  `Terminal::wrap_width()`, the width of the last frame or the terminal's current width when it
  is narrower, and so does the session's output. Applications that call `insert_rows` or
  `insert_before` should wrap at `wrap_width()` instead of `area().width`.

### Added

- `tilefab-term`: `Terminal::wrap_width()`, the width to wrap text at before queuing it above
  the viewport.

### Changed

- `tilefab-input`: a paste, a value set with `set_value` and a hint are filtered only up to
  the room left on the line (`max_len`, 4 KiB by default). The whole text used to be filtered
  and copied first, then cut: a paste of hundreds of megabytes took as much memory again and
  as much time to keep a few kilobytes.
- `tilefab-core`: `Buffer::pos_of` panics with a clear message (`index … outside the buffer`)
  when the index is not that of a cell, as `index_of`, `get` and `get_mut` do for coordinates,
  and documents it. It used to divide by zero in a buffer without columns, and to return
  coordinates outside the buffer (or overflow) for an index past its last cell.
- `tilefab-session` and `tilefab` require `tilefab-term` 0.1.5 at least (for
  `Terminal::wrap_width`): a lockfile holding an older `tilefab-term` is updated with them.
- `tilefab-session`: output waiting for room on screen is kept once, as lines, and wrapped only
  when the terminal has room for it. It used to be kept twice, as lines and as wrapped rows,
  from the moment it was queued.

## [tilefab-term 0.1.2] - 2026-12-03

### Fixed

- `tilefab-term`: an inline viewport no longer overwrites log lines while the terminal is being
  resized. xterm.js (VS Code) resizes its screen, moving the content, before the program learns
  the new size; frames drawn meanwhile with absolute rows landed on the lines above the
  viewport. The inline viewport now moves the cursor vertically relative to its real row
  (`ESC[nA`, `ESC[nB`), so the writes follow the content. `ScrollMode::Region`, which relies on
  a scroll region set in absolute rows, keeps this limitation.

## [0.1.1] - 2026-12-03

Every crate at 0.1.1: `tilefab-core`, `tilefab-term`, `tilefab-widget`, `tilefab-input`,
`tilefab-session`, `tilefab`, `tilefab-demo` and `tilefab-quickstart`.

### Changed

- Every crate is licensed under either of MIT or Apache-2.0, at the user's option, instead of
  MIT only (`LICENSE-MIT` and `LICENSE-APACHE`). Version 0.1.0 stays under MIT.

## [0.1.0] - 2026-12-03

First publication on crates.io, every crate at 0.1.0: `tilefab-core`, `tilefab-term`,
`tilefab-widget`, `tilefab-input`, `tilefab-session`, `tilefab`, `tilefab-demo` and
`tilefab-quickstart`. The changes made before it, while nothing was published, are in the git
history.

### Added

- `tilefab`: the crate to depend on, a façade over the `tilefab-*` layers. Features `widget`
  and `input` (on by default), `tokio` (the prompt session), `signals` (SIGTERM and SIGHUP in
  a session) and `testing` (test backends and captures, for dev-dependencies). Re-exports
  `crossterm`, a public dependency, as `tilefab::crossterm`.
- Terminal setup in one call: `init_inline(height)`, `init_fullscreen()` and
  `init_with_options(options)` check that stdin and stdout are terminals, install a panic hook
  that restores the terminal, and return a `DefaultTerminal` that restores it when dropped.
- Terminal layer (`tilefab-term`): crossterm backend, double-buffered `Terminal`, fullscreen
  and inline viewports. The inline viewport, anchored at the bottom of the screen, can change
  its height at every frame; `insert_line`, `insert_lines` and `insert_rows` print lines above
  it, which reach the terminal history (`ScrollMode::Screen`, `Region`, `Fallback`), without
  dropping any (`pending_rows`, `pending_room`, `take_dropped_rows`). `clear_screen` queues a
  clear of the visible screen. Each frame is a single synchronized write of the changed cells.
  When the window grows, the lines printed above the viewport are never erased, even on
  terminals that pull lines back from the scrollback (xterm.js, Terminal.app, iTerm2).
  `poll_key` and `is_ctrl_c` for simple keyboard loops.
- Common base (`tilefab-core`): cells, buffer, styles, geometry and `Layout`, styled text
  (`Span`, `Line`, `Text`, and `Text::from_ansi` for text styled with SGR sequences), line
  wrapping (`wrap`), grapheme clusters (`graphemes`), and the `Widget` and `StatefulWidget`
  traits. Control characters, bidi controls and line and paragraph separators never reach the
  screen (`is_unsafe_format`, `is_forbidden`), on every path.
- Line widget (`tilefab-widget`, feature `widget`): `LineWidget`, one row described by a short
  composition (`"N B0 I B0 P"`: name, barrier, progress bar, percentage) with names, symbols,
  keywords, date and time, values, a log text and progress illustrations in eleven looks, laid
  out again at every draw to fit the width. Built with `LineWidget::builder(…)…build()`,
  updated by setters that report invalid calls and keep the previous value. Drawing does not
  allocate. The `symbols` module gives ready-made sets of symbols (`CIRCLES_4`, `MOON_5`,
  `BRAILLE_SPINNER`…).
- Line editor (`tilefab-input`, feature `input`): `LineEditor`, a readline-style prompt drawn as
  a widget, with keymap, kill ring, undo and redo, history file (`EditorConfig::auto_history`,
  `LineEditor::add_history`), hints, completion, bracketed paste and horizontal scrolling.
  Ctrl+C abandons the line (`EditorEvent::Interrupt { abandoned }`), Ctrl+L clears the screen,
  Tab accepts the next word of the hint (`EditorConfig::tab_accepts_hint`).
- Prompt session (`tilefab-session`, feature `tokio` of `tilefab`): `Session`, an owner thread
  that draws the terminal and runs the line editor, and a keyboard thread. Cloneable
  `SessionWriter`s print above the prompt from any thread or task (atomic writes, backpressure
  instead of loss, SGR-only filtering, stderr after the close); `next_event` is a cancel-safe
  `SessionEvent` stream; `finish` drains and restores. Status rows between the output and the
  prompt (`Session::set_status`, `StatusRow`, and `SessionStatus`, a `Clone + Send + Sync`
  handle from `Session::status()`), redrawn every `SessionOptions::status_tick`, with a
  completer and a hinter of one's own (`SessionOptions::completer`, `hinter`). Feature
  `signals`: SIGTERM and SIGHUP as `SessionEvent::Terminated`, with a forced exit on a later
  SIGTERM. Feature `testing`: `SessionWriter::capture`, `SessionStatus::capture` and
  `Session::open_simulated`.
- Documentation: a quickstart and a guide, shown on docs.rs as the `tilefab::quickstart` and
  `tilefab::guide` modules; their examples are compiled and run as doctests. Examples:
  `inline`, `fullscreen`, `session`, `panic_report`, `cell_alloc`.
- `tilefab-demo`: a demo application, `cargo install tilefab-demo`: simulated tasks drawn with
  line widgets above a prompt; `tilefab-demo --version` gives the version and, in a build from
  a clone of the repository, the commit it was built from.
- `tilefab-quickstart`: the program of the quickstart, `cargo install tilefab-quickstart`: a
  progress bar at the bottom of the terminal, log lines above it.

[Unreleased]: https://github.com/tilefab/tilefab/compare/tilefab-v0.1.6...HEAD
[tilefab 0.1.6]: https://github.com/tilefab/tilefab/compare/tilefab-v0.1.5...tilefab-v0.1.6
[tilefab 0.1.5]: https://github.com/tilefab/tilefab/compare/tilefab-v0.1.4...tilefab-v0.1.5
[tilefab 0.1.4]: https://github.com/tilefab/tilefab/compare/tilefab-v0.1.3...tilefab-v0.1.4
[tilefab 0.1.3]: https://github.com/tilefab/tilefab/compare/tilefab-v0.1.1...tilefab-v0.1.3
[tilefab-term 0.1.2]: https://github.com/tilefab/tilefab/compare/tilefab-term-v0.1.1...tilefab-term-v0.1.2
[0.1.1]: https://github.com/tilefab/tilefab/compare/tilefab-v0.1.0...tilefab-v0.1.1
[0.1.0]: https://github.com/tilefab/tilefab/releases/tag/tilefab-v0.1.0
