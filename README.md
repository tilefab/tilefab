# tilefab

A terminal UI library for Rust, built on [crossterm](https://crates.io/crates/crossterm), for
programs that show **live status below their output**: progress bars, status rows, and a prompt
stay at the bottom of the terminal while log lines scroll above them and remain in the terminal
history. No alternate screen, no flicker, no `unsafe`.

```text
> start beta
[INFO] task "alpha" started (duration 6.3 s)
[INFO] task "beta" started (duration 5.5 s)
alpha [05.123] 🟠 ███████████████░░░░░░░░░░░░░░░░░░░░░░░░░░  36% compiling
beta  [05.123] 🟠 ██████████████████░░░░░░░░░░░░░░░░░░░░░░░  42% compiling

> start gam█
```

## Why tilefab?

The standard options for terminal UI in Rust each cover part of the picture:

- **indicatif** draws progress bars and prints lines above them. tilefab draws any widget in
  the viewport (several rows, a status line, a prompt), changes its height at every frame, and
  sends the printed lines and the redraw in one synchronized write.
- **ratatui** is a complete widget toolkit, primarily for fullscreen applications; its inline
  viewport height is fixed at creation. tilefab keeps few widgets and an inline viewport whose
  height follows the content at every frame.
- **rustyline** / **reedline** are line readers: a call blocks until the user submits.
  tilefab's `LineEditor` is a widget, fed key by key inside the application's own event loop,
  and drawn in the same frame as the progress bars and the status rows. `Session` gives that
  loop ready-made.

tilefab fits a command-line program with live status below its output. For a fullscreen
application with tables, lists and charts, ratatui is the right tool.

## Getting started

```sh
cargo add tilefab
```

A complete program — a progress bar at the bottom of the terminal, log lines printed above it:

```rust,no_run
use std::time::Duration;

use tilefab::crossterm::event::KeyCode;
use tilefab::{Entry, LineWidget, is_ctrl_c, poll_key};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Set the terminal up: a viewport of one row at the bottom of the screen.
    let mut terminal = tilefab::init_inline(1)?;

    // 2. The row: a name, a space, a progress bar using the free columns, a space, a percentage.
    let mut bar = LineWidget::builder("N B0 I B0 P")
        .names([Entry::new("download")])
        .barriers([Entry::new(" ")])
        .build()?;

    for percent in 0..=100 {
        // 3. A log line every 10 %: printed above the viewport, it stays in the history.
        if percent % 10 == 0 {
            terminal.insert_line(format!("[INFO] {percent}% downloaded"));
        }

        // 4. Draw a frame: the queued log lines, then the viewport.
        bar.set_progress(f64::from(percent))?;
        terminal.draw(|frame| frame.render_widget(&bar, frame.area()))?;

        // 5. Wait a little, and quit early on `q` or Ctrl+C.
        if let Some(key) = poll_key(Duration::from_millis(50))?
            && (key.code == KeyCode::Char('q') || is_ctrl_c(&key))
        {
            break;
        }
    }

    // 6. When `terminal` is dropped, the viewport is cleared and the terminal restored.
    Ok(())
}
```

From a clone of this repository, it runs with `cargo run -p tilefab-quickstart`.

## Features

### Inline viewport

An inline viewport is anchored at the bottom of the terminal and can change height at every
frame. Printed lines are wrapped, never cut, and reach the terminal history. One synchronized
write per frame updates only the cells that changed.

### LineWidget — status rows with a composition DSL

`LineWidget` describes a row with a short **composition**: space-separated tokens in display
order. The row re-lays itself at every frame to fit the terminal width.

| Token | What it draws |
|---|---|
| `N` | a name from the `names` list |
| `S` | a symbol (single character, 1 or 2 columns wide) |
| `B0` | barrier (separator) number 0, any text |
| `I` / `I20` | a progress bar — elastic or fixed at 20 columns |
| `P` | progress as a number and `%` |
| `K` | a keyword from the `keywords` list, padded to the longest |
| `L` / `L40` | free text — elastic or fixed |
| `V` | a value with a unit and an optional total: `12.5MB/40.0GB` |
| `T1` | time — `T0` HH:MM:SS.SSS, `T3` HH:MM:SS, `T5` MM:SS, … |
| `D0` | date — YYYY-MM-DD, YY-MM-DD, MM-DD |

Eleven **bar looks** (`I20L` = line `━─`, `I20D` = dots `●·`, `I20O` = circles `●○`, `I20A` =
ASCII `#-`, …) and a **paint** mini-language (`.G/K+` = green fill on a dark-gray track,
`.W+:B*` = bright white bold on blue) let each row tell its own visual story without extra
code.

**Ready-made symbol sets** (`symbols::CIRCLES_4`, `MOON_5`, `BRAILLE_SPINNER`, `HOURGLASS`,
`MEDIA`, `SEVERITY`, …) always have entries of the same column width, so the row never shifts
when the state changes:

```rust
use tilefab::{Entry, LineWidget, symbols};

// 🔴 waiting · 🟠 running · 🟡 almost done · 🟢 done
let row = LineWidget::builder("S B0 N12 B0 I B0 P B0 L")
    .symbols(symbols::CIRCLES_4.map(Entry::new))
    .barriers([Entry::new(" ")])
    .names([Entry::new("build")])
    .build()?;
```

### LineEditor — a readline-style prompt widget

`LineEditor` (feature `input`, on by default) edits one line in the terminal as a widget drawn
in the same frame as the rest:

- **Emacs key bindings** (Ctrl+A/E, Alt+F/B, Ctrl+W/K/Y, …) with a **kill ring** and **undo**
- **History** (in memory or in a file) with Ctrl+P/N navigation
- **Hints** shown dim — the rest of a matching history entry, or a custom `Hinter`
- **Tab completion** with a pop-up menu below the prompt
- **Custom keymap** — rebind any key to any `EditorCommand`
- **Masked input** (`Mask::Char('*')` or `Mask::Hidden`) for passwords and tokens — no hint,
  no completion, never reaches the history or the kill ring

### Session — the full prompt program, ready-made

With the `tokio` feature, `Session` packages the whole terminal loop:

```rust,no_run
use tilefab::{Line, Session, SessionEvent, SessionOptions};

let prompt = Line::from_ansi("\x1b[1;32m>\x1b[0m ");
let Some(mut session) = Session::open(SessionOptions::new(prompt))? else {
    return Ok(()); // not a terminal: stdin or stdout redirected
};
let mut out = session.writer(); // Clone + Send + Sync

loop {
    match session.next_event().await? {
        SessionEvent::Line(line) => { /* handle the command */ }
        SessionEvent::Interrupted { abandoned } if abandoned.is_empty() => break,
        SessionEvent::Eof => break,
        _ => {}
    }
}
session.finish(Some("bye")).await
```

**Three cloneable handles** let any thread or task reach the session without owning it:

| Handle | What it does |
|---|---|
| `SessionWriter` | `io::Write + Clone + Send + Sync` — prints above the prompt; each write arrives in one piece, nothing is ever lost |
| `SessionStatus` | pushes live `StatusRow`s (text lines or `LineWidget`s) between the output and the prompt; updates never wait |
| `SessionControl` | changes the prompt text, completer, hinter, history and screen from any thread or task |

**Reading a secret.** `session.ask_secret(prompt, Mask::Char('*'))` redirects the next
submitted line as `SessionEvent::Secret` (its `Debug` output is `Secret(<redacted>)`; read it
with `.expose()`). The echo prints the prompt alone; the line the user was typing before comes
back afterwards.

**Non-blocking writes.** `writer.try_write(…)` returns `WouldBlock` instead of waiting when
the terminal is too slow — a producer that must never be slowed down by its view can decide
what to drop.

**Termination signals.** With the `signals` feature, SIGTERM and SIGHUP arrive as
`SessionEvent::Terminated { signal }` instead of killing the process in raw mode.

### Safe output

`Text::from_ansi` keeps the SGR colors of a string and strips every other escape sequence,
control character, bidi control, and the *hidden* attribute. The same rules apply everywhere:
cells, widgets, the line editor, its history, and the writer.

### Fullscreen mode

`init_fullscreen()` switches to the alternate screen. The viewport covers the whole terminal
window and follows its size; on exit the original screen is restored unchanged.

### Testing

Widgets draw into a `Buffer` without any terminal, so unit tests check their text directly.
The `testing` feature adds a fixed-size backend for integration tests and, with `tokio`,
`Session::open_simulated` to run a full session on an emulated terminal: push key events, read
the screen, check printed lines.

### Pipe detection

`init_inline` returns `io::ErrorKind::Unsupported` when stdin or stdout is redirected.
`Session::open` returns `Ok(None)` in the same case. Fall back to plain lines for scripts.

## Cargo features

| Feature | Default | Adds |
|---|---|---|
| `widget` | on | `LineWidget` |
| `input` | on | `LineEditor` |
| `tokio` | off | `Session` (uses `tokio::sync` only — no runtime requirement) |
| `signals` | off | termination signals as `SessionEvent::Terminated` (implies `tokio`) |
| `testing` | off | test backend and simulated session (dev-dependencies only) |

`tilefab` re-exports crossterm as `tilefab::crossterm` — use it for key events rather than a
separate dependency so that both versions always match.

Minimum supported Rust version: **1.88**. Tested on Linux and macOS; built and tested in CI on
Windows, but not yet tried in a real Windows terminal.

## Documentation

| Document | For |
|---|---|
| [QUICKSTART.md](crates/tilefab/QUICKSTART.md) | a first program, explained step by step |
| [GUIDE.md](crates/tilefab/GUIDE.md) | every feature, with examples: several rows, keyboard and threads, the prompt, `Session` with tokio, logs from `tracing`, running in a pipe, fullscreen, tests, known limits |
| [crates/tilefab/README.md](crates/tilefab/README.md) | the crate page: features and Cargo features |
| `cargo doc --open -p tilefab` | the API reference |
| [CONTRIBUTING.md](CONTRIBUTING.md) | the architecture, and how to build and check the project |

## In this repository

| Path | Contents |
|---|---|
| `crates/tilefab` | the library: the crate to depend on |
| `crates/tilefab-core`, `-term`, `-widget`, `-input` | its internal layers, re-exported by `tilefab` |
| `crates/tilefab/examples` | `inline` (a viewport that grows and shrinks) and `fullscreen`: `cargo run --example inline` |
| `apps/tilefab-quickstart` | the quickstart program above |
| `apps/tilefab-demo` | a complete demo: tasks drawn with line widgets above a prompt, see its [README](apps/tilefab-demo/README.md) |
| `tools`, `fuzz` | end-to-end checks in a pseudo-terminal, video analysis, fuzzing: see [CONTRIBUTING.md](CONTRIBUTING.md) |

## The demo

```sh
cargo run
```

`cargo run` starts `tilefab-demo`. Type `start build` to run a simulated task, `help` for the
other commands, `quit` or Ctrl+C to leave. Its [README](apps/tilefab-demo/README.md) describes
the commands, the line compositions and the editing keys.

## Security

To report a vulnerability privately, see [SECURITY.md](SECURITY.md).

## License

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
