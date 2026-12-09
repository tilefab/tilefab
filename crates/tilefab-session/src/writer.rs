//! [`SessionWriter`]: the cloneable handle that prints above the prompt.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::sync::Arc;

use tilefab_core::is_forbidden;
use tilefab_core::layout::Size;
use tilefab_core::style::{Color, Modifier, Style};
use tilefab_core::text::Line;

use crate::shared::{Lines, Shared, line_bytes};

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
///    Lines already styled are printed with [`write_lines`](Self::write_lines), which decodes
///    nothing: this filter applies to bytes only, and the characters tilefab never shows
///    ([`tilefab_core::is_forbidden`]) are refused on every path to the screen.
/// 4. **Backpressure, never loss.** When more than
///    [`output_budget`](crate::SessionOptions::output_budget) bytes are waiting to be drawn,
///    a `write` waits for the terminal to catch up, on every thread but the session's own
///    (which never waits: its writes, a `tracing` warning raised while it draws, may exceed
///    the budget). With the parts of rule 1, the other threads never have more than the
///    budget plus one part waiting (the part let in while the total was still below it),
///    whatever they write: twice the budget, or the budget plus 64 KiB for a smaller one.
///    Nothing is dropped while the session is open. This only happens under a
///    sustained flood of output, but it can then stall a tokio worker briefly: a producer
///    that must never be slowed down by its view uses [`try_write`](Self::try_write) and
///    [`try_write_lines`](Self::try_write_lines) instead, which return an
///    [`io::ErrorKind::WouldBlock`] error rather than wait, and decides what to drop. After a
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
    /// line it queues, already converted with [`Line::from_ansi`] (styled lines are yielded
    /// unchanged). For tests of code that prints through a `SessionWriter`.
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

    /// Queue `lines` as complete lines, already styled: nothing is decoded.
    ///
    /// Each item is exactly one line, wrapped at the screen width like any other output, never
    /// split: a `\n` (or a `U+2028`, `U+2029`) inside a span does not start a new line. Nothing
    /// in the spans is interpreted: the characters tilefab never shows
    /// ([`tilefab_core::is_forbidden`]: controls, ESC included, and the unsafe format
    /// characters) are left out, on the screen and after the close.
    ///
    /// The rules of the writer apply otherwise: the lines of one call are queued together, in
    /// order with every other writer, status update and prompt change (in parts of at most
    /// [`output_budget`](crate::SessionOptions::output_budget) bytes, rule 1); a line counts
    /// in the budget for the bytes of its text plus one, its styles for nothing; the call
    /// waits like a `write` (rule 4); during and after the close, rule 5. If this writer holds
    /// a partial line, it is queued first as a complete line, as [`flush`](Write::flush)
    /// does: the order of the calls is the order on screen.
    ///
    /// ```
    /// # #[cfg(feature = "testing")]
    /// # fn main() -> std::io::Result<()> {
    /// use std::io::Write;
    ///
    /// use tilefab_core::style::{Color, Style};
    /// use tilefab_core::text::{Line, Span};
    /// use tilefab_session::SessionWriter;
    ///
    /// let (mut writer, mut lines) = SessionWriter::capture();
    /// write!(writer, "abc").unwrap();
    /// let done = Line::from(vec![
    ///     Span::styled("done", Style::new().fg(Color::Green)),
    ///     Span::raw(": 3 files"),
    /// ]);
    /// writer.write_lines([done.clone()]).unwrap();
    /// assert_eq!(lines.try_next().unwrap().spans[0].content, "abc");
    /// assert_eq!(lines.try_next().unwrap(), done);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "testing"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// The errors of a `write` after the session closed (rule 5).
    pub fn write_lines<I>(&mut self, lines: I) -> io::Result<()>
    where
        I: IntoIterator<Item = Line<'static>>,
    {
        self.flush()?;
        let mut batch = Batch::new(self.part_limit());
        for line in lines {
            batch.push(line, &self.shared)?;
        }
        batch.submit(&self.shared)
    }

    /// [`write`](Write::write), without waiting: when the write would have to wait (more
    /// than [`output_budget`](crate::SessionOptions::output_budget) bytes waiting to be drawn,
    /// or the session closing), an [`io::ErrorKind::WouldBlock`] error, and nothing written.
    ///
    /// Its rules:
    ///
    /// 1. **All or nothing.** When refused, the writer is left exactly as before the call: its
    ///    partial line is unchanged and none of `buf` is consumed.
    /// 2. **One item, no parts.** When accepted, all the complete lines of the call are queued
    ///    together, in one piece: a single call can exceed the budget by its own size, which
    ///    the caller controls. A line longer than 64 KiB is still cut (rule 1).
    /// 3. **The same test as `write`.** Refused when more than the budget is waiting at the
    ///    time of the call, which is when `write` would wait; on the session's own thread,
    ///    never refused.
    /// 4. **After the close**, the same as `write`: nothing is left to wait for (rule 5).
    ///
    /// `write` is unchanged: not waiting is a choice made at each call, never a mode of the
    /// writer.
    ///
    /// ```
    /// # #[cfg(feature = "testing")]
    /// # fn main() -> std::io::Result<()> {
    /// use std::io;
    ///
    /// use tilefab_session::SessionWriter;
    ///
    /// let (mut writer, mut lines) = SessionWriter::capture();
    /// let mut dropped = 0;
    /// match writer.try_write(b"event 1\n") {
    ///     Ok(_) => {}
    ///     Err(error) if error.kind() == io::ErrorKind::WouldBlock => dropped += 1,
    ///     Err(error) => return Err(error),
    /// }
    /// assert_eq!(lines.try_next().unwrap().spans[0].content, "event 1");
    /// assert_eq!(dropped, 0);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "testing"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::WouldBlock`] as above; after the close, the errors of `write`.
    pub fn try_write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut partial = self.partial.clone();
        let mut lines = Vec::new();
        split_lines(&mut partial, buf, |line| {
            lines.push(line);
            Ok(())
        })?;
        if !lines.is_empty() {
            self.shared.try_submit(Lines::Ansi(lines))?;
        }
        self.partial = partial;
        Ok(buf.len())
    }

    /// [`write_lines`](Self::write_lines), without waiting: an [`io::ErrorKind::WouldBlock`]
    /// error instead, and the lines dropped. The rules of [`try_write`](Self::try_write)
    /// apply: when refused, a partial line of this writer is not queued either (it stays the
    /// partial line); when accepted, the partial line and `lines` are queued as one piece.
    ///
    /// # Errors
    ///
    /// The same as [`try_write`](Self::try_write).
    pub fn try_write_lines<I>(&mut self, lines: I) -> io::Result<()>
    where
        I: IntoIterator<Item = Line<'static>>,
    {
        let mut all = Vec::new();
        if !self.partial.is_empty() {
            all.push(Line::from_ansi(&decode(&self.partial)));
        }
        all.extend(lines);
        if all.is_empty() {
            return Ok(());
        }
        self.shared.try_submit(Lines::Styled(all))?;
        self.partial.clear();
        Ok(())
    }

    /// Most bytes of one part of a call (rule 1).
    fn part_limit(&self) -> usize {
        self.shared.budget.max(MAX_LINE_BYTES)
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
        let mut batch = Batch::new(self.part_limit());
        let shared = &self.shared;
        split_lines(&mut self.partial, buf, |line| batch.push(line, shared))?;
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
        self.shared.submit(Lines::Ansi(vec![line]))
    }
}

impl Drop for SessionWriter {
    fn drop(&mut self) {
        // A `Drop` cannot report an error: `flush` does.
        let _ = self.flush();
    }
}

/// Add `buf` to the `partial` line, and hand each line it completes to `line`: those ended by
/// `\n`, and those cut at [`MAX_LINE_BYTES`] (rule 1).
fn split_lines(
    partial: &mut Vec<u8>,
    buf: &[u8],
    mut line: impl FnMut(String) -> io::Result<()>,
) -> io::Result<()> {
    let mut rest = buf;
    while !rest.is_empty() {
        if partial.len() >= MAX_LINE_BYTES {
            // No `\n` in sight: the partial line is a complete one (rule 1).
            line(cut_partial(partial))?;
            continue;
        }
        // A `\n` right after `room` more bytes still ends a line of the maximum length.
        let room = MAX_LINE_BYTES - partial.len();
        let reach = rest.len().min(room + 1);
        if let Some(end) = rest[..reach].iter().position(|&byte| byte == b'\n') {
            partial.extend_from_slice(&rest[..end]);
            line(decode(&std::mem::take(partial)))?;
            rest = &rest[end + 1..];
        } else {
            let taken = rest.len().min(room);
            partial.extend_from_slice(&rest[..taken]);
            rest = &rest[taken..];
        }
    }
    Ok(())
}

/// Split `partial`, [`MAX_LINE_BYTES`] long, at [`cut_point`]: return the complete line
/// before the cut, keep the rest as the partial line.
fn cut_partial(partial: &mut Vec<u8>) -> String {
    let rest = partial.split_off(cut_point(partial));
    decode(&std::mem::replace(partial, rest))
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

/// A line a [`Batch`] can queue: raw (`io::Write`) or already styled.
trait Queued: Sized {
    /// The bytes it counts in the budget.
    fn bytes(&self) -> usize;

    /// The content of one queue item.
    fn into_item(lines: Vec<Self>) -> Lines;
}

impl Queued for String {
    fn bytes(&self) -> usize {
        self.len() + 1
    }

    fn into_item(lines: Vec<Self>) -> Lines {
        Lines::Ansi(lines)
    }
}

impl Queued for Line<'static> {
    fn bytes(&self) -> usize {
        line_bytes(self)
    }

    fn into_item(lines: Vec<Self>) -> Lines {
        Lines::Styled(lines)
    }
}

/// The complete lines of one call, queued in parts of at most `limit` bytes (rule 1).
struct Batch<T> {
    lines: Vec<T>,
    bytes: usize,
    limit: usize,
}

impl<T: Queued> Batch<T> {
    fn new(limit: usize) -> Self {
        Self {
            lines: Vec::new(),
            bytes: 0,
            limit,
        }
    }

    /// Add `line`, after queuing the lines so far if it would take the part over the limit.
    fn push(&mut self, line: T, shared: &Shared) -> io::Result<()> {
        let bytes = line.bytes();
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
        shared.submit(T::into_item(std::mem::take(&mut self.lines)))
    }
}

/// One line, without its `\n`: UTF-8 (lossy), without a `\r` at its end.
fn decode(line: &[u8]) -> String {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    String::from_utf8_lossy(line).into_owned()
}

/// `line` as text: with SGR sequences for its styles when `styled`, plain otherwise. The
/// characters tilefab never shows ([`is_forbidden`]) are left out, as the cell layer does on
/// the screen: a styled line may hold any text.
pub(crate) fn encode_line(line: &Line<'_>, styled: bool) -> String {
    let mut out = String::new();
    let mut open = false;
    for span in &line.spans {
        let style = line.style.patch(span.style);
        if styled && (open || style != Style::new()) {
            out.push_str(&sgr(style));
            open = style != Style::new();
        }
        out.extend(span.content.chars().filter(|&c| !is_forbidden(c)));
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
    use std::io::{self, Write};
    use std::sync::Arc;

    use tilefab_core::style::{Color, Style};
    use tilefab_core::text::{Line, Span};

    use super::{MAX_LINE_BYTES, SessionWriter, encode_line};
    use crate::AfterClose;
    use crate::shared::{Item, Lines, Shared, WriterState};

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
                Item::Output {
                    lines: Lines::Ansi(lines),
                    ..
                } => lines.clone(),
                _ => panic!("only raw output is queued"),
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

    /// A writer on a session with `budget`, written from a thread that is not its owner:
    /// writes may wait, `try_write` may be refused.
    fn foreign_writer(budget: usize) -> SessionWriter {
        SessionWriter::new(Arc::new(Shared::new(budget, AfterClose::Discard)))
    }

    /// The text of each line of each item queued, raw or styled.
    fn texts(writer: &SessionWriter) -> Vec<Vec<String>> {
        writer
            .shared
            .lock()
            .items
            .iter()
            .map(|item| match item {
                Item::Output {
                    lines: Lines::Ansi(lines),
                    ..
                } => lines.clone(),
                Item::Output {
                    lines: Lines::Styled(lines),
                    ..
                } => lines.iter().map(plain).collect(),
                _ => panic!("only output is queued"),
            })
            .collect()
    }

    fn plain(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn write_lines_larger_than_the_budget_are_queued_in_parts() {
        let mut out = writer(10);
        let lines: Vec<Line<'static>> = (0..1000)
            .map(|i| Line::from(format!("{i:04}").repeat(64)))
            .collect();
        out.write_lines(lines.clone()).unwrap();
        let parts = texts(&out);
        assert!(parts.len() >= 3, "{} parts", parts.len());
        for part in &parts {
            let bytes: usize = part.iter().map(|line| line.len() + 1).sum();
            assert!(bytes <= MAX_LINE_BYTES, "a part of {bytes} bytes");
        }
        let expected: Vec<String> = lines.iter().map(plain).collect();
        assert_eq!(parts.concat(), expected, "every line, in order");
        // Styles count nothing: only the text and its `\n`.
        let styled = Line::from(vec![Span::styled("ab", Style::new().fg(Color::Red))]);
        let mut out = writer(usize::MAX);
        out.write_lines([styled]).unwrap();
        assert_eq!(out.shared.lock().bytes, 3);
    }

    #[test]
    fn write_lines_queues_the_partial_line_first_as_its_own_item() {
        let mut out = writer(usize::MAX);
        write!(out, "abc").unwrap();
        out.write_lines([Line::from("x")]).unwrap();
        writeln!(out).unwrap();
        assert_eq!(texts(&out), [vec!["abc"], vec!["x"], vec![""]]);
        // Nothing to write: only the partial line.
        write!(out, "def").unwrap();
        out.write_lines(Vec::new()).unwrap();
        assert_eq!(texts(&out).last().unwrap(), &["def"]);
        out.write_lines(Vec::new()).unwrap();
        assert_eq!(texts(&out).len(), 4, "an empty call queues nothing");
    }

    #[test]
    fn try_write_is_refused_over_the_budget_and_leaves_the_writer_as_it_was() {
        let mut out = foreign_writer(4);
        out.try_write(b"first\n").unwrap();
        assert_eq!(out.shared.lock().bytes, 6);
        // A partial line, accepted: nothing to queue.
        assert_eq!(out.try_write(b"part").unwrap(), 4);
        let error = out.try_write(b"ial\nmore").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let error = out.try_write_lines([Line::from("styled")]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(texts(&out), [vec!["first"]], "nothing queued");
        assert_eq!(out.partial, b"part", "the partial line unchanged");
        // Room again: the partial line and the styled lines go as one item.
        out.shared.release(6);
        out.try_write_lines([Line::from("styled")]).unwrap();
        assert_eq!(texts(&out)[1], ["part", "styled"]);
        assert_eq!(out.partial, b"");
    }

    #[test]
    fn an_accepted_try_write_is_one_item_whatever_its_size() {
        let mut out = foreign_writer(10);
        let lines: Vec<String> = (0..1000).map(|i| format!("{i:04}").repeat(64)).collect();
        out.try_write(format!("{}\n", lines.join("\n")).as_bytes())
            .unwrap();
        assert_eq!(texts(&out), [lines]);
        // Longer than 64 KiB: still cut.
        let mut out = foreign_writer(10);
        let long = "x".repeat(MAX_LINE_BYTES + 10);
        out.try_write(format!("{long}\n").as_bytes()).unwrap();
        let parts = texts(&out);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].len(), 2);
        assert_eq!(parts[0].concat(), long);
    }

    #[test]
    fn try_write_while_closing_and_after_the_close() {
        let mut out = foreign_writer(usize::MAX);
        out.shared.lock().writers = WriterState::Closing;
        let error = out.try_write(b"closing\n").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let error = out.try_write_lines([Line::from("closing")]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        out.shared.lock().writers = WriterState::Closed;
        let error = out.try_write(b"closed\n").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        let error = out.try_write_lines([Line::from("closed")]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(texts(&out), Vec::<Vec<String>>::new());
    }

    #[test]
    fn try_write_on_the_owner_thread_is_never_refused() {
        let mut out = writer(0);
        for i in 0..100 {
            writeln!(out, "blocking {i}").unwrap();
            out.try_write(format!("free {i}\n").as_bytes()).unwrap();
            out.try_write_lines([Line::from(format!("styled {i}"))])
                .unwrap();
        }
        assert_eq!(texts(&out).len(), 300);
        // While closing, its lines are kept for after the close.
        out.shared.lock().writers = WriterState::Closing;
        out.try_write(b"late\n").unwrap();
        assert_eq!(out.shared.lock().late.len(), 1);
    }

    #[test]
    fn encode_line_leaves_out_the_characters_never_shown() {
        let line = Line::from(vec![Span::styled(
            "a\nb\x1b[31mc\u{202E}d\u{2028}e",
            Style::new().fg(Color::Red),
        )]);
        assert_eq!(encode_line(&line, false), "ab[31mcde");
        assert_eq!(encode_line(&line, true), "\x1b[0;31mab[31mcde\x1b[0m");
    }
}
