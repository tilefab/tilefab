# tilefab

A small terminal UI library for Rust, built on [crossterm](https://crates.io/crates/crossterm),
for programs that show **live status below their output**: progress bars, a status line or a
prompt stay at the bottom of the terminal, while log lines scroll above them and remain in the
terminal history. No alternate screen, no flicker.

```text
[INFO] 0% downloaded
[INFO] 10% downloaded
[INFO] 20% downloaded
download ████████████░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░  28%
```

## Example

```sh
cargo add tilefab
```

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

`init_inline` sets the terminal up and restores it on drop, `insert_line` prints above the
viewport, `draw` writes the frame. The string `"N B0 I B0 P"` is the composition of the row,
one token per component: `N` a name, `B0` the barrier (separator) number 0, `I` the
illustration of the progress (a bar), `P` the percentage. The guide lists every token. The [quickstart](https://github.com/tilefab/tilefab/blob/main/crates/tilefab/QUICKSTART.md)
explains each line.

## Features

- **Inline viewport** whose height can change at every frame, anchored at the bottom of the
  screen; printed lines are wrapped, never cut, and reach the terminal history.
- **One write per frame**: the printed lines, the new height and the redraw go out in a single
  synchronized update, with only the cells that changed.
- **`LineWidget`**: a status row described by a short composition (`"N B0 I B0 P"`: name, bar,
  percentage), laid out again at every frame to fit the terminal width.
- **`LineEditor`**: a readline-style prompt with history, hints and completion.
- **`Session`** (feature `tokio`): the whole prompt program ready-made: a writer that any
  thread or task uses to print above the prompt, without losing a line, and the user's input
  as events to `await`, status rows above the prompt, Tab completion; termination signals
  restore the terminal (feature `signals`).
- **Safe output**: `Text::from_ansi` keeps the SGR colors of a text and removes every other
  escape sequence, control character and bidi control, and the *hidden* attribute.
- Fullscreen mode too, a test backend, and no `unsafe` code.

## Compared to other crates

- **indicatif** draws progress bars and prints lines above them. tilefab draws any widget in
  the viewport (several rows, a status line, a prompt), changes its height at every frame, and
  sends the printed lines and the redraw in one synchronized write.
- **ratatui** is a complete widget toolkit, built mainly for fullscreen applications; the
  height of its inline viewport is chosen when the terminal is created. tilefab has few
  widgets, and an inline viewport whose height follows the content at every frame.
- **rustyline** and **reedline** are line readers: a call reads one line. tilefab's
  `LineEditor` is a widget, fed key by key by the application's own event loop, and drawn in
  the same frame as the progress bars and the status rows. For a program that only needs a
  prompt with output printed above it from other tasks, `Session` gives that loop
  ready-made, with awaitable events.

tilefab fits a command-line program with live status below its output; for a fullscreen
application with tables, lists and charts, ratatui is the better choice.

## Documentation

- [Quickstart](https://github.com/tilefab/tilefab/blob/main/crates/tilefab/QUICKSTART.md): a first program, step by step.
- [Guide](https://github.com/tilefab/tilefab/blob/main/crates/tilefab/GUIDE.md): every feature, with examples: several rows,
  keyboard and threads, the prompt, the prompt session with tokio, logs from `tracing`, running
  in a pipe, tests.
- The API reference, on docs.rs.
- The repository's [`tilefab-demo`](https://github.com/tilefab/tilefab/blob/main/apps/tilefab-demo/README.md) application, a
  complete program built on tilefab.

## Cargo features

| Feature | Default | Adds |
|---|---|---|
| `widget` | on | `LineWidget` |
| `input` | on | `LineEditor` |
| `tokio` | off | `Session`, the prompt session (implies `input`; only `tokio::sync`, no runtime) |
| `signals` | off | termination signals reported by the session (implies `tokio`) |
| `testing` | off | a test backend and, with `tokio`, a simulated session, for dev-dependencies |

`tilefab` re-exports crossterm as `tilefab::crossterm`: use it for key events rather than a
separate dependency, so that both versions match. The `tilefab-*` crates are its internal
layers: depend on `tilefab` only.

Minimum supported Rust version: 1.88. Tested on Linux and macOS terminals; on Windows, it is
built and tested in CI but not tried in a real terminal yet.

## License

Licensed under either of [MIT](https://github.com/tilefab/tilefab/blob/main/LICENSE-MIT) or [Apache-2.0](https://github.com/tilefab/tilefab/blob/main/LICENSE-APACHE), at your option.
