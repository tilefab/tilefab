//! [`SessionWriter`]: the cloneable handle that prints above the prompt.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::sync::Arc;

use tilefab_core::layout::Size;
use tilefab_core::style::{Color, Modifier, Style};
use tilefab_core::text::Line;

use crate::shared::Shared;

/// Cloneable handle printing above the prompt of a [`Session`](crate::Session):
/// `Clone + Send + Sync + 'static`, an [`io::Write`] for `writeln!`, a logger or any task.
///
/// Its rules:
///
/// 1. **Lines, atomically.** Each clone keeps its own partial line. Every complete line
///    (ending in `\n`; a `\r` just before it is removed) is queued, and all the complete
///    lines of one `write` call are queued together: another writer cannot come between
///    them. A `writeln!` of one preformatted string therefore prints a block of lines in
///    one piece.
/// 2. **Nothing left behind.** `flush` queues the partial line, if any, as a complete line,
///    and so does dropping the writer.
/// 3. **Filtered.** Each line is decoded as UTF-8 (invalid bytes become `U+FFFD`) and
///    converted with [`Line::from_ansi`]: SGR colors are kept, every other control character
///    or escape sequence is removed. A line wider than the screen is wrapped, never cut.
/// 4. **Backpressure, never loss.** When more than
///    [`output_budget`](crate::SessionOptions::output_budget) bytes are waiting to be drawn,
///    a `write` waits for the terminal to catch up, on every thread but the session's own
///    (which never waits: its writes, a `tracing` warning raised while it draws, may exceed
///    the budget). Nothing is dropped while the session is open. This only happens under a
///    sustained flood of output, but it can then stall a tokio worker briefly. After a
///    failure (a terminal write error, a keyboard read error, a panic), the output not yet
///    drawn, then the `finish` message, go to the after-close destination (rule 5), in order;
///    rows of the frame that failed may then appear twice, never be lost.
/// 5. **During and after the close.** While [`Session::finish`](crate::Session::finish)
///    restores the terminal, a `write` waits; afterwards, with
///    [`AfterClose::Stderr`](crate::AfterClose::Stderr) (the default), complete lines go to
///    stderr, still filtered (styled again with SGR when stderr is a terminal, plain
///    otherwise), and a stderr error is returned; with
///    [`AfterClose::Discard`](crate::AfterClose::Discard), `write` returns an
///    [`io::ErrorKind::BrokenPipe`] error.
/// 6. It holds no reference to the terminal: it can outlive the session.
pub struct SessionWriter {
    shared: Arc<Shared>,
    /// The bytes of the line being written, not yet ended by `\n`.
    partial: Vec<u8>,
}

impl SessionWriter {
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            partial: Vec::new(),
        }
    }

    /// A writer that is not connected to a terminal, and the receiving end that yields each
    /// line it queues, already converted with [`Line::from_ansi`]. For tests of code that
    /// prints through a `SessionWriter`.
    ///
    /// ```
    /// use std::io::Write;
    ///
    /// use tilefab_session::SessionWriter;
    ///
    /// let (mut writer, mut lines) = SessionWriter::capture();
    /// writeln!(writer, "\x1b[32mok\x1b[0m: 3 files").unwrap();
    /// let line = lines.try_next().unwrap();
    /// assert_eq!(line.spans[0].content, "ok");
    /// assert_eq!(line.spans[1].content, ": 3 files");
    /// ```
    ///
    /// Its [`terminal_size`](Self::terminal_size) is 80 × 24: see
    /// [`capture_with_size`](Self::capture_with_size) for another one.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn capture() -> (SessionWriter, crate::testing::CapturedLines) {
        Self::capture_with_size(Size::new(80, 24))
    }

    /// [`capture`](Self::capture), with `size` as its
    /// [`terminal_size`](Self::terminal_size): for deterministic tests of code that lays its
    /// output out at the terminal width.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn capture_with_size(size: Size) -> (SessionWriter, crate::testing::CapturedLines) {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut shared = Shared::new(usize::MAX, crate::AfterClose::Discard);
        shared.capture = Some(sender);
        shared.set_size(size);
        (
            SessionWriter::new(Arc::new(shared)),
            crate::testing::CapturedLines::new(receiver),
        )
    }
}

#[cfg(test)]
impl SessionWriter {
    /// Whether the session is closed (tests).
    pub(crate) fn shared_is_closed(&self) -> bool {
        self.shared.lock().writers == crate::shared::WriterState::Closed
    }
}

impl SessionWriter {
    /// The terminal size known to the session (see [`Session::size`](crate::Session::size)),
    /// for code that only holds a writer: a logger, a background task that wraps its output.
    #[must_use]
    pub fn terminal_size(&self) -> Size {
        self.shared.size()
    }
}

impl Clone for SessionWriter {
    /// A new writer on the same session, with its own (empty) partial line.
    fn clone(&self) -> Self {
        Self::new(Arc::clone(&self.shared))
    }
}

impl std::fmt::Debug for SessionWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionWriter")
            .field("partial", &String::from_utf8_lossy(&self.partial))
            .finish_non_exhaustive()
    }
}

impl Write for SessionWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(last) = buf.iter().rposition(|&byte| byte == b'\n') else {
            self.partial.extend_from_slice(buf);
            return Ok(buf.len());
        };
        self.partial.extend_from_slice(&buf[..last]);
        let complete = std::mem::take(&mut self.partial);
        let lines = complete.split(|&byte| byte == b'\n').map(decode).collect();
        self.partial.extend_from_slice(&buf[last + 1..]);
        self.shared.submit(lines)?;
        Ok(buf.len())
    }

    /// Formatted in full first, then written in one call: the lines of one `write!` or
    /// `writeln!` are never interleaved with another writer's (rule 1).
    fn write_fmt(&mut self, args: std::fmt::Arguments<'_>) -> io::Result<()> {
        let text = std::fmt::format(args);
        self.write(text.as_bytes()).map(|_| ())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.partial.is_empty() {
            return Ok(());
        }
        let line = decode(&std::mem::take(&mut self.partial));
        self.shared.submit(vec![line])
    }
}

impl Drop for SessionWriter {
    fn drop(&mut self) {
        // A `Drop` cannot report an error: `flush` does.
        let _ = self.flush();
    }
}

/// One line, without its `\n`: UTF-8 (lossy), without a `\r` at its end.
fn decode(line: &[u8]) -> String {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    String::from_utf8_lossy(line).into_owned()
}

/// `line` as text: with SGR sequences for its styles when `styled`, plain otherwise.
pub(crate) fn encode_line(line: &Line<'_>, styled: bool) -> String {
    let mut out = String::new();
    let mut open = false;
    for span in &line.spans {
        let style = line.style.patch(span.style);
        if styled && (open || style != Style::new()) {
            out.push_str(&sgr(style));
            open = style != Style::new();
        }
        out.push_str(&span.content);
    }
    if open {
        out.push_str("\x1b[0m");
    }
    out
}

/// The SGR sequence that sets exactly `style`, from a reset.
fn sgr(style: Style) -> String {
    let mut codes = String::from("\x1b[0");
    let modifiers = style.add_modifier - style.sub_modifier;
    for (code, modifier) in [
        (1, Modifier::BOLD),
        (2, Modifier::DIM),
        (3, Modifier::ITALIC),
        (4, Modifier::UNDERLINED),
        (5, Modifier::SLOW_BLINK),
        (6, Modifier::RAPID_BLINK),
        (7, Modifier::REVERSED),
        (8, Modifier::HIDDEN),
        (9, Modifier::CROSSED_OUT),
    ] {
        if modifiers.contains(modifier) {
            let _ = write!(codes, ";{code}");
        }
    }
    if let Some(color) = style.fg {
        color_codes(&mut codes, color, 30);
    }
    if let Some(color) = style.bg {
        color_codes(&mut codes, color, 40);
    }
    codes.push('m');
    codes
}

/// The parameters of `color`, for the foreground (`base` 30) or the background (40).
fn color_codes(codes: &mut String, color: Color, base: u8) {
    let basic = |index: u8| {
        if index < 8 {
            base + index
        } else {
            base + 60 + index - 8
        }
    };
    let _ = match color {
        Color::Reset => write!(codes, ";{}", base + 9),
        Color::Indexed(n) => write!(codes, ";{};5;{n}", base + 8),
        Color::Rgb(r, g, b) => write!(codes, ";{};2;{r};{g};{b}", base + 8),
        named => write!(codes, ";{}", basic(named_index(named))),
    };
}

/// The index (0 to 15) of one of the 16 named colors.
fn named_index(color: Color) -> u8 {
    match color {
        Color::Red => 1,
        Color::Green => 2,
        Color::Yellow => 3,
        Color::Blue => 4,
        Color::Magenta => 5,
        Color::Cyan => 6,
        Color::Gray => 7,
        Color::DarkGray => 8,
        Color::LightRed => 9,
        Color::LightGreen => 10,
        Color::LightYellow => 11,
        Color::LightBlue => 12,
        Color::LightMagenta => 13,
        Color::LightCyan => 14,
        Color::White => 15,
        _ => 0,
    }
}
