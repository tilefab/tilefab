# Guide

This guide covers everything an application needs from tilefab, one topic per section. Each
example compiles on its own (they are checked by `cargo test`). New to tilefab? Start with the
[quickstart](https://github.com/tilefab/tilefab/blob/main/crates/tilefab/QUICKSTART.md): a complete program in thirty lines.

- [How tilefab draws](#how-tilefab-draws)
- [Setting the terminal up](#setting-the-terminal-up)
- [Drawing a frame](#drawing-a-frame)
- [Printing above the viewport](#printing-above-the-viewport)
- [Several rows and a variable height](#several-rows-and-a-variable-height)
- [The line widget](#the-line-widget)
- [Writing your own widget](#writing-your-own-widget)
- [Keyboard input](#keyboard-input)
- [A real event loop: background work and threads](#a-real-event-loop-background-work-and-threads)
- [A prompt with the line editor](#a-prompt-with-the-line-editor)
- [A prompt session with tokio](#a-prompt-session-with-tokio)
- [Status rows from a background task](#status-rows-from-a-background-task)
- [Logs from `tracing`](#logs-from-tracing)
- [Running without a terminal](#running-without-a-terminal)
- [Fullscreen applications](#fullscreen-applications)
- [Testing](#testing)
- [Features, dependencies and versions](#features-dependencies-and-versions)
- [Known limits](#known-limits)

## How tilefab draws

An **inline viewport** is a band of rows at the bottom of the normal screen, which the program
redraws as often as it likes. Everything above it is ordinary terminal output: lines printed
there scroll up and stay in the terminal history, as if the program had used `println!`. The
classic use is a status area (progress bars, a prompt) below a stream of log lines.

Three rules follow from that design:

- **One owner.** While the viewport is active, only the `Terminal` writes to the screen. A
  `println!` or `eprintln!` from anywhere else would land in the middle of the viewport. Send
  the text to the code that owns the terminal, and print it with `insert_line`.
- **Nothing is written until `draw`.** `insert_line`, `insert_lines`, `insert_before` and
  `set_height` only queue a change. The next `draw` applies all of them, and redraws the
  viewport, in a single synchronized write: the terminal never shows a half-drawn frame.
- **Only what changed is sent.** `draw` compares the new frame with the previous one and
  writes the cells that differ. A frame that changes nothing writes nothing, so a loop can
  call `draw` many times per second.

At the bottom of the screen, the last row of the viewport stays in place while lines are
printed and the height grows: it is the natural place for a prompt. Shrinking keeps it in
place too, when lines printed in the same frame fill the freed rows (see
[Several rows and a variable height](#several-rows-and-a-variable-height)).

**Clearing the screen.** `clear_screen` queues a clear of the whole visible screen, for a
`clear` command: on the next `draw`, the lines queued before it are printed, then the screen
is erased and the viewport is drawn on the top row, all in one synchronized write. The
viewport then sits at the top and moves down as lines are printed above it, until it reaches
the bottom of the screen, where the usual rules apply again. The terminal history (the
scrollback) is not erased. An escape sequence written by hand could not do this: it would
never reach the terminal (see [Printing above the viewport](#printing-above-the-viewport)).

```rust
use std::io;

use tilefab::DefaultTerminal;

fn clear_command(terminal: &mut DefaultTerminal) -> io::Result<()> {
    terminal.clear_screen();
    terminal.draw(|_frame| { /* the prompt, as in every frame */ })
}
```

## Setting the terminal up

Three functions set everything up in one call, and return a `DefaultTerminal`:

| Function | Viewport |
|---|---|
| `tilefab::init_inline(height)` | `height` rows at the bottom of the normal screen |
| `tilefab::init_fullscreen()` | the alternate screen, all of it (see [Fullscreen applications](#fullscreen-applications)) |
| `tilefab::init_with_options(options)` | either, with the other `TerminalOptions` (the scroll mode) |

Each one:

1. checks that stdin and stdout are terminals, and returns an `io::ErrorKind::Unsupported` error
   otherwise (see [Running without a terminal](#running-without-a-terminal));
2. installs, once, a panic hook that restores the terminal before the panic report is printed;
3. switches the terminal to raw mode: keys arrive one by one, unechoed, and Ctrl+C is a key
   rather than a signal;
4. creates the terminal on a buffered stdout, and reserves the viewport rows.

A `DefaultTerminal` dereferences to `Terminal`: every method below is called on it directly.
When it is dropped, it clears the viewport and restores the terminal; the log lines stay
above, and the shell prompt comes back where the viewport was. To see an error of that last
write, call `finish` instead of letting it drop:

```rust,no_run
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut terminal = tilefab::init_inline(1)?;
    terminal.insert_line("hello");
    terminal.draw(|_frame| {})?;
    terminal.finish()?;
    Ok(())
}
```

**Panic hooks.** The hook installed by `init_*` runs before the hook that was there already.
To get a readable report from `color_eyre`, call `color_eyre::install()` first. A panic in a
background thread or a `tokio` task does not stop the program: it keeps running on a terminal
already restored. To make every panic end the process, call `tilefab::install_fatal_panic_hook()`
before `init_*`.

**The building blocks.** `init_*` gathers public pieces, which an application can also put
together itself, for instance to draw on stderr while stdout carries data:

```rust,no_run
use std::io::{self, BufWriter};

use tilefab::{Backend, Terminal, TerminalGuard, TerminalOptions, Viewport};

fn main() -> io::Result<()> {
    tilefab::install_panic_hook();
    // Raw mode, undone when the guard is dropped. Declared before the terminal, so that it
    // is dropped after it.
    let _guard = TerminalGuard::raw()?;
    let mut terminal = Terminal::with_options(
        Backend::new(BufWriter::new(io::stderr())),
        TerminalOptions::default().viewport(Viewport::Inline(1)),
    )?;
    terminal.insert_line("drawn on stderr");
    terminal.draw(|_frame| {})?;
    // Without `DefaultTerminal`, clearing the viewport is the application's job.
    terminal.clear()
}
```

Only one `TerminalGuard` (and so one `DefaultTerminal`) can be alive at a time: a second one
returns an `io::ErrorKind::AlreadyExists` error.

## Drawing a frame

`draw` takes a closure that receives a `Frame`. The frame covers the viewport:

| `Frame` method | Use |
|---|---|
| `area()` | the viewport rectangle, in screen coordinates |
| `render_widget(widget, area)` | draw a widget (a `LineWidget`, a `Line`, a `Span`, a `Text`…) in `area` |
| `buffer_mut()` | the cells themselves: `set_string`, `get_mut`… |
| `set_cursor_position(position)` | show the cursor there after the frame; without it, the cursor is hidden |

Text is built from `Span`s (a string and a `Style`), gathered in a `Line`. The `Stylize` trait
adds shortcuts such as `.bold()`, `.dim()` or `.fg(Color::Cyan)`:

```rust,no_run
use tilefab::{Color, DefaultTerminal, Line, Span, Style, Stylize};

fn draw_status(terminal: &mut DefaultTerminal, done: u32, total: u32) -> std::io::Result<()> {
    terminal.draw(|frame| {
        let status = Line::from(vec![
            Span::styled(format!("{done}/{total}"), Style::new().fg(Color::Green)),
            Span::raw(" files copied"),
        ])
        .bold();
        frame.render_widget(status, frame.area());
    })
}
```

## Printing above the viewport

`insert_line` queues one line, `insert_lines` several. They take anything that converts into
a `Line`: a `&str`, a `String`, a `Span`, or a `Line` of styled spans. Each line is wrapped at
the terminal width, on character boundaries (a wide character is never split), so that
nothing is cut.

```rust
use tilefab::{Color, DefaultTerminal, Line, Span, Style};

fn report(terminal: &mut DefaultTerminal, errors: &[String]) {
    terminal.insert_line(Line::from(vec![
        Span::styled("[ERROR] ", Style::new().fg(Color::Red)),
        Span::raw(format!("{} file(s) failed", errors.len())),
    ]));
    terminal.insert_lines(errors.iter().map(|error| format!("  - {error}")));
}
```

**Text with ANSI colors.** Escape sequences never reach the terminal through a `Line`: a
control character is drawn as nothing. Output already styled with SGR sequences (`ESC[1;32m`,
the colors of a logger or of another tool) is converted with `Text::from_ansi`, or
`Line::from_ansi` for a single line: the colors and attributes become styles, and everything
else (cursor moves, screen clears, OSC strings such as clipboard writes, bidi controls) is
removed, so text from an untrusted source is safe to print. The *hidden* attribute (`ESC[8m`)
is ignored as well: terminals still copy concealed text with a selection, so it could make a
user copy a command other than the one shown.

```rust
use tilefab::{Color, DefaultTerminal, Text};

fn print_tool_output(terminal: &mut DefaultTerminal, output: &str) {
    terminal.insert_lines(Text::from_ansi(output).lines);
}

fn main() {
    let text = Text::from_ansi("\x1b[31merror\x1b[0m: \x1b]52;c;aGk=\x07disk full\x1b[2J");
    assert_eq!(text.lines[0].spans[0].style.fg, Some(Color::Red));
    let shown: String = text.lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(shown, "error: disk full");
}
```

The lines are written by the next `draw`. At most `MAX_PENDING_LINES` (1,000) rows wait at
once: beyond that, the oldest are dropped, with a warning, and `take_dropped_rows()` counts
them. When the viewport fills the whole screen, there is no room above it: the lines wait, and
appear once the viewport shrinks or the window grows.

**Losing nothing.** An application whose output must never be dropped (a long report, logs
during a burst) keeps the rows in its own queue and hands them over with `insert_rows`, which
takes at most `pending_room()` of them and leaves the others in the queue. A `draw` with room
on screen writes all pending rows; when it had none, the rows wait in the queue, bounded as the
application chooses (by making its producers wait, for instance). Wrap the rows at
`wrap_width()`: the width of the last frame, or the terminal's current width when the screen
got narrower since (the next `draw` cuts every row to it). A row queued at a larger width is
wrapped again, never cut.

```rust
use std::collections::VecDeque;
use std::io;

use tilefab::{DefaultTerminal, Line, wrap};

fn print_report(terminal: &mut DefaultTerminal, report: &[String]) -> io::Result<()> {
    let mut queue = VecDeque::from(wrap::wrap_lines(
        report.iter().map(|line| Line::from(line.as_str())),
        terminal.wrap_width(),
    ));
    while !queue.is_empty() {
        terminal.insert_rows(&mut queue);
        let room = terminal.pending_room();
        terminal.draw(|_| {})?;
        if terminal.pending_room() <= room {
            break; // no room on screen: the rest waits in `queue` for a later frame
        }
    }
    Ok(())
}
```

For rows drawn by hand, `insert_before(height, render)` gives a buffer of `height` rows, as
wide as the screen, to fill. `tilefab::wrap::wrap_lines` cuts lines into rows the same way as
`insert_lines`, for an application that wants to count or keep them.

```rust
use tilefab::{DefaultTerminal, Style};

fn separator(terminal: &mut DefaultTerminal) {
    let width = usize::from(terminal.area().width);
    terminal.insert_before(1, |buf| {
        buf.set_string(0, 0, &"─".repeat(width), Style::new());
    });
}
```

## Several rows and a variable height

`set_height` changes the number of rows of the viewport; the next `draw` applies it. A
`Layout` splits the viewport into rows:

```rust
use tilefab::convert::saturating_u16;
use tilefab::{Constraint, DefaultTerminal, Layout, Line, LineWidget, Stylize};

/// One row per task, then a status row.
fn draw_tasks(
    terminal: &mut DefaultTerminal,
    tasks: &[LineWidget],
    status: &str,
) -> std::io::Result<()> {
    terminal.set_height(saturating_u16(tasks.len() + 1));
    terminal.draw(|frame| {
        let area = frame.area();
        let rows = Layout::vertical(vec![Constraint::Length(1); usize::from(area.height)])
            .split(area);
        let (status_row, task_rows) = rows.split_last().expect("at least one row");
        for (row, task) in task_rows.iter().zip(tasks) {
            frame.render_widget(task, *row);
        }
        frame.render_widget(Line::from(status).dim(), *status_row);
    })
}
```

The height is kept between 1 and the screen height. The viewport always sits just below the
lines printed last. At the bottom of the screen, growing scrolls the lines above it up, so its
last row stays in place.

**Shrink together with a log line.** A smaller viewport moves up to stay just below the printed
lines, and the rows it frees at the bottom are cleared. Lines printed in the same frame fill
those rows instead: with as many lines as freed rows, the last row of the viewport does not
move, and no blank row appears. The natural way is to print the line that explains the change
in the frame that makes it:

```rust
use tilefab::convert::saturating_u16;
use tilefab::{DefaultTerminal, LineWidget};

fn task_finished(terminal: &mut DefaultTerminal, tasks: &mut Vec<LineWidget>, index: usize) {
    tasks.remove(index);
    // Both changes are applied by the same `draw`: the line takes the freed row.
    terminal.insert_line(format!("[INFO] task {index} finished"));
    terminal.set_height(saturating_u16(tasks.len() + 1));
}
```

## The line widget

`LineWidget` draws one row from a short **composition**: tokens separated by one space, in
display order. The values come from lists given to the builder (`symbols`, `barriers`,
`keywords`, `names`, `units`), and from setters called while the program runs.

| Token | Component | Parameter |
|---|---|---|
| `S` | a symbol of the `symbols` list (one character, 1 or 2 columns) | `S3`: always the fourth; `S`: chosen by `set_symbol` |
| `B` | a barrier of the `barriers` list: any text, typically a separator | index, required: `B0` |
| `D` | date: `D0` `YYYY-MM-DD`, `D1` `YY-MM-DD`, `D2` `MM-DD` | format, required |
| `T` | time: `T0` `HH:MM:SS.SSS`, `T1` `MM:SS.SSS`, `T2` `SS.SSS`, `T3` `HH:MM:SS`, `T4` `HH:MM`, `T5` `MM:SS` | format, required |
| `P` | progress as a number and `%`, rounded down | width 3 to 9 (`P3` by default; decimals from `P5`) |
| `K` | a keyword of the `keywords` list, padded to the longest | `K3`: fixed; `K`: chosen by `set_keyword` |
| `N` | a name of the `names` list | `N14`: fixed; `N`: chosen by `set_name` |
| `L` | free text, set by `set_log` | `L40`: 40 columns; `L`: takes the free columns |
| `V` | a value, with a unit (`U`) and a total (`/`): `12.5MB/40.0MB` | `V5U/`: width 1 to 999 (5 by default) |
| `I` | a bar showing the progress | `I20`: 20 columns; `I`: takes the free columns; then a look |

`D`, `T`, `P`, `K`, `L`, `V` and `I` appear at most once; `S`, `B` and `N` can be repeated.
The **looks** of `I` are one letter after it (`I20L`, `IL`): `B` bar `█░` (the default), `L` line
`━─`, `D` dots `●·`, `S` squares `■□`, `O` circles `●○`, `R` diamonds `◆◇`, `G` segments `▰▱`, `H`
shaded blocks `▓░`, `V` vertical bars `┃│`, `A` ASCII `#-`, `C` chevrons `>·`. Without a look,
`illustration` gives the two characters.

A **paint** changes the style of one component: `.`, then at least one of, in this order, a
text color, `:` and a background color, `*` for bold. Colors: `K` black, `R` red, `G` green, `Y`
yellow, `B` blue, `M` magenta, `C` cyan, `W` white, with `+` for the bright version (`K+` is dark
gray). `I` and `V` take a second paint after `/`, for the rest of the bar and for the units.
For instance `N.W+:B*` is a bright white bold name on blue, `I20L.G/K+` a green line on a dark
gray track. Without paints, the styles come from the entries (`Entry::styled`) and the
`*_style` methods of the builder.

The terminal decides how the colors look, and `X` and `X+` may look the same:

- **Bold text.** Many terminals show bold text in a normal color with the bright version
  (VS Code: `terminal.integrated.drawBoldTextInBrightColors`, on by default; iTerm2: *Brighten
  bold text*). `N.B*` and `N.B+*` then look the same, and so do `N.B` and `N.B+` when the name
  entry is already bold.
- **Minimum contrast.** On a light background, VS Code (`terminal.integrated.minimumContrastRatio`)
  and iTerm2 (*Minimum contrast*) darken pale colors: bright yellow becomes almost the normal
  yellow.

To get distinct colors in every terminal, use no bold on the component and prefer colors that
contrast with the background.

```rust
use tilefab::{BuildError, Color, Entry, LineWidget, Rank, Style, UpdateError};

/// `● build      ████████░░░░░░░░  48% compiling`
fn task_row(name: &str) -> Result<LineWidget, BuildError> {
    LineWidget::builder("S B0 N12 B0 I B0 P B0 L")
        .symbols([
            Entry::styled("●", Style::new().fg(Color::Yellow)),
            Entry::styled("✔", Style::new().fg(Color::Green)),
        ])
        .barriers([Entry::new(" ")])
        .names([Entry::new(name)])
        .build()
}

fn update(row: &mut LineWidget, percent: f64, step: &str) -> Result<(), UpdateError> {
    row.set_progress(percent)?;
    row.set_log(step);
    if percent >= 100.0 {
        // The first dynamic `S` of the row shows the second symbol.
        row.set_symbol(Rank(0), 1)?;
    }
    Ok(())
}
```

**Ready-made symbols.** The `symbols` module has sets of symbols named after their shape, to
give to `symbols` with `.map(Entry::new)`. Index 0 is the initial state (for a pair, "no"; for a
spinner, its first frame), and all the symbols of a set have the same width, so the row does not
move when the state changes. The sets marked *ambiguous* are counted as 1 column, but some fonts
draw them 2 columns wide.

| Set | Symbols | Width |
|---|---|---|
| `CIRCLES_4`, `SQUARES_4` | 🔴 🟠 🟡 🟢, 🟥 🟧 🟨 🟩 | 2 |
| `CIRCLES_3`, `SQUARES_3` | 🔴 🟡 🟢, 🟥 🟨 🟩 | 2 |
| `CIRCLES_3_ORANGE`, `SQUARES_3_ORANGE` | 🔴 🟠 🟢, 🟥 🟧 🟩 | 2 |
| `MOON_5` | 🌑 🌒 🌓 🌔 🌕 | 2 |
| `CLOCK_4`, `CLOCK_6` | 🕛 🕒 🕕 🕘, 🕛 🕑 🕓 🕕 🕗 🕙 | 2 |
| `HOURGLASS` | ⏳ ⌛ | 2 |
| `MEDIA` | ⏹️ ▶️ ⏸️ (stopped, playing, paused) | 2 |
| `NEUTRAL_CIRCLES` | ⚪ ⚫ 🔵 🟣 🟤 (categories, not a progression) | 2 |
| `CROSS_CIRCLE`, `CROSS_CHECK_EMOJI`, `BOX_CHECK` | ❌ ⭕️, ❌ ✅, ⬜ ✅ | 2 |
| `SEVERITY` | ℹ️ ⚠️ ⛔ | 2 |
| `CROSS_CHECK`, `TEXT_CROSS_CHECK` | ✘ ✔︎, ✗ ✓ | 1 |
| `FULLWIDTH_DIGITS` | ０ １ … ９ | 2 |
| `DICE` | ⚀ ⚁ … ⚅ (index 0 is ⚀) | 1 |
| `SUPERSCRIPT_DIGITS`, `SUBSCRIPT_DIGITS` | ⁰ ¹ … ⁹, ₀ ₁ … ₉ | 1 (¹ to ⁴ and ₁ to ₄ ambiguous) |
| `CIRCLED_DIGITS`, `NEGATIVE_CIRCLED_DIGITS` | ⓪ ① … ⑨, ⓿ ❶ … ❾ | 1, ambiguous |
| `DOUBLE_CIRCLED_DIGITS` | ⓵ ⓶ … ⓽ (no zero in Unicode: index 0 is ⓵) | 1, ambiguous |
| `PIE_5` | ○ ◔ ◑ ◕ ● | 1 (○ ◑ ● ambiguous) |
| `VERTICAL_BARS_8`, `HORIZONTAL_BARS_8` | ▁ ▂ … █, ▏ ▎ … █ | 1, ambiguous |
| `ARROWS_5`, `TRIANGLES` | ↓ ↘ → ↗ ↑, ▼ ▶︎ ▲ (falling to rising) | 1, ambiguous |
| `STARS`, `HEARTS` | ☆ ★, ♡ ♥︎ | 1, ambiguous |
| `BRAILLE_SPINNER`, `QUARTER_SPINNER` | ⠋ ⠙ ⠹ ⠸ ⠼ ⠴ ⠦ ⠧ ⠇ ⠏, ◴ ◷ ◶ ◵ (cycles: step them at each tick) | 1 |

```rust
use tilefab::{BuildError, Entry, LineWidget, symbols};

fn state_row() -> Result<LineWidget, BuildError> {
    // 🔴 waiting, 🟠 running, 🟡 almost done, 🟢 done.
    LineWidget::builder("S B0 L")
        .symbols(symbols::CIRCLES_4.map(Entry::new))
        .barriers([Entry::new(" ")])
        .build()
}
```

**Layout.** The row is laid out again at every draw, at the width it gets. The extra columns
go to an elastic `L`, otherwise to an elastic `I`. When the row is too wide, `L` and `I` shrink
first (down to 2 columns, a cut text ends with `…`), then the names, then the last components
are dropped. A narrow terminal never causes an error.

**Errors.** `build` returns a `BuildError` for a composition or a list that cannot be drawn,
with the position of the faulty token. `warnings()` lists problems that do not prevent drawing
(for now, a row wider than its `target_width`, 80 by default). A setter returns an
`UpdateError` for an invalid call (an index outside its list, a progress that is not a
number…) and keeps the previous value.

**Date and time.** `D` and `T` show a `WallTime`, given by `set_time`: tilefab has no clock and
no time-zone database. Fill its fields from the clock crate of your choice (`jiff`, `chrono`,
`time`).

## Writing your own widget

Anything that implements `Widget` can be given to `frame.render_widget`. The trait has one
method, `render(self, area, buf)`: draw into the cells of `area`, never outside it. `Buffer`
writes text with `set_string` and `set_stringn` (at most a given number of columns, never half
a wide character) and styles a rectangle with `set_style`. Coordinates are absolute: start
from `area.x` and `area.y`, not from 0.

```rust
use tilefab::{Buffer, Color, Rect, Style, Widget};

/// A gauge: a label, then a bar that fills the rest of the first row.
struct Gauge<'a> {
    label: &'a str,
    percent: u16,
}

// On a reference, so that the gauge is kept and drawn again at the next frame.
impl Widget for &Gauge<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.is_empty() {
            return;
        }
        // The label, cut at the width of the area; `x` is the column after it.
        let (x, y) =
            buf.set_stringn(area.x, area.y, self.label, usize::from(area.width), Style::new());
        let free = usize::from(area.right() - x);
        let filled = free * usize::from(self.percent.min(100)) / 100;
        let (x, y) = buf.set_string(x, y, &"█".repeat(filled), Style::new().fg(Color::Green));
        buf.set_string(x, y, &"░".repeat(free - filled), Style::new());
    }
}

fn main() {
    let gauge = Gauge { label: "disk ", percent: 50 };
    let mut buf = Buffer::empty(Rect::new(0, 0, 15, 1));
    (&gauge).render(buf.area(), &mut buf);
    assert_eq!(buf.lines()[0], "disk █████░░░░░");
}
```

In an application, `terminal.draw(|frame| frame.render_widget(&gauge, frame.area()))?` draws
it like any other widget, and `Layout` gives each widget its own area. A widget whose drawing
depends on state kept by the caller between frames (a selection, a scroll offset) implements
`StatefulWidget` instead, drawn with `frame.render_stateful_widget(widget, area, &mut state)`.

### Measuring text

Measure text with tilefab's own rules, so that what a widget lays out is what the buffer draws:
`str_width` gives the columns of a string, and `graphemes` splits it into the clusters the
buffer places in cells, each with its byte offset and its width (a wide character counts 2, a
combining accent belongs to its letter, a control character counts 0).

```rust
use tilefab::{graphemes, str_width};

/// The longest prefix of `text` that fits in `width` columns, never half a character.
fn fit(text: &str, width: usize) -> &str {
    let mut used = 0;
    for grapheme in graphemes(text) {
        if used + grapheme.width > width {
            return &text[..grapheme.start];
        }
        used += grapheme.width;
    }
    text
}

fn main() {
    assert_eq!(fit("日本語", 5), "日本");
    assert_eq!(fit("cafe\u{301}!", 4), "cafe\u{301}");
    assert_eq!(str_width("日本"), 4);
}
```

## Keyboard input

For a loop that draws between key presses, `poll_key(timeout)` waits at most `timeout` for a
key press and returns it, or `None`. It skips key releases, so that each key counts once, and
drops the other events (pastes, resizes, mouse). A resize needs nothing: `draw` checks the
screen size by itself.

Raw mode turns the terminal signals off: Ctrl+C arrives as a key. Recognize it with
`is_ctrl_c`, or the user has no way to stop the program.

```rust,no_run
use std::time::Duration;

use tilefab::crossterm::event::KeyCode;
use tilefab::{DefaultTerminal, is_ctrl_c, poll_key};

/// Wait for a key; true when the user wants to quit.
fn quit_requested(terminal: &mut DefaultTerminal) -> std::io::Result<bool> {
    terminal.draw(|_frame| {})?;
    Ok(poll_key(Duration::from_millis(100))?
        .is_some_and(|key| is_ctrl_c(&key) || key.code == KeyCode::Esc))
}
```

The key events are crossterm's, re-exported as `tilefab::crossterm`: use that path rather
than a separate `crossterm` dependency, so that both versions always match.

**Pastes.** Without bracketed paste, a pasted text arrives as typed keys, and each line break
acts as Enter. To receive it as one `Event::Paste`, turn bracketed paste on after `init_*`; the
terminal restoration turns it off again. Read the events with `crossterm::event::read` (next
section), since `poll_key` drops pastes:

```rust,no_run
use std::io;

use tilefab::crossterm::event::EnableBracketedPaste;
use tilefab::crossterm::execute;

fn enable_paste() -> io::Result<()> {
    execute!(io::stdout(), EnableBracketedPaste)
}
```

## A real event loop: background work and threads

A program that does work while it waits for keys gathers everything in one channel, read by
the loop that owns the terminal: the keys from a keyboard thread, the progress from workers,
the log lines. Each frame then applies all the waiting events at once. (A program whose
viewport is only a prompt can let `Session` run this loop instead: see
[A prompt session with tokio](#a-prompt-session-with-tokio).)

```rust,no_run
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

use tilefab::crossterm::event::{self, Event, KeyEvent, KeyEventKind};
use tilefab::{Entry, LineWidget, is_ctrl_c};

enum AppEvent {
    Key(KeyEvent),
    Progress(f64),
    Log(String),
}

fn spawn_keyboard_thread(tx: Sender<AppEvent>) {
    thread::spawn(move || {
        loop {
            // `poll` with a timeout, not a lone blocking `read`: see below.
            match event::poll(Duration::from_millis(50)) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(_) => return,
            }
            let key = match event::read() {
                Ok(Event::Key(key)) if key.kind != KeyEventKind::Release => key,
                Ok(_) => continue,
                Err(_) => return,
            };
            if tx.send(AppEvent::Key(key)).is_err() {
                return; // the UI loop has ended
            }
        }
    });
}

fn spawn_worker(tx: Sender<AppEvent>) {
    thread::spawn(move || {
        for percent in 0..=100 {
            thread::sleep(Duration::from_millis(30));
            if tx.send(AppEvent::Progress(f64::from(percent))).is_err() {
                return;
            }
        }
        let _ = tx.send(AppEvent::Log("[INFO] work done".to_owned()));
    });
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut terminal = tilefab::init_inline(1)?;
    let mut bar = LineWidget::builder("I B0 P")
        .barriers([Entry::new(" ")])
        .build()?;
    let (tx, rx) = mpsc::channel();
    spawn_keyboard_thread(tx.clone());
    spawn_worker(tx);

    loop {
        // Wait for one event, then take all the waiting ones: one frame for the batch.
        let first = rx.recv_timeout(Duration::from_millis(100)).ok();
        for app_event in first.into_iter().chain(rx.try_iter()) {
            match app_event {
                AppEvent::Key(key) if is_ctrl_c(&key) => return Ok(()),
                AppEvent::Key(_) => {}
                AppEvent::Progress(percent) => bar.set_progress(percent)?,
                AppEvent::Log(line) => terminal.insert_line(line),
            }
        }
        terminal.draw(|frame| frame.render_widget(&bar, frame.area()))?;
    }
}
```

**Why `poll` before `read`.** crossterm has a single input reader, locked for the whole time a
`read` waits. After a resize, the terminal asks for the cursor position, and that query needs
the same lock: with a thread blocked in `read`, it gives up after 2 seconds and the viewport
position is guessed. A `poll` with a short timeout releases the lock regularly.

**With tokio**, the shape is the same: a `tokio::sync::mpsc` channel, the keyboard reader in
`tokio::task::spawn_blocking` (or a thread), the workers in `tokio::spawn`, and the UI loop
awaiting `recv`. A bounded channel protects memory, but then a log written from the UI loop
itself must not wait for room (`try_send`), or the loop would wait for itself.

**A panic in a thread.** In the example above, a panic in the worker only ends that thread:
the hook restores the terminal and prints the report, then the loop goes on drawing on a
terminal back in line mode (typed keys echoed, no more progress). A program with threads or
tasks usually wants every panic to end it: call `tilefab::install_fatal_panic_hook()` before
`init_*` (see *Panic hooks* in *Setting the terminal up*).

## A prompt with the line editor

`LineEditor` (feature `input`, on by default) edits one line: readline-style keys (Emacs
bindings, kill ring, undo), history, hints (the rest of a matching history entry, shown dim)
and completion. It draws into the frame and returns where the cursor goes; it does no input
or output itself.

```rust,no_run
use std::time::Duration;

use tilefab::{EditorConfig, EditorEvent, Line, LineEditor, poll_key};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut terminal = tilefab::init_inline(1)?;
    let mut editor = LineEditor::new(EditorConfig::default());
    let prompt = Line::from("> ");

    loop {
        // An open completion menu needs rows below the prompt.
        let width = terminal.area().width;
        terminal.set_height(editor.extra_rows(width).saturating_add(1));
        terminal.draw(|frame| {
            let area = frame.area();
            if let Some(cursor) = editor.render(area, frame.buffer_mut(), &prompt) {
                frame.set_cursor_position(cursor);
            }
        })?;

        let Some(key) = poll_key(Duration::from_millis(100))? else {
            continue;
        };
        match editor.handle_key(key) {
            EditorEvent::Submit(line) if line == "quit" => break,
            EditorEvent::Submit(line) => terminal.insert_line(format!("you typed: {line}")),
            // Ctrl+C, or Ctrl+D on an empty line.
            EditorEvent::Interrupt { .. } | EditorEvent::Eof => break,
            _ => {}
        }
    }
    Ok(())
}
```

`EditorEvent::Submit` carries the line and records it in the history. Ctrl+C gives
`EditorEvent::Interrupt { abandoned }`: as in readline, the line is cleared and `abandoned` is
its text, empty on an empty line (`EditorConfig::interrupt_clears_line(false)` keeps the line).
Ctrl+L gives `EditorEvent::ClearScreen`, for `terminal.clear_screen()`. With tasks drawn above
the prompt, give the editor the last rows of the viewport (see
[Several rows and a variable height](#several-rows-and-a-variable-height)). A pasted text goes
in with `editor.paste(&text)`.

**History in a file.** `History::with_file` loads a file and appends each new line to it. It
returns the error of the load, if any; the history then works in memory. Later write errors
come once from `editor.take_history_error()`.

```rust
use std::io;
use std::path::Path;

use tilefab::{EditorConfig, History, LineEditor};

fn editor_with_history(path: &Path) -> (LineEditor, Option<io::Error>) {
    let config = EditorConfig::default();
    let (history, error) = History::with_file(path, config.history_capacity);
    (LineEditor::new(config).with_history(history), error)
}
```

**Recording only some lines.** By default every submitted line is recorded (except one that
starts with a space). An application that records a line only once it has checked it turns
`auto_history` off and calls `editor.add_history(line)` itself: the line also goes to the
history file, and the hints follow at the next draw.

```rust
use tilefab::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tilefab::{EditorConfig, EditorEvent, LineEditor};

fn main() {
    let mut editor = LineEditor::new(EditorConfig::default().auto_history(false));
    for c in "bogus".chars() {
        editor.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    if let EditorEvent::Submit(line) = editor.handle_key(enter) {
        let known = ["help", "quit"].contains(&line.trim());
        if known {
            editor.add_history(line.trim());
        }
    }
    assert!(editor.history().is_empty()); // "bogus" is not a command
}
```

**Completion.** A `Completer` proposes candidates for the text before the cursor. Tab inserts
the common part; a second Tab opens a menu below the prompt.

```rust
use tilefab::{Candidate, Completer, Completions, EditorConfig, LineEditor};

/// Completes the first word with a command name.
struct Commands;

impl Completer for Commands {
    fn complete(&self, line: &str, cursor: usize) -> Completions {
        let typed = &line[..cursor];
        if typed.contains(' ') {
            return Completions::default();
        }
        let candidates = ["help", "quit", "start", "status"]
            .into_iter()
            .filter(|name| name.starts_with(typed))
            .map(|name| Candidate::new(name).append_space())
            .collect();
        Completions { start: 0, candidates }
    }
}

fn editor() -> LineEditor {
    LineEditor::new(EditorConfig::default()).with_completer(Commands)
}
```

**Settings and keys.** `EditorConfig` sets the maximum line length, the history size, the hints,
the menu height and the styles, with chained setters from `EditorConfig::default()`. The keymap
can be changed key by key:

```rust
use tilefab::crossterm::event::{KeyCode, KeyModifiers};
use tilefab::{EditorCommand, KeyBinding, LineEditor};

/// Ctrl+L clears the whole line (instead of asking for a clear of the screen).
fn bind_ctrl_l(editor: &mut LineEditor) {
    if let Some(key) = KeyBinding::new(KeyCode::Char('l'), KeyModifiers::CONTROL) {
        let _previous = editor.keymap_mut().bind(key, EditorCommand::KillLine);
    }
}
```

The default keys are those of readline: the `tilefab-demo` README lists them.

## A prompt session with tokio

With the `tokio` feature, `Session` gives the whole readline-style program in a few calls:
a prompt at the bottom of the terminal, output printed above it from any thread or task, and
the user's input as events to `await`. It owns the terminal: a thread of its own draws the
frames and runs the line editor, another reads the keyboard. It uses only `tokio::sync` and
spawns no task, so it works with any executor.

- `Session::open(options)` sets the terminal up, or returns `Ok(None)` when stdin or stdout is
  not a terminal. `SessionOptions::new(prompt)` takes the prompt (`Line::from_ansi` turns an
  SGR-colored string into one), then the editor settings, a history, the scroll mode…
- `session.writer()` gives a `SessionWriter`: an `io::Write`, `Clone + Send + Sync`, for
  `writeln!`, a logger or any task. Each `write!` is printed in one piece, nothing is ever
  dropped (a writer waits when too much output is queued), and escape sequences other than
  SGR colors are removed. `write_lines` prints `Line`s already styled, without encoding them
  as ANSI first (see [Styled lines](#styled-lines-without-ansi) below), and `try_write`
  returns an error instead of waiting (see [Never waiting for the
  terminal](#never-waiting-for-the-terminal)).
- `session.next_event().await` returns a `SessionEvent`: `Line` (Enter; the line is also
  printed above, after its prompt), `Resized`, `Interrupted { abandoned }` (Ctrl+C: as in
  readline, the line is cleared, and printed above with `^C`; `abandoned` is its text, empty on
  an empty line), `Eof` (Ctrl+D on an empty line). The future can be dropped and created again (in a `select!`) without losing
  an event.
- `session.add_history(line)`, `clear_screen()` and `set_prompt(…)` are queued after the
  output already written; `session.control()` gives a handle that does the same from any task
  (see [Controlling the session from another
  task](#controlling-the-session-from-another-task)). Ctrl+L clears the screen too, without an event (rebind it in the
  keymap to use it otherwise); with the editor alone, it gives `EditorEvent::ClearScreen`.
- `SessionOptions::completer(…)` gives the session's editor Tab completion (see
  [Completion](#a-prompt-with-the-line-editor)), and `hinter(…)` replaces the hint source
  (`None` turns hints off); both run on the session's thread and must not block.
  `session.set_completer(…)` and `set_hinter(…)` replace them while the session runs.
  `session.take_history_error()` reports, once, an error writing the history file (it is
  checked after each submitted line and each `add_history`).
- `session.size()` is the terminal size, known from the start and updated before `Resized`
  is sent; `writer.terminal_size()` gives it to code that only holds a writer (to lay a table
  out at the terminal width, for instance).
- `session.finish(message).await` prints everything still queued and the message, restores
  the terminal and returns the first error the session met. Writes after it go to stderr
  (`AfterClose::Stderr`, the default) or fail (`AfterClose::Discard`). If the session failed
  (the terminal went away), the output it could not draw goes there too, so the logs that
  explain the failure are not lost.

```rust
# #[cfg(feature = "tokio")]
# mod example {
use std::io::{self, Write};

use tilefab::{EditorConfig, Line, Session, SessionEvent, SessionOptions};

async fn run() -> io::Result<()> {
    let prompt = Line::from_ansi("\x1b[1;32m>\x1b[0m ");
    // Lines are recorded in the history only once they are known commands.
    let editor = EditorConfig::default().auto_history(false);
    let Some(mut session) = Session::open(SessionOptions::new(prompt).editor(editor))? else {
        return Ok(()); // not a terminal
    };
    let mut out = session.writer();
    // Any thread or task can print above the prompt.
    let mut background = session.writer();
    std::thread::spawn(move || writeln!(background, "\x1b[2mindexing done\x1b[0m"));
    loop {
        match session.next_event().await? {
            SessionEvent::Line(line) => match line.trim() {
                "quit" => break,
                "clear" => {
                    session.add_history("clear");
                    session.clear_screen();
                }
                "" => {}
                other => writeln!(out, "unknown command: {other}")?,
            },
            // Ctrl+C on an empty line, or Ctrl+D: quit. On a line, Ctrl+C only abandons it.
            SessionEvent::Interrupted { abandoned } if abandoned.is_empty() => break,
            SessionEvent::Eof => break,
            _ => {}
        }
    }
    session.finish(Some("bye")).await
}

/// No runtime is needed: here, the current thread runs the future.
fn main() -> io::Result<()> {
    tokio::runtime::Builder::new_current_thread().build()?.block_on(run())
}
# }
# fn main() {}
```

### Styled lines, without ANSI

An application that already holds `Line`s (built with the styling API, or rebuilt from
structured records received over the network) prints them with `writer.write_lines(lines)`:
nothing is encoded as SGR, nothing is decoded again. Each `Line` is exactly one line, wrapped
at the screen width, never split (a `\n` inside a span does not start a new line), and the
characters tilefab never shows (controls, ESC included, bidi controls) are left out, on the
screen as after the session. The other rules of the writer apply: one call is printed in one
piece, in order with the other writers; a partial line written before (`write!` without `\n`)
is printed first; the call waits when too much output is queued. `status.print_lines_and_set`
and `session.print_lines_and_set_status` do the same for a last line that replaces status
rows.

```rust
# #[cfg(all(feature = "tokio", feature = "testing"))]
# mod example {
use std::io;

use tilefab::{Color, Line, SessionWriter, Span, Style};

/// One event of the engine, as received over the network.
pub struct TaskDone {
    pub name: String,
    pub ok: bool,
}

/// Print an event as a styled line.
pub fn print_event(out: &mut SessionWriter, event: &TaskDone) -> io::Result<()> {
    let (word, color) = if event.ok { ("done", Color::Green) } else { ("failed", Color::Red) };
    out.write_lines([Line::from(vec![
        Span::styled(word, Style::new().fg(color)),
        Span::raw(format!(": {}", event.name)),
    ])])
}

pub fn main() -> io::Result<()> {
    // A writer not connected to a terminal (`testing` feature), and the lines it printed.
    let (mut out, mut lines) = SessionWriter::capture();
    print_event(&mut out, &TaskDone { name: "backup".into(), ok: false })?;
    let line = lines.try_next().expect("one line");
    assert_eq!(line.spans[0].style.fg, Some(Color::Red));
    assert_eq!(line.spans[1].content, ": backup");
    Ok(())
}
# }
# fn main() {
#     #[cfg(all(feature = "tokio", feature = "testing"))]
#     example::main().unwrap();
# }
```

**Status rows.** `session.set_status(rows)` draws live rows between the output and the
prompt: `StatusRow::Line` for a line of text, `StatusRow::Widget` for a `LineWidget` (with the
`widget` feature), redrawn every `status_tick` (100 ms) while there are some. At least half the
screen stays for the output; extra rows are summarized as `+n more`. When a task ends,
`print_and_set_status(last_line, rows)` prints its last line and removes its row in the same
frame, so no blank row appears (to update the rows from another task or thread, see
[Status rows from a background task](#status-rows-from-a-background-task)):

```rust
# #[cfg(feature = "tokio")]
# mod example {
use tilefab::{Entry, LineWidget, Session, StatusRow};

/// Show the progress of a download, then its result.
fn download_progress(session: &Session, percent: f64) {
    let widget = LineWidget::builder("N B0 I B0 P")
        .names([Entry::new("download")])
        .barriers([Entry::new(" ")])
        .build();
    if let Ok(mut widget) = widget {
        let _ = widget.set_progress(percent);
        session.set_status(vec![StatusRow::Widget(widget)]);
    }
}

fn download_done(session: &Session) {
    session.print_and_set_status("download: 12 files", Vec::new());
}
# }
# fn main() {}
```

**Termination signals.** With the `signals` feature, SIGTERM and SIGHUP (on Windows, closing
the console, logging off, shutting down) arrive as `SessionEvent::Terminated { signal }`
instead of killing the process in raw mode: shut down as usual, `finish`, then exit with
`signal.exit_code()` (143 for SIGTERM, 129 for SIGHUP). The session must then be opened inside a
tokio runtime with its I/O driver (`enable_all`). A second SIGTERM, at least a second later,
restores the terminal and exits at once (`SecondSignal::ForceExit`, the default), for an
application stuck in its shutdown; `SecondSignal::Report` reports it instead. After `finish`, a
signal ends the process at once with its exit code: a program that still runs (or hangs) after
its session stays killable. The listener stops with the tokio runtime, and signals are then
ignored: use `Runtime::shutdown_timeout` to bound that phase.

**Testing.** With the `testing` feature, `SessionWriter::capture()` gives a writer and the
lines it printed, `SessionStatus::capture()` a status handle and the updates it made, and `Session::open_simulated(options, size)` runs a session on an emulated
terminal: push key events, read the screen.

## Status rows from a background task

`Session::set_status` needs the `Session`, which belongs to the code that awaits its events:
while that code waits for a slow command, rows routed through it freeze. `session.status()`
gives a `SessionStatus` instead: `Clone + Send + Sync`, like a `SessionWriter`, so the task that
does the work updates its own row, from any thread or tokio task. Its `set` never waits for the
terminal; if the session has not drawn the previous rows yet, the new ones replace them, so a
task may refresh its row as often as it likes without piling up stale frames. Updates stay in
order with the output written before them, and `print_and_set` prints a last line and changes
the rows in the same frame. After `finish`, `set` does nothing: a handle kept by a task that
outlives the session is harmless.

```rust
# #[cfg(all(feature = "tokio", feature = "testing"))]
# mod example {
use std::time::Duration;

use tilefab::{Line, Session, SessionOptions, SessionStatus, Size, StatusRow};

/// A long job in its own thread: one row with its progress, then a last line instead.
fn index_files(status: SessionStatus) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        for done in 1..=3 {
            std::thread::sleep(Duration::from_millis(20));
            status.set(vec![StatusRow::Line(Line::from(format!("indexing: {done}/3")))]);
        }
        let _ = status.print_and_set("indexed 3 files", Vec::new());
    })
}

pub fn main() -> std::io::Result<()> {
    // A simulated terminal (`testing` feature) stands for `Session::open` here.
    let (session, terminal) = Session::open_simulated(SessionOptions::new("> "), Size::new(40, 6))?;
    index_files(session.status()).join().expect("the job panicked");
    session.finish_blocking(None)?;
    assert!(terminal.all_lines().iter().any(|line| line == "indexed 3 files"));
    Ok(())
}
# }
# fn main() {
#     #[cfg(all(feature = "tokio", feature = "testing"))]
#     example::main().unwrap();
# }
```

To test code that updates rows, `SessionStatus::capture()` (`testing` feature) gives a handle
not connected to a terminal and the sequence of updates it made, without coalescing them.

## Controlling the session from another task

The prompt, the completer, the hinter, the history and the screen belong to the `Session`
too, and so to the code that awaits its events. A task that learns something the prompt line
should show (a network task that loses its connection, receives a catalogue of commands, runs
a command on the user's behalf) uses `session.control()` instead: a `SessionControl`,
`Clone + Send + Sync` like the other handles, with `set_prompt`, `set_completer`,
`set_hinter`, `add_history`, `clear_screen` and `is_open`.

Every change is queued with the keys and the output, in order: keys typed before a
`set_completer` are completed with the old completer, keys typed after it with the new one, and
a prompt set after a write is never drawn before that write. No method waits. An open
completion menu is kept when the completer changes (the user can still pick a candidate); the
hint is computed again at the next frame. The completer and the hinter run on the session's
thread: a completer backed by the network answers from a catalogue received earlier, never by
a request. From the start of `finish`, every method does nothing and `is_open` returns false,
so a handle kept by a task that outlives the session is harmless.

With these three handles (`SessionWriter`, `SessionStatus`, `SessionControl`), a network task
needs no access to the `Session`: only the input events and `finish` stay with the task that
owns it.

```rust
# #[cfg(all(feature = "tokio", feature = "testing"))]
# mod example {
use tilefab::{
    Candidate, Completer, Completions, Line, Session, SessionControl, SessionOptions, Size,
};

/// Completes the first word with the tasks of the catalogue.
struct Catalogue(Vec<String>);

impl Completer for Catalogue {
    fn complete(&self, line: &str, cursor: usize) -> Completions {
        let typed = &line[..cursor];
        let candidates = self
            .0
            .iter()
            .filter(|task| task.starts_with(typed))
            .map(|task| Candidate::new(task.clone()))
            .collect();
        Completions { start: 0, candidates }
    }
}

/// The network task: connected, it receives the catalogue; then the connection drops.
fn follow_the_engine(control: SessionControl) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let tasks = vec!["backup".to_string(), "rebuild-index".to_string()];
        control.set_completer(Some(Box::new(Catalogue(tasks))));
        control.set_prompt(Line::from("engine-a> "));
        // … later, the connection is lost: no completion until the next catalogue.
        control.set_completer(None);
        control.set_prompt(Line::from("(disconnected)> "));
    })
}

pub fn main() -> std::io::Result<()> {
    // A simulated terminal (`testing` feature) stands for `Session::open` here.
    let (session, terminal) =
        Session::open_simulated(SessionOptions::new("(connecting)> "), Size::new(40, 6))?;
    follow_the_engine(session.control()).join().expect("the task panicked");
    # let start = std::time::Instant::now();
    # while !terminal.screen_lines().iter().any(|line| line.starts_with("(disconnected)>")) {
    #     assert!(start.elapsed() < std::time::Duration::from_secs(10));
    #     std::thread::sleep(std::time::Duration::from_millis(5));
    # }
    session.finish_blocking(None)?;
    Ok(())
}
# }
# fn main() {
#     #[cfg(all(feature = "tokio", feature = "testing"))]
#     example::main().unwrap();
# }
```

### Reading a secret

A command that needs a password or a token asks for it on the prompt line:
`ask_secret(prompt, mask)` (on the `Session` or a `SessionControl`) reads the next line as a
secret. The line is drawn masked (`Mask::Char('*')`, one symbol per grapheme, or
`Mask::Hidden`, nothing at all, as `sudo` does); it gets no hint, no completion, and reaches
neither the history, nor the kill ring, nor the undo stack. The answer is a
`SessionEvent::Secret`, whose `Debug` output hides the text (read it with `expose` or
`into_string`), or `SessionEvent::SecretCancelled` when the user presses Ctrl+C (or Ctrl+D on
an empty secret) or the application calls `cancel_secret`. The echo prints the prompt alone,
never the text nor its length. Then the prompt line is back to normal, with what the user was
typing before.

The request is queued with the keys, like every change of the prompt line: keys typed before
it go to the normal line. tilefab does not wipe the memory that held the secret.

```rust
# #[cfg(all(feature = "tokio", feature = "testing"))]
# mod example {
use tilefab::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use tilefab::{Line, Mask, Session, SessionEvent, SessionOptions, Size};

async fn run() -> std::io::Result<()> {
    // A simulated terminal (`testing` feature) stands for `Session::open` here.
    let (mut session, terminal) =
        Session::open_simulated(SessionOptions::new("> "), Size::new(40, 6))?;
    let key = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));

    session.ask_secret(Line::from("token: "), Mask::Char('*'));
    for c in "s3cr3t".chars() {
        terminal.push(key(KeyCode::Char(c)));
    }
    terminal.push(key(KeyCode::Enter));
    match session.next_event().await? {
        SessionEvent::Secret(token) => {
            assert_eq!(format!("{token:?}"), "Secret(<redacted>)");
            assert_eq!(token.expose(), "s3cr3t");
        }
        SessionEvent::SecretCancelled => println!("no token given"),
        other => println!("unexpected: {other:?}"),
    }
    session.finish(None).await?;
    // The echo: the prompt, without the token.
    assert!(terminal.all_lines().iter().any(|line| line == "token:"));
    Ok(())
}

pub fn main() -> std::io::Result<()> {
    tokio::runtime::Builder::new_current_thread().build()?.block_on(run())
}
# }
# fn main() {
#     #[cfg(all(feature = "tokio", feature = "testing"))]
#     example::main().unwrap();
# }
```

## Logs from `tracing`

The logs of a program, and of its dependencies, must go through the terminal too (see
[How tilefab draws](#how-tilefab-draws)). With `tracing`, a writer sends each formatted event to
a channel, and the UI loop prints what it receives (with a `Session`, a `SessionWriter` is
that writer already: `.with_writer(move || writer.clone())`, and `.with_ansi(true)` keeps the
colors, through `Text::from_ansi`):

```rust,no_run
use std::io::{self, Write};
use std::sync::mpsc::{self, Sender};

/// Collects the text of one tracing event, and sends its lines when dropped.
struct LogWriter {
    tx: Sender<String>,
    text: Vec<u8>,
}

impl Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.text.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for LogWriter {
    fn drop(&mut self) {
        for line in String::from_utf8_lossy(&self.text).lines() {
            let _ = self.tx.send(line.to_owned());
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (tx, logs) = mpsc::channel();
    tracing_subscriber::fmt()
        .with_ansi(false)
        .without_time()
        .with_writer(move || LogWriter {
            tx: tx.clone(),
            text: Vec::new(),
        })
        .init();

    let mut terminal = tilefab::init_inline(1)?;
    tracing::info!("started");
    // In the UI loop, before each frame:
    terminal.insert_lines(logs.try_iter());
    terminal.draw(|_frame| {})?;
    Ok(())
}
```

`tilefab` itself logs a few warnings through `tracing` (lines dropped, a cursor query that
failed): they arrive the same way.

### Never waiting for the terminal

A `SessionWriter` never loses output: when too much is waiting to be drawn, a `write` waits
for the terminal. A producer that must never be slowed down by its view (an engine that also
shows its events on a local console, behind a slow SSH link or a paused terminal) uses
`try_write` and `try_write_lines` instead: they return an `io::ErrorKind::WouldBlock` error
rather than wait, and write nothing of that call (a partial line stays as it was). The
producer decides what to do with what it could not print: drop it, count it, summarize it.
`write` itself is unchanged: not waiting is chosen at each call.

```rust
# #[cfg(all(feature = "tokio", feature = "testing"))]
# mod example {
use std::io;

use tilefab::{Line, SessionWriter};

/// Prints the events of an engine without ever slowing it down.
pub struct Console {
    out: SessionWriter,
    dropped: usize,
}

impl Console {
    pub fn new(out: SessionWriter) -> Self {
        Self { out, dropped: 0 }
    }

    pub fn event(&mut self, line: Line<'static>) -> io::Result<()> {
        // Once the terminal caught up, say how many lines were dropped meanwhile.
        if self.dropped > 0 {
            let summary = Line::from(format!("… {} lines dropped", self.dropped));
            match self.out.try_write_lines([summary]) {
                Ok(()) => self.dropped = 0,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.dropped += 1;
                    return Ok(());
                }
                Err(error) => return Err(error),
            }
        }
        match self.out.try_write_lines([line]) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.dropped += 1;
                Ok(())
            }
            other => other,
        }
    }
}

pub fn main() -> io::Result<()> {
    let (out, mut lines) = SessionWriter::capture();
    let mut console = Console::new(out);
    console.event(Line::from("task 1 started"))?;
    assert_eq!(lines.try_next().expect("one line").spans[0].content, "task 1 started");
    Ok(())
}
# }
# fn main() {
#     #[cfg(all(feature = "tokio", feature = "testing"))]
#     example::main().unwrap();
# }
```

## Running without a terminal

When stdin or stdout is redirected (`my-app < commands.txt`, `my-app | tee log`), there is no
screen to draw on: `init_*` returns an `io::ErrorKind::Unsupported` error. A program that should
also work in a pipe or a script falls back to plain lines:

```rust,no_run
use std::io::{self, BufRead};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    match tilefab::init_inline(1) {
        Ok(terminal) => run_interactive(terminal),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => run_plain(),
        Err(error) => Err(error.into()),
    }
}

fn run_interactive(mut terminal: tilefab::DefaultTerminal) -> Result<(), Box<dyn std::error::Error>> {
    terminal.insert_line("interactive mode");
    terminal.draw(|_frame| {})?;
    Ok(())
}

/// One command per line on stdin, the logs on stderr.
fn run_plain() -> Result<(), Box<dyn std::error::Error>> {
    for line in io::stdin().lock().lines() {
        eprintln!("[INFO] command: {}", line?);
    }
    Ok(())
}
```

A terminal that does not answer the cursor position query (some minimal emulators) gives
another error, which the same fallback can handle. `Session::open` reports the redirected case
as `Ok(None)` instead of an error.

## Fullscreen applications

`init_fullscreen` switches to the alternate screen: the program draws on the whole window, and
on exit the original screen comes back unchanged, with its history. The viewport is the whole
screen and follows its size; `insert_line` and `set_height` have no effect.

```rust,no_run
use std::time::Duration;

use tilefab::crossterm::event::KeyCode;
use tilefab::{Constraint, Layout, Line, Stylize, is_ctrl_c, poll_key};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut terminal = tilefab::init_fullscreen()?;
    loop {
        terminal.draw(|frame| {
            let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(0)])
                .split(frame.area());
            frame.render_widget(Line::from("tilefab, fullscreen").bold(), rows[0]);
            frame.render_widget(Line::from("press q to quit"), rows[1]);
        })?;
        if let Some(key) = poll_key(Duration::from_millis(100))?
            && (key.code == KeyCode::Char('q') || is_ctrl_c(&key))
        {
            break;
        }
    }
    Ok(())
}
```

## Testing

Widgets draw into a `Buffer` without any terminal, so a test checks the text they produce:

```rust
use tilefab::{Buffer, Entry, LineWidget, Rect, Widget};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut bar = LineWidget::builder("N B0 I10 B0 P")
        .names([Entry::new("build")])
        .barriers([Entry::new(" ")])
        .build()?;
    bar.set_progress(50.0)?;

    let mut buf = Buffer::empty(Rect::new(0, 0, 30, 1));
    (&bar).render(buf.area(), &mut buf);
    assert_eq!(buf.lines()[0].trim_end(), "build █████░░░░░  50%");
    Ok(())
}
```

To test the drawing code of the application itself, the `testing` feature gives a backend with
a fixed size and cursor, which writes into a `Vec<u8>`. Enable it in the dev-dependencies only:
`tilefab = { version = "0.1", features = ["testing"] }` under `[dev-dependencies]`.

```rust
use tilefab::{Backend, Line, Position, Size, Terminal, TerminalOptions, Viewport};

fn main() -> std::io::Result<()> {
    // A 20 × 5 screen, the cursor on its last row.
    let backend = Backend::with_fixed(Vec::new(), Size::new(20, 5), Position::new(0, 4));
    let mut terminal = Terminal::with_options(
        backend,
        TerminalOptions::default().viewport(Viewport::Inline(1)),
    )?;
    terminal.insert_line("hello");
    terminal.draw(|frame| frame.render_widget(Line::from("> ready"), frame.area()))?;

    // What the viewport shows, and the bytes sent to the terminal.
    assert_eq!(terminal.buffer().lines()[0].trim_end(), "> ready");
    assert!(String::from_utf8_lossy(terminal.backend().writer()).contains("hello"));
    Ok(())
}
```

A program built on `Session` is tested the same way, with the `tokio` feature too:
`Session::open_simulated` runs the session on an emulated terminal (see
[A prompt session with tokio](#a-prompt-session-with-tokio)).

## Features, dependencies and versions

| Feature | Default | Adds |
|---|---|---|
| `widget` | on | `LineWidget` and its types |
| `input` | on | `LineEditor` and its types |
| `tokio` | off | `Session`, the prompt session (implies `input`; uses `tokio::sync` only) |
| `signals` | off | termination signals reported by the session (implies `tokio`) |
| `testing` | off | the test backend (`Backend::with_fixed`…), and with `tokio` the simulated session: for dev-dependencies only |

For the terminal layer alone: `tilefab = { version = "0.1", default-features = false }`.

- **crossterm** is a public dependency, re-exported as `tilefab::crossterm`. Moving to another
  crossterm minor version is a breaking release of tilefab.
- **Growing types.** Options and configuration types (`TerminalOptions`, `EditorConfig`,
  `EditorStyles`, `Candidate`) and the enums that will grow (`EditorCommand`, `EditorEvent`,
  `BuildError`, `UpdateError`, `ClearType`) are `#[non_exhaustive]`: build them from `default()`
  with the chained setters, and give a `match` on them a `_` arm.
- **Minimum Rust version**: 1.88.
- **The `tilefab-*` crates** are the internal layers of `tilefab`, which re-exports all of their
  API: depend on `tilefab` only.

**Scroll modes.** By default (`ScrollMode::Screen`), room for the printed lines is made by
scrolling the whole screen, and every line reaches the terminal history in every terminal.
`ScrollMode::Region` writes less, using a scroll region, but some terminals (xterm.js in VS
Code, iTerm2 by default) then lose the lines from their history. `ScrollMode::Fallback` clears
the viewport before scrolling, for terminals that handle the rest poorly. Choose one with
`init_with_options(TerminalOptions::default().viewport(Viewport::Inline(1)).scroll_mode(…))`.

## Known limits

- **Shrinking the window.** Terminal.app and iTerm2 rewrap the existing lines when the window
  narrows, which moves the viewport by an unknown amount. tilefab asks the terminal for the
  cursor position, then clears from the top of the viewport to the bottom of the screen and
  redraws: copies of the old viewport may remain above, and lines already printed may leave
  the screen.
- **A viewport as tall as the screen.** There is no room for printed lines: they wait (at most
  `MAX_PENDING_LINES`, the oldest are dropped beyond that, and counted by `take_dropped_rows`)
  until the viewport shrinks. `insert_rows` never drops any: the rows stay in the
  application's queue.
- **Escape sequences and bidi controls** never reach the terminal: a control character is drawn
  as nothing, and `Text::from_ansi` keeps only SGR styling (without the *hidden* attribute,
  whose text a selection would still copy). The bidi controls (embeddings,
  overrides, isolates and marks) and the line and paragraph separators are removed on every
  path too (cells, widgets, the line editor and its history, `from_ansi`): `is_forbidden` is
  the rule, and it cannot be turned off. Text that relies on explicit bidi controls (rare in a
  terminal) is therefore shown in logical order. Other invisible characters (zero-width space,
  word joiner, soft hyphen) are kept.
- **`clear_screen`** erases the visible rows: the lines printed there are kept in the history
  by the terminals that save the screen before erasing (VTE), not by the others (xterm).
- **Synchronized update** (mode 2026). Terminals that do not support it ignore it: a frame is
  then displayed as it arrives, still in a single write.
- **Wrapped lines** keep the width they were printed at: widening the window does not unwrap
  them.
- **Emoji width** is computed with `unicode-width`. Some terminals display complex sequences
  (emoji with modifiers, flags) with another width, which shifts the rest of the row.
  Some sets of `symbols` (circled digits, bars…) are of ambiguous width: counted as 1 column,
  they are drawn wider by some fonts.
- **After a panic**, the viewport stays on screen above the report; the terminal itself is
  restored.
- **Huge screens.** At most `MAX_SCREEN_WIDTH` × `MAX_SCREEN_HEIGHT` cells (2048 × 1024) are drawn;
  the rest of a larger screen is left as it is.
- **Windows** is built and tested in CI, but not tried in a real terminal yet.
