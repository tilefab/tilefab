# tilefab-quickstart

The smallest program built with the [tilefab](https://crates.io/crates/tilefab) TUI library: a
progress bar in a one-row **inline viewport** at the bottom of the terminal, and log lines printed
above it, which stay in the terminal history.

```text
[INFO] 0% downloaded
[INFO] 10% downloaded
[INFO] 20% downloaded
download ███████████░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░  21%
```

It is the program that the
[quickstart](https://github.com/tilefab/tilefab/blob/main/crates/tilefab/QUICKSTART.md) explains
step by step: read it there, then copy it into a project of your own (`tilefab = "0.1"`).

## Install and run

```sh
cargo install tilefab-quickstart
tilefab-quickstart
```

Or from a clone of the repository: `cargo run -p tilefab-quickstart`. Press `q` or Ctrl+C to
quit early.

## The program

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

## License

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
