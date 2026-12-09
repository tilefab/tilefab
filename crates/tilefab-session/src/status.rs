//! [`StatusRow`]: the rows a session draws between the output and the prompt, and
//! [`SessionStatus`]: the cloneable handle that replaces them.

use std::io;
use std::sync::Arc;

use tilefab_core::buffer::Buffer;
use tilefab_core::layout::Rect;
use tilefab_core::text::Line;
#[cfg(feature = "widget")]
use tilefab_core::widget::Widget;

use crate::shared::Lines;

/// One row of the status area of a [`Session`](crate::Session): live information (a task
/// and its progress, a counter) drawn between the output and the prompt, and redrawn at every
/// frame. Set them with [`Session::set_status`](crate::Session::set_status), or from any thread
/// or task with a [`SessionStatus`].
#[non_exhaustive]
#[derive(Debug, Clone)]
#[cfg_attr(
    feature = "widget",
    expect(
        clippy::large_enum_variant,
        reason = "a few rows at most, rebuilt by the application: boxing would only add an \
                  allocation per row"
    )
)]
pub enum StatusRow {
    /// A line of styled text, cut at the width of the screen.
    Line(Line<'static>),
    /// A line widget (`tilefab-widget`), laid out again at the width of the screen.
    #[cfg(feature = "widget")]
    Widget(tilefab_widget::LineWidget),
}

impl From<Line<'static>> for StatusRow {
    fn from(line: Line<'static>) -> Self {
        Self::Line(line)
    }
}

#[cfg(feature = "widget")]
impl From<tilefab_widget::LineWidget> for StatusRow {
    fn from(widget: tilefab_widget::LineWidget) -> Self {
        Self::Widget(widget)
    }
}

impl StatusRow {
    /// Draw the row on the first row of `area`.
    pub(crate) fn render(&self, area: Rect, buf: &mut Buffer) {
        match self {
            Self::Line(line) => line.render_to(area, buf),
            #[cfg(feature = "widget")]
            Self::Widget(widget) => widget.render(area, buf),
        }
    }
}

/// Cloneable handle replacing the status rows of a [`Session`](crate::Session):
/// `Clone + Send + Sync + 'static`, usable from any thread or task, so that background work
/// updates its rows without going through the code that awaits the input events.
///
/// Its rules:
///
/// 1. **In order with the output.** An update is queued in the same queue as the output of
///    the [`SessionWriter`](crate::SessionWriter)s: it is applied after the lines queued before
///    it, whatever thread queued them.
/// 2. **Latest wins.** [`set`](Self::set) replaces the last queued item when that item is a
///    status update without lines that the session has not taken yet; otherwise it queues a
///    new one. Pending row sets are therefore bounded by the output queued between them, which
///    the [`output_budget`](crate::SessionOptions::output_budget) already limits. No output
///    line is dropped, and neither is an update carrying lines
///    ([`print_and_set`](Self::print_and_set)).
/// 3. **Never waits for rows.** [`set`](Self::set) and [`clear`](Self::clear) never wait for
///    the terminal. [`print_and_set`](Self::print_and_set) counts its lines in the output
///    budget and waits like a writer (`SessionWriter` rule 4).
/// 4. **During and after the close.** While [`Session::finish`](crate::Session::finish)
///    restores the terminal and after the session ended, [`set`](Self::set) and
///    [`clear`](Self::clear) do nothing: a handle kept by a background task cannot grow the
///    queue of a closed session. [`print_and_set`](Self::print_and_set) treats its text like a
///    `SessionWriter` write (rule 5) and drops the rows.
/// 5. It holds no reference to the terminal: it can outlive the session.
///
/// The layout of the rows is that of [`Session::set_status`](crate::Session::set_status).
#[derive(Clone)]
pub struct SessionStatus {
    shared: Arc<crate::shared::Shared>,
}

impl SessionStatus {
    pub(crate) fn new(shared: Arc<crate::shared::Shared>) -> Self {
        Self { shared }
    }

    /// Replace the status rows from the next frame on, in order with the output queued
    /// before this call (see the rules of [`SessionStatus`]).
    pub fn set(&self, rows: Vec<StatusRow>) {
        self.shared.set_status(rows);
    }

    /// Print `text` (its lines, filtered like a [`SessionWriter`](crate::SessionWriter)'s)
    /// then replace the rows, in the same frame: the printed lines fill the rows the status
    /// area gives back, so a finished task prints its last line and leaves the status area at
    /// once, without a blank row.
    ///
    /// # Errors
    ///
    /// The errors of a `SessionWriter` write after the session closed (rule 4).
    pub fn print_and_set(&self, text: &str, rows: Vec<StatusRow>) -> io::Result<()> {
        self.shared
            .print_and_set_status(Lines::Ansi(split_lines(text)), rows)
    }

    /// [`print_and_set`](Self::print_and_set), with lines already styled: nothing is decoded,
    /// each item is one line (see [`SessionWriter::write_lines`](crate::SessionWriter::write_lines)).
    ///
    /// # Errors
    ///
    /// The errors of a `SessionWriter` write after the session closed (rule 4).
    pub fn print_lines_and_set<I>(&self, lines: I, rows: Vec<StatusRow>) -> io::Result<()>
    where
        I: IntoIterator<Item = Line<'static>>,
    {
        self.shared
            .print_and_set_status(Lines::Styled(lines.into_iter().collect()), rows)
    }

    /// Remove every status row; the same as `set(Vec::new())`.
    pub fn clear(&self) {
        self.set(Vec::new());
    }

    /// A handle not connected to a terminal, and the receiving end that yields each update.
    /// It does not coalesce: each call yields one update, so that a test can check the
    /// sequence it produced.
    ///
    /// ```
    /// use tilefab_core::text::Line;
    /// use tilefab_session::{SessionStatus, StatusRow};
    ///
    /// let (status, mut updates) = SessionStatus::capture();
    /// status.set(vec![StatusRow::Line(Line::from("indexing"))]);
    /// status.print_and_set("indexed: 3 files", Vec::new()).unwrap();
    /// assert_eq!(updates.try_next().unwrap().rows.len(), 1);
    /// let done = updates.try_next().unwrap();
    /// assert_eq!(done.lines[0].spans[0].content, "indexed: 3 files");
    /// assert!(done.rows.is_empty());
    /// assert!(updates.try_next().is_none());
    /// ```
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn capture() -> (SessionStatus, crate::testing::CapturedStatus) {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut shared = crate::shared::Shared::new(usize::MAX, crate::AfterClose::Discard);
        shared.status_capture = Some(sender);
        (
            SessionStatus::new(Arc::new(shared)),
            crate::testing::CapturedStatus::new(receiver),
        )
    }
}

impl std::fmt::Debug for SessionStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionStatus").finish_non_exhaustive()
    }
}

/// The lines of `text`: one final `\n` ignored, a `\r` before each `\n` removed.
pub(crate) fn split_lines(text: &str) -> Vec<String> {
    text.strip_suffix('\n')
        .unwrap_or(text)
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
        .collect()
}

/// How the status rows are laid out: how many are drawn, and how many are summarized on a
/// last `+n more` row. At least half the screen stays for the output: the status rows and
/// the `editor_rows` of the prompt share the other half (the prompt first).
pub(crate) fn layout(rows: usize, screen_rows: u16, editor_rows: u16) -> (usize, usize) {
    let cap = usize::from((screen_rows / 2).saturating_sub(editor_rows));
    if rows <= cap {
        (rows, 0)
    } else if cap == 0 {
        (0, rows)
    } else {
        (cap - 1, rows - (cap - 1))
    }
}

/// Rows of the viewport used by the status area (the summary row included).
pub(crate) fn height(rows: usize, screen_rows: u16, editor_rows: u16) -> u16 {
    let cap = usize::from((screen_rows / 2).saturating_sub(editor_rows));
    tilefab_core::convert::saturating_u16(rows.min(cap))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_least_half_the_screen_stays_for_the_output() {
        // 24 rows: 12 for the viewport, 1 for the prompt, 11 for the status.
        assert_eq!(layout(3, 24, 1), (3, 0));
        assert_eq!(layout(11, 24, 1), (11, 0));
        assert_eq!(layout(14, 24, 1), (10, 4), "10 rows and `+4 more`");
        assert_eq!(height(14, 24, 1), 11);
        assert_eq!(height(3, 24, 1), 3);
        // A screen too small: no status at all.
        assert_eq!(layout(3, 2, 1), (0, 3));
        assert_eq!(height(3, 2, 1), 0);
        assert_eq!(height(0, 24, 1), 0);
    }
}
