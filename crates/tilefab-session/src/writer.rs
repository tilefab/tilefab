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
///    one piece. Two bounds keep the memory in check: a line longer than 64 KiB is cut
///    into lines of at most 64 KiB, as soon as that many bytes arrived without a `\n` (the
///    cut never splits a UTF-8 character, nor an escape sequence started in its last 4 KiB,
///    and the styling starts again after it); and the lines of a `write` call larger than
///    [`output_budget`](crate::SessionOptions::output_budget) (at least 64 KiB) are
///    queued in parts of at most that size, between which another writer can come.
/// 2. **Nothing left behind.** `flush` queues the partial line, if any, as a complete line,
///    and so does dropping the writer.
/// 3. **Filtered.** Each line is decoded as UTF-8 (invalid bytes become `U+FFFD`) and
///    converted with [`Line::from_ansi`]: SGR colors are kept, every other control character
///    or escape sequence is removed. A line wider than the screen is wrapped, never cut.
/// 4. **Backpressure, never loss.** When more than
///    [`output_budget`](crate::SessionOptions::output_budget) bytes are waiting to be drawn,
///    a `write` waits for the terminal to catch up, on every thread but the session's own
///    (which never waits: its writes, a `tracing` warning raised while it draws, may exceed
///    the budget). With the parts of rule 1, the other threads never have more than the
///    budget plus one part waiting (the part let in while the total was still below it),
///    whatever they write: twice the budget, or the budget plus 64 KiB for a smaller one.
///    Nothing is dropped while the session is open. This only happens under a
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
        let mut batch = Batch::new(self.shared.budget.max(MAX_LINE_BYTES));
        let mut rest = buf;
        while !rest.is_empty() {
            if self.partial.len() >= MAX_LINE_BYTES {
                // No `\n` in sight: the partial line is a complete one (rule 1).
                let line = self.cut_partial();
                batch.push(line, &self.shared)?;
                continue;
            }
            // A `\n` right after `room` more bytes still ends a line of the maximum length.
            let room = MAX_LINE_BYTES - self.partial.len();
            let reach = rest.len().min(room + 1);
            if let Some(end) = rest[..reach].iter().position(|&byte| byte == b'\n') {
                self.partial.extend_from_slice(&rest[..end]);
                let line = decode(&std::mem::take(&mut self.partial));
                batch.push(line, &self.shared)?;
                rest = &rest[end + 1..];
            } else {
                let taken = rest.len().min(room);
                self.partial.extend_from_slice(&rest[..taken]);
                rest = &rest[taken..];
            }
        }
        batch.submit(&self.shared)?;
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

impl SessionWriter {
    /// Split the partial line, [`MAX_LINE_BYTES`] long, at [`cut_point`]: return the
    /// complete line before the cut, keep the rest as the partial line.
    fn cut_partial(&mut self) -> String {
        let rest = self.partial.split_off(cut_point(&self.partial));
        decode(&std::mem::replace(&mut self.partial, rest))
    }
}

/// Most bytes of one line: a longer one is cut (rule 1), so that output without `\n` (a
/// progress bar redrawn with `\r`, binary data) cannot grow a partial line without bound.
const MAX_LINE_BYTES: usize = 64 * 1024;
/// How far back from the cut an escape sequence is looked for (see [`cut_point`]): more than
/// an SGR or a hyperlink (`OSC 8`) needs.
const ESCAPE_WINDOW: usize = 4 * 1024;

/// Where to cut `line`, a partial line that reached [`MAX_LINE_BYTES`]: before the last ESC of
/// its last [`ESCAPE_WINDOW`] bytes, so that an escape sequence is not split into a start
/// dropped as truncated and a tail shown as text; otherwise at its end, or before its last
/// character if the next bytes complete it. Always more than 0 for a line that long.
fn cut_point(line: &[u8]) -> usize {
    let end = line.len();
    let window = end.saturating_sub(ESCAPE_WINDOW);
    if let Some(escape) = line[window..].iter().rposition(|&byte| byte == 0x1b)
        && window + escape > 0
    {
        return window + escape;
    }
    // The first byte of the last character: the others are `0b10xx_xxxx`.
    let Some(lead) = (end.saturating_sub(4)..end)
        .rev()
        .find(|&i| line[i] & 0xc0 != 0x80)
    else {
        return end;
    };
    let length = match line[lead] {
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    };
    if lead + length > end && lead > 0 {
        lead
    } else {
        end
    }
}

/// The complete lines of one `write` call, queued in parts of at most `limit` bytes (rule 1).
struct Batch {
    lines: Vec<String>,
    bytes: usize,
    limit: usize,
}

impl Batch {
    fn new(limit: usize) -> Self {
        Self {
            lines: Vec::new(),
            bytes: 0,
            limit,
        }
    }

    /// Add `line`, after queuing the lines so far if it would take the part over the limit.
    fn push(&mut self, line: String, shared: &Shared) -> io::Result<()> {
        let bytes = line.len() + 1;
        if !self.lines.is_empty() && self.bytes.saturating_add(bytes) > self.limit {
            self.submit(shared)?;
        }
        self.bytes += bytes;
        self.lines.push(line);
        Ok(())
    }

    /// Queue the lines so far, if any.
    fn submit(&mut self, shared: &Shared) -> io::Result<()> {
        self.bytes = 0;
        if self.lines.is_empty() {
            return Ok(());
        }
        shared.submit(std::mem::take(&mut self.lines))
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

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Arc;

    use super::{MAX_LINE_BYTES, SessionWriter};
    use crate::AfterClose;
    use crate::shared::{Item, Shared};

    /// A writer on a session with `budget` and no owner thread: the test thread stands for
    /// it, so that writes never wait, and the queue is read with [`parts`].
    fn writer(budget: usize) -> SessionWriter {
        let shared = Shared::new(budget, AfterClose::Discard);
        shared.owner.set(std::thread::current().id()).unwrap();
        SessionWriter::new(Arc::new(shared))
    }

    /// The lines of each part queued, in order.
    fn parts(writer: &SessionWriter) -> Vec<Vec<String>> {
        writer
            .shared
            .lock()
            .items
            .iter()
            .map(|item| match item {
                Item::Output { lines, .. } => lines.clone(),
                _ => panic!("only output is queued"),
            })
            .collect()
    }

    #[test]
    fn output_without_a_line_break_is_cut_at_the_maximum_line_length() {
        let mut out = writer(usize::MAX);
        let text = "0123456789".repeat(MAX_LINE_BYTES / 4);
        // Small writes, as `io::copy` makes them.
        for chunk in text.as_bytes().chunks(1000) {
            out.write_all(chunk).unwrap();
            assert!(out.partial.len() <= MAX_LINE_BYTES, "{}", out.partial.len());
        }
        out.flush().unwrap();
        let lines: Vec<String> = parts(&out).into_iter().flatten().collect();
        assert!(lines.iter().all(|line| line.len() <= MAX_LINE_BYTES));
        assert_eq!(lines.len(), text.len().div_ceil(MAX_LINE_BYTES));
        assert_eq!(lines.concat(), text, "nothing lost, nothing added");
    }

    #[test]
    fn a_cut_splits_neither_an_escape_sequence_nor_a_character() {
        let mut out = writer(usize::MAX);
        let before = "a".repeat(MAX_LINE_BYTES - 10);
        let colored = format!("\x1b[31m{}", "b".repeat(20));
        writeln!(out, "{before}{colored}").unwrap();
        assert_eq!(parts(&out), [vec![before, colored]]);

        let mut out = writer(usize::MAX);
        let before = "a".repeat(MAX_LINE_BYTES - 1);
        // `é` is two bytes: the first one is the last byte the line can hold.
        writeln!(out, "{before}é").unwrap();
        assert_eq!(parts(&out), [vec![before, "é".to_string()]]);
    }

    #[test]
    fn a_write_larger_than_the_budget_is_queued_in_parts() {
        let budget = 2 * MAX_LINE_BYTES;
        let mut out = writer(budget);
        let lines: Vec<String> = (0..1000).map(|i| format!("{i:04}").repeat(256)).collect();
        out.write_all(format!("{}\n", lines.join("\n")).as_bytes())
            .unwrap();
        let parts = parts(&out);
        assert!(parts.len() >= 7, "{} parts", parts.len());
        for part in &parts {
            let bytes: usize = part.iter().map(|line| line.len() + 1).sum();
            assert!(bytes <= budget, "a part of {bytes} bytes");
        }
        assert_eq!(parts.concat(), lines, "every line, in order");

        // A smaller budget: parts of 64 KiB, so that a long line still fits in one.
        let mut out = writer(10);
        out.write_all(format!("{}\n", lines.join("\n")).as_bytes())
            .unwrap();
        for part in parts_of(&out) {
            assert!(part <= MAX_LINE_BYTES, "a part of {part} bytes");
        }
    }

    /// The size of each part queued, in bytes.
    fn parts_of(writer: &SessionWriter) -> Vec<usize> {
        parts(writer)
            .iter()
            .map(|part| part.iter().map(|line| line.len() + 1).sum())
            .collect()
    }

    #[test]
    fn a_small_write_stays_one_part() {
        let mut out = writer(10);
        write!(out, "a\nb\nc\n").unwrap();
        assert_eq!(parts(&out), [vec!["a", "b", "c"]]);
    }
}
