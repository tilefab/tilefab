//! [`StatusRow`]: the rows a session draws between the output and the prompt.

use tilefab_core::buffer::Buffer;
use tilefab_core::layout::Rect;
use tilefab_core::text::Line;
#[cfg(feature = "widget")]
use tilefab_core::widget::Widget;

/// One row of the status area of a [`Session`](crate::Session): live information (a task
/// and its progress, a counter) drawn between the output and the prompt, and redrawn at every
/// frame. Set them with [`Session::set_status`](crate::Session::set_status).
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
