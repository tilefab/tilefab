//! Unit tests of the `Terminal` (the frame-commit model tests are in `inline_tests`).

use std::collections::VecDeque;

use super::*;
use tilefab_core::convert::saturating_u16;
use tilefab_core::style::{Color, Style};
use tilefab_core::text::Line;

fn terminal(width: u16, height: u16) -> Terminal<Vec<u8>> {
    let backend = Backend::with_fixed(Vec::new(), Size::new(width, height), Position::new(0, 0));
    Terminal::new(backend).unwrap()
}

/// Take the bytes emitted since the last call.
fn take(term: &mut Terminal<Vec<u8>>) -> String {
    let bytes = std::mem::take(term.backend_mut().writer_mut());
    String::from_utf8(bytes).unwrap()
}

#[test]
fn first_draw_writes_the_content_in_one_sync_block() {
    let mut term = terminal(6, 2);
    term.draw(|f| f.render_widget("hi", f.area())).unwrap();
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[1;1Hhi\x1b[?2026l");
}

#[test]
fn an_unchanged_frame_writes_nothing() {
    let mut term = terminal(6, 2);
    let render = |f: &mut Frame| f.render_widget("hi", f.area());
    term.draw(render).unwrap();
    take(&mut term);
    term.draw(render).unwrap();
    assert_eq!(take(&mut term), "");
}

#[test]
fn a_wide_symbol_set_in_place_without_its_continuation_is_drawn_as_a_space() {
    let mut term = terminal(4, 1);
    term.draw(|f| f.render_widget("abcd", f.area())).unwrap();
    take(&mut term);
    // `set_symbol` on the head only: printed as is, it would cover the `b` the diff
    // believes on screen.
    term.draw(|f| {
        f.render_widget("abcd", f.area());
        f.buffer_mut().get_mut(0, 0).set_symbol("界");
    })
    .unwrap();
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[1;1H \x1b[?2026l");
    assert_eq!(term.buffer().get(1, 0).symbol(), "b");
}

#[test]
fn a_continuation_copied_elsewhere_is_drawn_as_a_blank() {
    let mut term = terminal(4, 1);
    term.draw(|f| f.render_widget("界cd", f.area())).unwrap();
    take(&mut term);
    // The diff skips a continuation: without the repair, the `d` would stay on screen
    // while the terminal believes it erased.
    term.draw(|f| {
        f.render_widget("界cd", f.area());
        let continuation = f.buffer_mut().get(1, 0).clone();
        *f.buffer_mut().get_mut(3, 0) = continuation;
    })
    .unwrap();
    // A blank at the end of the row: erased, not written.
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[1;4H\x1b[K\x1b[?2026l");
}

#[test]
fn only_changed_cells_are_rewritten() {
    let mut term = terminal(6, 1);
    term.draw(|f| f.render_widget("abcdef", f.area())).unwrap();
    take(&mut term);
    term.draw(|f| f.render_widget("abXdef", f.area())).unwrap();
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[1;3HX\x1b[?2026l");
}

#[test]
fn content_that_disappears_at_the_end_of_a_row_is_erased_not_written_over() {
    let mut term = terminal(4, 1);
    term.draw(|f| f.render_widget("ab", f.area())).unwrap();
    take(&mut term);
    term.draw(|f| f.render_widget("a", f.area())).unwrap();
    // A printed space would be content for the terminal (copy and paste, scrollback).
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[1;2H\x1b[K\x1b[?2026l");
}

#[test]
fn content_that_disappears_inside_a_row_is_written_over_with_spaces() {
    let mut term = terminal(4, 1);
    term.draw(|f| f.render_widget("abc", f.area())).unwrap();
    take(&mut term);
    term.draw(|f| f.render_widget("a c", f.area())).unwrap();
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[1;2H \x1b[?2026l");
}

#[test]
fn a_blank_end_after_changed_text_is_erased_right_after_it() {
    let mut term = terminal(8, 1);
    term.draw(|f| f.render_widget("abc defg", f.area()))
        .unwrap();
    take(&mut term);
    term.draw(|f| f.render_widget("xyz", f.area())).unwrap();
    // The space at column 3 is already on screen: the erase starts there, with no move.
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[1;1Hxyz\x1b[K\x1b[?2026l");
}

#[test]
fn a_styled_blank_end_is_written_and_the_erase_comes_at_the_default_style() {
    let mut term = terminal(6, 1);
    term.draw(|f| f.render_widget("abcdef", f.area())).unwrap();
    take(&mut term);
    term.draw(|f| {
        f.buffer_mut()
            .set_string(0, 0, "a ", Style::default().bg(Color::Blue));
    })
    .unwrap();
    // The blue blank is content; the erase after it must not fill with blue.
    assert_eq!(
        take(&mut term),
        "\x1b[?2026h\x1b[1;1H\x1b[48;5;4ma \x1b[0m\x1b[K\x1b[?2026l"
    );
}

#[test]
fn a_wide_character_ending_a_row_keeps_its_continuation() {
    let mut term = terminal(4, 1);
    term.draw(|f| f.render_widget("abcd", f.area())).unwrap();
    take(&mut term);
    term.draw(|f| f.render_widget("ab界", f.area())).unwrap();
    // The continuation in the last column is not a blank: nothing to erase.
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[1;3H界\x1b[?2026l");
}

#[test]
fn cursor_is_hidden_by_default_and_shown_then_hidden_on_request() {
    let mut term = terminal(6, 2);
    term.draw(|_| {}).unwrap();
    assert_eq!(take(&mut term), "");

    term.draw(|f| f.set_cursor_position((2, 1))).unwrap();
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[?25h\x1b[2;3H\x1b[?2026l");

    // Same position, nothing to redraw: no cursor sequence, nothing at all.
    term.draw(|f| f.set_cursor_position((2, 1))).unwrap();
    assert_eq!(take(&mut term), "");

    term.draw(|_| {}).unwrap();
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[?25l\x1b[?2026l");
}

#[test]
fn cursor_is_replaced_after_cells_were_written() {
    let mut term = terminal(6, 1);
    term.draw(|f| f.set_cursor_position((0, 0))).unwrap();
    take(&mut term);
    term.draw(|f| {
        f.render_widget("x", f.area());
        f.set_cursor_position((0, 0));
    })
    .unwrap();
    // Writing `x` at (0,0) leaves the cursor at (1,0): move it back to (0,0).
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[1;1Hx\x1b[1;1H\x1b[?2026l");
}

#[test]
fn resize_clears_the_screen_and_redraws_everything() {
    let mut term = terminal(4, 1);
    let render = |f: &mut Frame| f.render_widget("abcd", f.area());
    term.draw(render).unwrap();
    take(&mut term);

    term.backend_mut().set_fixed_size(Size::new(6, 2));
    term.draw(render).unwrap();
    assert_eq!(term.area(), Rect::new(0, 0, 6, 2));
    // Cursor at (0,0), full clear, then all the content.
    assert_eq!(
        take(&mut term),
        "\x1b[?2026h\x1b[1;1H\x1b[2J\x1b[1;1Habcd\x1b[?2026l"
    );
}

#[test]
fn clear_forces_a_full_redraw() {
    let mut term = terminal(3, 1);
    let render = |f: &mut Frame| f.render_widget("abc", f.area());
    term.draw(render).unwrap();
    take(&mut term);
    term.clear().unwrap();
    assert_eq!(take(&mut term), "\x1b[1;1H\x1b[2J");
    term.draw(render).unwrap();
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[1;1Habc\x1b[?2026l");
}

#[test]
fn frame_exposes_the_area_and_the_buffer() {
    let mut term = terminal(5, 3);
    term.draw(|f| {
        assert_eq!(f.area(), Rect::new(0, 0, 5, 3));
        f.buffer_mut().set_string(0, 0, "z", Style::default());
    })
    .unwrap();
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[1;1Hz\x1b[?2026l");
}

#[test]
fn insert_before_is_ignored_while_the_known_width_is_zero() {
    let backend = Backend::with_fixed(Vec::new(), Size::new(0, 10), Position::new(0, 0));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(2),
            scroll_mode: ScrollMode::Region,
        },
    )
    .unwrap();
    term.draw(|_| {}).unwrap();
    // No buffer to render into: the caller keeps the line (see `queue_output`).
    term.insert_before(1, |b| {
        "lost".render(b.area(), b);
    });
    term.backend_mut().set_fixed_size(Size::new(10, 10));
    term.draw(|_| {}).unwrap();
    assert!(!take(&mut term).contains("lost"));
}

#[test]
fn wide_character_clipped_by_a_narrower_screen_is_replaced() {
    let backend = Backend::with_fixed(Vec::new(), Size::new(4, 10), Position::new(0, 0));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(2),
            scroll_mode: ScrollMode::Region,
        },
    )
    .unwrap();
    term.draw(|_| {}).unwrap();
    // At width 4, "ab漢" fills the row: the wide character takes columns 2 and 3.
    term.insert_before(1, |b| {
        "ab漢".render(b.area(), b);
    });
    take(&mut term);
    // The screen narrows to 3 columns before the line is applied: half of the wide
    // character would be cut off, so it is not written.
    term.backend_mut().set_fixed_size(Size::new(3, 10));
    term.draw(|_| {}).unwrap();
    let out = take(&mut term);
    assert!(out.contains("ab"), "line lost: {out:?}");
    assert!(
        !out.contains('漢'),
        "clipped wide character written: {out:?}"
    );
}

#[test]
fn frame_renders_stateful_widgets_and_updates_their_state() {
    /// Draws the number of times it was rendered, then increments it.
    struct Counter;
    impl StatefulWidget for Counter {
        type State = u32;
        fn render(self, area: Rect, buf: &mut Buffer, state: &mut u32) {
            *state += 1;
            state.to_string().as_str().render(area, buf);
        }
    }
    let mut term = terminal(4, 2);
    let mut state = 6;
    term.draw(|frame| frame.render_stateful_widget(Counter, frame.area(), &mut state))
        .unwrap();
    assert_eq!(
        state, 7,
        "the frame passes the caller's state to the widget"
    );
    assert_eq!(*term.buffer(), Buffer::with_lines(["7   ", "    "]));
}

#[test]
fn a_line_kept_at_zero_width_survives_an_insertion_during_that_time() {
    let backend = Backend::with_fixed(Vec::new(), Size::new(10, 10), Position::new(0, 0));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(2),
            scroll_mode: ScrollMode::Region,
        },
    )
    .unwrap();
    term.draw(|_| {}).unwrap();
    term.insert_before(1, |b| {
        "kept-line".render(b.area(), b);
    });
    term.backend_mut().set_fixed_size(Size::new(0, 10));
    term.draw(|_| {}).unwrap();
    // While the width is 0, a new insertion is ignored, and must not disturb the line
    // already kept (its width is still that of the screen when it was queued).
    term.insert_before(1, |b| {
        "ignored".render(b.area(), b);
    });
    take(&mut term);
    term.backend_mut().set_fixed_size(Size::new(10, 10));
    term.draw(|_| {}).unwrap();
    let out = take(&mut term);
    // No space in the text: the diff skips unchanged cells, so a space would split it.
    assert!(
        out.contains("kept-line"),
        "kept line garbled or lost: {out:?}"
    );
    assert!(!out.contains("ignored"));
}

/// An inline terminal on a 10x`rows` screen, viewport `height` rows, first frame drawn.
fn inline_terminal(rows: u16, height: u16) -> Terminal<Vec<u8>> {
    let backend = Backend::with_fixed(Vec::new(), Size::new(10, rows), Position::new(0, 0));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(height),
            scroll_mode: ScrollMode::Region,
        },
    )
    .unwrap();
    term.draw(|_| {}).unwrap();
    take(&mut term);
    term
}

/// Queue `count` one-row lines labelled `#0`, `#1`…, from `first`.
/// [`inline_terminal`] in `mode`, its viewport moved to the bottom of the screen by
/// enough log lines (so that the next one scrolls, with `top >= 2`).
fn at_bottom(mode: ScrollMode, rows: u16, height: u16) -> Terminal<Vec<u8>> {
    let mut term = inline_terminal(rows, height);
    term.scroll_mode = mode;
    insert_numbered(&mut term, 0, usize::from(rows));
    term.draw(|_| {}).unwrap();
    assert_eq!(term.area().bottom(), rows, "not at the bottom");
    take(&mut term);
    term
}

/// Whether `out` sets a scroll region (`CSI top ; bottom r`, not the reset `CSI r`).
fn sets_a_scroll_region(out: &str) -> bool {
    out.split("\x1b[").any(|seq| {
        seq.split_once('r').is_some_and(|(params, _)| {
            params.contains(';') && params.chars().all(|c| c.is_ascii_digit() || c == ';')
        })
    })
}

#[test]
fn each_scroll_mode_makes_room_its_own_way() {
    for mode in [ScrollMode::Screen, ScrollMode::Region, ScrollMode::Fallback] {
        let mut term = at_bottom(mode, 10, 3);
        assert!(term.area().y >= 2);
        insert_numbered(&mut term, 50, 1);
        term.draw(|_| {}).unwrap();
        let out = take(&mut term);
        assert!(out.contains("#50"), "{mode:?}: {out:?}");
        assert_eq!(
            sets_a_scroll_region(&out),
            mode == ScrollMode::Region,
            "{mode:?}: {out:?}"
        );
        // `Fallback` clears the 3 rows of the old viewport before scrolling; `Screen`
        // and `Region` clear nothing.
        let cleared = out.matches("\x1b[2K").count();
        let expected = if mode == ScrollMode::Fallback { 3 } else { 0 };
        assert_eq!(cleared, expected, "{mode:?}: {out:?}");
    }
}

#[test]
fn the_cursor_is_placed_again_after_a_scroll_that_writes_nothing() {
    // A blank line inserted under a blank viewport: the screen scrolls, nothing differs,
    // but the real cursor moved, so it is placed again where the frame wants it.
    for mode in [ScrollMode::Screen, ScrollMode::Region, ScrollMode::Fallback] {
        let mut term = at_bottom(mode, 10, 3);
        let top = term.area().y;
        let blank = |f: &mut Frame| {
            f.buffer_mut().reset();
            f.set_cursor_position((2, top));
        };
        term.draw(blank).unwrap();
        take(&mut term);
        term.insert_before(1, |_| {});
        term.draw(blank).unwrap();
        let out = take(&mut term);
        // Line feeds on the last row leave the real row known: the cursor goes back up
        // relatively. A scroll region homes the cursor: it is placed again absolutely.
        let wanted = match mode {
            ScrollMode::Region => format!("\x1b[{};3H", top + 1),
            _ => "\x1b[2A\x1b[3G".to_string(),
        };
        assert!(
            out.ends_with(&format!("{wanted}\x1b[?2026l")),
            "{mode:?}: {out:?}"
        );
    }
}

#[test]
fn a_frame_in_place_swaps_the_buffers() {
    // The fast path of `commit`: the frame is diffed against `previous`, then the two
    // buffers are swapped, so `next` holds the frame before it.
    let mut term = inline_terminal(10, 2);
    term.draw(|f| f.render_widget("one", f.area())).unwrap();
    term.draw(|f| f.render_widget("two", f.area())).unwrap();
    assert_eq!(term.buffer().lines()[0].trim_end(), "two");
    assert_eq!(
        term.next.lines()[0].trim_end(),
        "one",
        "not diffed in place"
    );
    // With a line inserted, the general path: `next` holds the frame drawn.
    insert_numbered(&mut term, 0, 1);
    term.draw(|f| f.render_widget("three", f.area())).unwrap();
    assert_eq!(term.next.lines()[0].trim_end(), "three");
}

fn insert_numbered(term: &mut Terminal<Vec<u8>>, first: usize, count: usize) {
    for n in first..first + count {
        term.insert_before(1, |b| {
            format!("#{n}").as_str().render(b.area(), b);
        });
    }
}

#[test]
fn lines_wait_while_the_viewport_fills_the_screen() {
    let mut term = inline_terminal(3, 3);
    insert_numbered(&mut term, 0, 2);
    term.draw(|_| {}).unwrap();
    term.draw(|_| {}).unwrap();
    let out = take(&mut term);
    assert!(
        !out.contains("#0") && !out.contains("#1"),
        "no room, yet written: {out:?}"
    );
    // Room again: both lines are written, exactly once.
    term.set_height(1);
    term.draw(|_| {}).unwrap();
    let out = take(&mut term);
    assert!(
        out.contains("#0") && out.contains("#1"),
        "pending lines lost: {out:?}"
    );
    term.draw(|_| {}).unwrap();
    assert!(
        !take(&mut term).contains('#'),
        "pending lines written twice"
    );
}

#[test]
fn inserted_lines_with_a_broken_wide_pair_are_repaired() {
    let mut term = inline_terminal(3, 1);
    term.insert_before(1, |buf| {
        buf.set_string(0, 0, "abc", Style::default());
        buf.get_mut(0, 0).set_symbol("界");
    });
    assert_eq!(term.pending[0].symbol(), " ");
    assert_eq!(term.pending[1].symbol(), "b");
}

#[test]
fn a_tall_insert_renders_no_more_rows_than_are_kept() {
    let mut term = inline_terminal(3, 1);
    let mut rows = 0;
    term.insert_before(u16::MAX, |buf| rows = buf.area().height);
    assert_eq!(usize::from(rows), MAX_PENDING_LINES);
    assert_eq!(term.pending.len(), MAX_PENDING_LINES * 10);
    assert!(term.pending_overflowed, "the dropped rows are not reported");
}

#[test]
fn lines_waiting_for_room_are_limited_to_the_newest() {
    let mut term = inline_terminal(3, 3);
    insert_numbered(&mut term, 0, MAX_PENDING_LINES + 5);
    term.draw(|_| {}).unwrap();
    assert_eq!(term.pending.len(), MAX_PENDING_LINES * 10);
    assert_eq!(term.pending[0].symbol(), "#");
    assert_eq!(
        term.pending[1].symbol(),
        "5",
        "the oldest lines are dropped first"
    );
    assert!(term.pending_overflowed);
    // Applied once there is room; the next overflow warns again.
    term.set_height(1);
    term.draw(|_| {}).unwrap();
    assert!(term.pending.is_empty(), "pending lines not applied");
    assert!(!term.pending_overflowed);
}

/// An inline terminal of `width` × `rows` with a viewport of `height` rows, drawn once.
fn sized_inline(width: u16, rows: u16, height: u16) -> Terminal<Vec<u8>> {
    let backend = Backend::with_fixed(Vec::new(), Size::new(width, rows), Position::new(0, 0));
    let options = TerminalOptions::default().viewport(Viewport::Inline(height));
    let mut term = Terminal::with_options(backend, options).unwrap();
    term.draw(|_| {}).unwrap();
    take(&mut term);
    term
}

fn numbered_rows(range: std::ops::Range<usize>) -> VecDeque<Line<'static>> {
    range.map(|n| Line::from(format!("<{n}>"))).collect()
}

/// Where each `<n>` of `range` first appears in `out`, asserting that it does.
fn positions(out: &str, range: std::ops::Range<usize>) -> Vec<usize> {
    range
        .map(|n| {
            out.find(&format!("<{n}>"))
                .unwrap_or_else(|| panic!("row {n} lost"))
        })
        .collect()
}

#[test]
fn insert_rows_loses_no_row_of_a_long_report() {
    let mut term = sized_inline(80, 24, 1);
    let mut queue = numbered_rows(0..5000);
    let mut out = String::new();
    while !queue.is_empty() {
        assert!(term.insert_rows(&mut queue) > 0, "no progress");
        term.draw(|_| {}).unwrap();
        assert_eq!(term.pending_room(), MAX_PENDING_LINES, "rows left pending");
        out.push_str(&take(&mut term));
    }
    let found = positions(&out, 0..5000);
    assert!(found.is_sorted(), "rows out of order");
    assert_eq!(term.take_dropped_rows(), 0);
}

#[test]
fn insert_rows_waits_while_the_viewport_fills_the_screen() {
    let mut term = sized_inline(10, 5, 5);
    let mut queue = numbered_rows(0..1500);
    assert_eq!(term.insert_rows(&mut queue), MAX_PENDING_LINES);
    assert_eq!(term.pending_room(), 0);
    term.draw(|_| {}).unwrap();
    assert_eq!(term.pending_room(), 0, "no room on screen: the rows wait");
    assert_eq!(term.insert_rows(&mut queue), 0);
    assert_eq!(queue.len(), 500);
    assert_eq!(term.take_dropped_rows(), 0);
    // A smaller viewport lets them through, in order.
    term.set_height(1);
    let mut out = String::new();
    while !queue.is_empty() || term.pending_rows() > 0 {
        term.draw(|_| {}).unwrap();
        out.push_str(&take(&mut term));
        term.insert_rows(&mut queue);
    }
    assert!(positions(&out, 0..1500).is_sorted(), "rows out of order");
    assert_eq!(term.take_dropped_rows(), 0);
}

#[test]
fn a_row_wider_than_the_screen_is_wrapped_again_not_cut() {
    let mut term = sized_inline(80, 24, 1);
    let text = "x".repeat(60);
    let mut queue = VecDeque::from([Line::from(text.clone())]);
    term.backend_mut().set_fixed_size(Size::new(40, 24));
    term.draw(|_| {}).unwrap();
    assert_eq!(term.insert_rows(&mut queue), 2);
    assert_eq!(term.pending_rows(), 2);
    let row = |r: usize| -> String {
        term.pending[r * 40..(r + 1) * 40]
            .iter()
            .map(Cell::symbol)
            .collect()
    };
    assert_eq!(format!("{}{}", row(0), row(1)).trim_end(), text);
}

#[test]
fn insert_lines_drops_the_oldest_rows_and_counts_them() {
    let mut term = inline_terminal(3, 1);
    term.insert_lines((0..MAX_PENDING_LINES + 5).map(|n| format!("#{n}")));
    assert_eq!(term.take_dropped_rows(), 5);
    assert_eq!(term.take_dropped_rows(), 0, "taken once");
    assert_eq!(term.pending[0].symbol(), "#");
    assert_eq!(term.pending[1].symbol(), "5", "the oldest rows are dropped");
    // The pending limit counts too.
    insert_numbered(&mut term, 0, 3);
    assert_eq!(term.take_dropped_rows(), 3);
    // And the rows `insert_before` cannot render.
    term.insert_before(saturating_u16(MAX_PENDING_LINES + 2), |_| {});
    assert_eq!(term.take_dropped_rows(), MAX_PENDING_LINES + 2);
}

#[test]
fn there_is_no_room_in_fullscreen_or_without_columns() {
    let mut term = terminal(10, 5);
    assert_eq!(term.pending_room(), 0);
    let mut queue = numbered_rows(0..3);
    assert_eq!(term.insert_rows(&mut queue), 0);
    assert_eq!(queue.len(), 3, "rows kept");
    let mut term = sized_inline(10, 5, 1);
    term.backend_mut().set_fixed_size(Size::new(0, 5));
    term.draw(|_| {}).unwrap();
    assert_eq!(term.pending_room(), 0);
    assert_eq!(term.insert_rows(&mut queue), 0);
    term.insert_lines(["a", "b"]);
    assert_eq!(term.take_dropped_rows(), 2);
}

/// Draw `text` on the first row of the viewport.
fn draw_text(term: &mut Terminal<Vec<u8>>, text: &str) {
    term.draw(|frame| {
        let area = frame.area();
        frame
            .buffer_mut()
            .set_string(area.x, area.y, text, Style::new());
    })
    .unwrap();
}

#[test]
fn clear_screen_writes_the_pending_rows_then_erases_and_draws_at_the_top() {
    for mode in [ScrollMode::Screen, ScrollMode::Region, ScrollMode::Fallback] {
        let mut term = at_bottom(mode, 10, 2);
        insert_numbered(&mut term, 100, 3);
        term.clear_screen();
        assert!(take(&mut term).is_empty(), "{mode:?}: written before draw");
        draw_text(&mut term, "prompt");
        let out = take(&mut term);
        let erase = out
            .find("\x1b[2J")
            .unwrap_or_else(|| panic!("{mode:?}: no erase"));
        assert!(
            out.find("#102").is_some_and(|i| i < erase),
            "{mode:?}: rows not written first"
        );
        let prompt = out.rfind("prompt").expect("viewport not drawn");
        assert!(
            prompt > erase,
            "{mode:?}: viewport not redrawn after the erase"
        );
        assert_eq!(term.area().y, 0, "{mode:?}: viewport not at the top");
        assert_eq!(term.pending_rows(), 0);
        // The next frame only writes what changed.
        draw_text(&mut term, "prompt");
        let out = take(&mut term);
        assert!(
            !out.contains("prompt") && !out.contains("\x1b[2J"),
            "{mode:?}: {out:?}"
        );
        draw_text(&mut term, "prompX");
        let out = take(&mut term);
        assert!(
            out.contains('X') && !out.contains("promp"),
            "{mode:?}: {out:?}"
        );
        // Further output grows the viewport downwards, then scrolls at the bottom.
        insert_numbered(&mut term, 200, 3);
        draw_text(&mut term, "prompt");
        assert_eq!(term.area().y, 3, "{mode:?}");
        insert_numbered(&mut term, 300, 10);
        draw_text(&mut term, "prompt");
        assert_eq!(
            term.area().bottom(),
            10,
            "{mode:?}: not anchored at the bottom"
        );
    }
}

#[test]
fn rows_queued_after_clear_screen_appear_below_the_top() {
    let mut term = at_bottom(ScrollMode::Screen, 10, 1);
    term.clear_screen();
    insert_numbered(&mut term, 100, 2);
    draw_text(&mut term, "prompt");
    let out = take(&mut term);
    let erase = out.find("\x1b[2J").expect("no erase");
    assert!(out.rfind("#100").is_some_and(|i| i > erase), "{out:?}");
    assert_eq!(term.area().y, 2, "two rows above the viewport");
}

#[test]
fn clear_screen_waits_while_the_rows_before_it_have_no_room() {
    let mut term = inline_terminal(5, 5);
    insert_numbered(&mut term, 0, 2);
    term.clear_screen();
    term.draw(|_| {}).unwrap();
    assert!(
        !take(&mut term).contains("\x1b[2J"),
        "rows before the clear lost"
    );
    term.set_height(1);
    term.draw(|_| {}).unwrap();
    let out = take(&mut term);
    let erase = out
        .find("\x1b[2J")
        .expect("clear not applied once there is room");
    assert!(out.find("#1").is_some_and(|i| i < erase));
    // Without rows before it, it is applied at once.
    let mut term = inline_terminal(5, 5);
    term.clear_screen();
    term.draw(|_| {}).unwrap();
    assert!(take(&mut term).contains("\x1b[2J"));
}

#[test]
fn clear_screen_in_fullscreen_redraws_everything() {
    let mut term = terminal(10, 3);
    draw_text(&mut term, "abc");
    take(&mut term);
    term.clear_screen();
    draw_text(&mut term, "abc");
    let out = take(&mut term);
    assert!(out.contains("\x1b[2J") && out.contains("abc"), "{out:?}");
}

#[test]
fn a_large_batch_is_applied_in_full_when_there_is_room() {
    let mut term = inline_terminal(5, 1);
    insert_numbered(&mut term, 0, MAX_PENDING_LINES);
    term.draw(|_| {}).unwrap();
    let out = take(&mut term);
    assert!(
        out.contains("#0") && out.contains("#999"),
        "batch truncated"
    );
    assert!(term.pending.is_empty(), "lines left pending");
}

#[test]
fn pending_lines_are_kept_while_the_width_is_zero() {
    let backend = Backend::with_fixed(Vec::new(), Size::new(10, 10), Position::new(0, 0));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(2),
            scroll_mode: ScrollMode::Region,
        },
    )
    .unwrap();
    term.draw(|_| {}).unwrap();
    term.insert_before(1, |b| {
        "log".render(b.area(), b);
    });
    // The screen loses all its columns between `insert_before` and `draw`: no panic
    // (width 0 from crossterm), and the line is not lost.
    term.backend_mut().set_fixed_size(Size::new(0, 10));
    term.draw(|_| {}).unwrap();
    assert_eq!(term.area().width, 0);
    // Still kept after several frames at width 0.
    term.draw(|_| {}).unwrap();
    take(&mut term);
    // Columns again: the line is written, exactly once.
    term.backend_mut().set_fixed_size(Size::new(10, 10));
    term.draw(|_| {}).unwrap();
    assert!(take(&mut term).contains("log"), "pending line lost");
    term.draw(|_| {}).unwrap();
    assert!(
        !take(&mut term).contains("log"),
        "pending line written twice"
    );
}

#[test]
fn inline_draw_on_a_screen_without_rows_does_not_panic() {
    let backend = Backend::with_fixed(Vec::new(), Size::new(10, 0), Position::new(0, 0));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(1),
            ..TerminalOptions::default()
        },
    )
    .unwrap();
    term.insert_before(1, |b| {
        b.set_string(0, 0, "kept", Style::new());
    });
    take(&mut term);
    let mut rendered = false;
    term.draw(|_| rendered = true).unwrap();
    term.draw(|_| rendered = true).unwrap();
    assert!(!rendered, "a frame was rendered on a screen with no rows");
    // Nothing at all: no scrolling, no cell written, no erase.
    assert_eq!(take(&mut term), "");
}

#[test]
fn rows_coming_back_after_zero_restore_the_viewport_and_pending_lines() {
    let backend = Backend::with_fixed(Vec::new(), Size::new(10, 10), Position::new(0, 0));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(2),
            scroll_mode: ScrollMode::Region,
        },
    )
    .unwrap();
    term.draw(|_| {}).unwrap();
    term.insert_before(1, |b| {
        "kept-line".render(b.area(), b);
    });
    take(&mut term);
    term.backend_mut().set_fixed_size(Size::new(10, 0));
    term.draw(|_| {}).unwrap();
    term.draw(|_| {}).unwrap();
    // Nothing written with no rows, and above all nothing erased: the terminal may
    // still display its rows, logs included.
    assert_eq!(take(&mut term), "", "output on a screen with no rows");

    term.backend_mut().set_fixed_size(Size::new(10, 10));
    term.draw(|f| f.render_widget("ui", f.area())).unwrap();
    let out = take(&mut term);
    assert!(out.contains("kept-line"), "pending line lost: {out:?}");
    assert!(out.contains("ui"), "viewport not redrawn: {out:?}");
    assert_eq!(term.area().height, 2, "viewport height not restored");
    assert!(term.area().bottom() <= 10, "viewport off screen");
}

#[test]
fn set_height_and_insert_before_do_nothing_in_fullscreen() {
    let mut term = terminal(5, 3);
    term.set_height(1);
    term.insert_before(1, |b| {
        b.set_string(0, 0, "x", Style::default());
    });
    // Nothing is queued either: lines kept here would never be applied.
    assert!(term.pending.is_empty(), "lines queued in fullscreen mode");
    term.draw(|_| {}).unwrap();
    assert_eq!(take(&mut term), "");
    assert_eq!(term.area(), Rect::new(0, 0, 5, 3));
}

#[test]
fn a_replaced_buffer_in_fullscreen_is_an_error_not_a_panic() {
    let mut term = terminal(6, 2);
    term.draw(|f| f.render_widget("hi", f.area())).unwrap();
    take(&mut term);
    let error = term
        .draw(|f| *f.buffer_mut() = Buffer::empty(Rect::new(0, 0, 3, 1)))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    // The frame is drawn blank: "hi" is erased, in a closed synchronized block.
    assert_eq!(take(&mut term), "\x1b[?2026h\x1b[1;1H\x1b[K\x1b[?2026l");
    // The next frame draws normally.
    term.draw(|f| f.render_widget("ok", f.area())).unwrap();
    assert_eq!(*term.buffer(), Buffer::with_lines(["ok    ", "      "]));
}

#[test]
fn a_buffer_reset_to_another_area_inline_is_an_error_not_a_panic() {
    let backend = Backend::with_fixed(Vec::new(), Size::new(10, 10), Position::new(0, 0));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(2),
            scroll_mode: ScrollMode::Region,
        },
    )
    .unwrap();
    term.draw(|_| {}).unwrap();
    term.insert_before(1, |b| {
        "kept-line".render(b.area(), b);
    });
    let error = term
        .draw(|f| f.buffer_mut().reset_to(Rect::new(0, 0, 3, 1)))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    // The inserted line was still applied, and the viewport is consistent.
    assert!(take(&mut term).contains("kept-line"));
    assert_eq!(term.area(), Rect::new(0, 1, 10, 2));
    term.draw(|f| f.render_widget("ui", f.area())).unwrap();
    assert!(take(&mut term).contains("ui"));
}

#[test]
fn insert_before_ignores_lines_whose_buffer_area_was_changed() {
    let backend = Backend::with_fixed(Vec::new(), Size::new(10, 10), Position::new(0, 0));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(2),
            scroll_mode: ScrollMode::Region,
        },
    )
    .unwrap();
    term.draw(|_| {}).unwrap();
    term.insert_before(1, |b| {
        *b = Buffer::with_lines(["changed-area"]);
    });
    take(&mut term);
    term.draw(|_| {}).unwrap();
    assert!(!take(&mut term).contains("changed"), "lines not ignored");
    assert_eq!(term.area(), Rect::new(0, 0, 10, 2), "viewport moved");
}

#[test]
fn lines_kept_at_zero_rows_take_the_new_width_of_the_next_insertion() {
    // Found by proptest: the draw that discovers a screen with no rows also changes the
    // known width, while it keeps a line queued at the old width.
    let backend = Backend::with_fixed(Vec::new(), Size::new(14, 9), Position::new(0, 0));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(2),
            scroll_mode: ScrollMode::Region,
        },
    )
    .unwrap();
    term.draw(|_| {}).unwrap();
    term.backend_mut().set_fixed_size(Size::new(6, 0));
    term.insert_before(1, |b| {
        "first-line".render(b.area(), b);
    });
    term.draw(|_| {}).unwrap();
    // Queued at width 6, after one at width 14: no panic, and both are written.
    term.insert_before(1, |b| {
        "second".render(b.area(), b);
    });
    take(&mut term);
    term.backend_mut().set_fixed_size(Size::new(6, 9));
    term.draw(|_| {}).unwrap();
    let out = take(&mut term);
    assert!(out.contains("first-"), "first line lost: {out:?}");
    assert!(out.contains("second"), "second line lost: {out:?}");
    assert!(
        !out.contains("line"),
        "first line not cut to 6 columns: {out:?}"
    );
}
#[test]
fn insert_before_alone_keeps_the_pending_lines_bounded() {
    let mut term = inline_terminal(3, 3);
    insert_numbered(&mut term, 0, 3 * MAX_PENDING_LINES);
    assert_eq!(term.pending.len() / term.pending_width, MAX_PENDING_LINES);
    assert!(term.pending_overflowed);
}

/// An inline terminal on a fixed screen, without the first draw.
fn placed(size: Size, cursor: Position, height: u16) -> Terminal<Vec<u8>> {
    let backend = Backend::with_fixed(Vec::new(), size, cursor);
    Terminal::with_options(
        backend,
        TerminalOptions::default().viewport(Viewport::Inline(height)),
    )
    .unwrap()
}

#[test]
fn the_initial_placement_does_not_overflow_at_extreme_sizes() {
    let cases = [
        (Size::new(2, 65535), Position::new(1, 0), 65535),
        (Size::new(2, 65535), Position::new(0, 65534), 3),
        (Size::new(2, 65535), Position::new(1, 65534), 3),
        (Size::new(2, 65535), Position::new(1, 65535), 65535),
        // A cursor reported below the screen.
        (Size::new(2, 10), Position::new(1, 400), 3),
    ];
    for (size, cursor, height) in cases {
        let term = placed(size, cursor, height);
        let area = term.area();
        assert!(
            area.bottom() <= size.height,
            "{size:?} {cursor:?} {height}: {area:?}"
        );
        // A viewport is at most `MAX_SCREEN_HEIGHT` rows tall.
        let expected = height.min(size.height).min(MAX_SCREEN_HEIGHT);
        assert_eq!(area.height, expected, "{size:?} {cursor:?}");
    }
}

#[test]
fn a_huge_screen_is_drawn_in_its_capped_part() {
    let huge = Size::new(u16::MAX, u16::MAX);
    // Fullscreen: both dimensions capped, from the start and after a resize.
    let backend = Backend::with_fixed(Vec::new(), huge, Position::new(0, 0));
    let mut term = Terminal::new(backend).unwrap();
    assert_eq!(
        term.area(),
        Rect::new(0, 0, MAX_SCREEN_WIDTH, MAX_SCREEN_HEIGHT)
    );
    term.backend_mut().set_fixed_size(Size::new(80, 24));
    term.draw(|_| {}).unwrap();
    term.backend_mut().set_fixed_size(huge);
    term.draw(|f| {
        assert_eq!(
            f.area(),
            Rect::new(0, 0, MAX_SCREEN_WIDTH, MAX_SCREEN_HEIGHT)
        );
    })
    .unwrap();
    assert_eq!(term.buffer().area(), term.area());

    // Inline: the width capped, the real height kept for the placement, and the viewport
    // at most `MAX_SCREEN_HEIGHT` rows.
    let backend = Backend::with_fixed(Vec::new(), huge, Position::new(0, 0));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions::default().viewport(Viewport::Inline(u16::MAX)),
    )
    .unwrap();
    assert_eq!(term.area().width, MAX_SCREEN_WIDTH);
    assert_eq!(term.area().height, MAX_SCREEN_HEIGHT);
    term.set_height(u16::MAX);
    term.insert_before(1, |buf| assert_eq!(buf.area().width, MAX_SCREEN_WIDTH));
    term.draw(|f| assert_eq!(f.area().height, MAX_SCREEN_HEIGHT))
        .unwrap();
    assert!(term.area().bottom() <= huge.height);
}

/// A writer that fails once, when its output would pass `fail_at` bytes, then works.
struct FailOnce {
    bytes: Vec<u8>,
    fail_at: Option<usize>,
}

impl Write for FailOnce {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(at) = self.fail_at
            && self.bytes.len() + buf.len() > at
        {
            self.fail_at = None;
            return Err(io::Error::other("injected failure"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What closes an interrupted frame: the scroll region reset (the cursor saved around it,
/// since `ESC[r` moves it), then the end of the synchronized update.
const CLOSING: &[u8] = b"\x1b7\x1b[r\x1b8\x1b[?2026l";

fn failing_terminal() -> Terminal<FailOnce> {
    failing_terminal_in(ScrollMode::default())
}

fn failing_terminal_in(mode: ScrollMode) -> Terminal<FailOnce> {
    let writer = FailOnce {
        bytes: Vec::new(),
        fail_at: None,
    };
    let backend = Backend::with_fixed(writer, Size::new(10, 6), Position::new(0, 5));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions::default()
            .viewport(Viewport::Inline(2))
            .scroll_mode(mode),
    )
    .unwrap();
    term.draw(|_| {}).unwrap();
    term
}

#[test]
fn a_write_error_in_a_frame_closes_the_synchronized_update() {
    for offset in [1, 8, 20, 40] {
        let mut term = failing_terminal();
        term.insert_before(1, |b| "log line".render(b.area(), b));
        let writer = term.backend_mut().writer_mut();
        writer.fail_at = Some(writer.bytes.len() + offset);
        let result = term.draw(|f| f.render_widget("hello", f.area()));
        assert!(result.is_err(), "offset {offset}: no error");
        let bytes = &term.backend().writer().bytes;
        assert!(
            bytes.ends_with(CLOSING),
            "offset {offset}: {:?}",
            String::from_utf8_lossy(bytes)
        );
        // The next frame works again.
        term.draw(|f| f.render_widget("again", f.area())).unwrap();
    }
}

/// Whether `needle` appears in `haystack`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn a_frame_after_a_write_error_loses_no_line_and_redraws_everything() {
    let mut term = failing_terminal();
    term.insert_before(1, |b| "log line".render(b.area(), b));
    let before = term.backend().writer().bytes.len();
    term.draw(|f| f.render_widget("hello", f.area())).unwrap();
    let frame_len = term.backend().writer().bytes.len() - before;
    // Every offset of the failure within the frame.
    for offset in 1..frame_len {
        let mut term = failing_terminal();
        term.insert_before(1, |b| "log line".render(b.area(), b));
        let writer = term.backend_mut().writer_mut();
        writer.fail_at = Some(writer.bytes.len() + offset);
        assert!(term.draw(|f| f.render_widget("hello", f.area())).is_err());
        let failed = term.backend().writer().bytes.len();
        term.draw(|f| f.render_widget("again", f.area())).unwrap();
        let bytes = &term.backend().writer().bytes;
        let recovery = &bytes[failed..];
        // Written by the interrupted frame, or else queued again for the next one (the
        // diff skips the space, already blank on screen: `log`, then `line`).
        let shows_line = |part: &[u8]| contains(part, b"log") && contains(part, b"line");
        assert!(
            shows_line(&bytes[before..failed]) || shows_line(recovery),
            "offset {offset}: line lost: {:?}",
            String::from_utf8_lossy(bytes)
        );
        // The next frame starts over: erase from the viewport down, then the whole
        // viewport.
        assert!(
            contains(recovery, b"\x1b[J") && contains(recovery, b"again"),
            "offset {offset}: {:?}",
            String::from_utf8_lossy(recovery)
        );
    }
}

#[test]
fn a_frame_after_a_good_one_does_not_start_over() {
    let mut term = failing_terminal();
    term.draw(|f| f.render_widget("hello", f.area())).unwrap();
    let before = term.backend().writer().bytes.len();
    term.draw(|f| f.render_widget("again", f.area())).unwrap();
    assert!(!contains(
        &term.backend().writer().bytes[before..],
        b"\x1b[J"
    ));
}

#[test]
fn a_panic_in_the_render_function_writes_nothing_and_keeps_the_lines() {
    for mode in [ScrollMode::Screen, ScrollMode::Region, ScrollMode::Fallback] {
        let mut term = failing_terminal_in(mode);
        // A line to insert: making room for it would scroll, but `render` runs first.
        term.insert_before(1, |b| {
            b.set_string(0, 0, "log", Style::default());
        });
        let before = term.backend().writer().bytes.len();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = term.draw(|_| panic!("render failed"));
        }));
        assert!(result.is_err());
        // Nothing that a `BufWriter` would send after the panic report.
        let bytes = &term.backend().writer().bytes[before..];
        assert!(
            bytes.is_empty(),
            "{mode:?}: {:?}",
            String::from_utf8_lossy(bytes)
        );
        // The line is still pending: the next frame writes it.
        term.draw(|f| f.render_widget("ok", f.area())).unwrap();
        let bytes = &term.backend().writer().bytes[before..];
        assert!(
            contains(bytes, b"log") && contains(bytes, b"ok"),
            "{mode:?}: {:?}",
            String::from_utf8_lossy(bytes)
        );
    }
}

#[test]
fn a_panic_after_a_resize_writes_nothing_and_the_next_frame_starts_over() {
    // Fullscreen: a resize clears the screen, which must not be written before `render`
    // (it would erase the panic report).
    let mut term = terminal(10, 4);
    term.draw(|f| f.render_widget("hi", f.area())).unwrap();
    term.backend_mut().set_fixed_size(Size::new(12, 5));
    let before = term.backend().writer().len();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = term.draw(|_| panic!("render failed"));
    }));
    assert!(result.is_err());
    assert_eq!(term.backend().writer().len(), before, "nothing written");
    term.draw(|f| f.render_widget("again", f.area())).unwrap();
    let out = String::from_utf8_lossy(&term.backend().writer()[before..]).into_owned();
    assert!(out.contains("\x1b[2J") && out.contains("again"), "{out:?}");
    assert_eq!(term.area(), Rect::new(0, 0, 12, 5));

    // Inline: the resize moves and clears the viewport, after `render` too.
    let mut term = failing_terminal();
    term.backend_mut().set_fixed_size(Size::new(12, 6));
    let before = term.backend().writer().bytes.len();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = term.draw(|_| panic!("render failed"));
    }));
    assert!(result.is_err());
    assert_eq!(
        term.backend().writer().bytes.len(),
        before,
        "nothing written"
    );
    term.draw(|f| f.render_widget("again", f.area())).unwrap();
    let bytes = &term.backend().writer().bytes[before..];
    assert!(contains(bytes, b"\x1b[J") && contains(bytes, b"again"));
}

#[test]
fn a_panic_before_any_write_leaves_nothing_to_close() {
    let mut term = failing_terminal();
    let before = term.backend().writer().bytes.len();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = term.draw(|_| panic!("render failed"));
    }));
    assert!(result.is_err());
    let bytes = &term.backend().writer().bytes[before..];
    assert!(bytes.is_empty(), "{:?}", String::from_utf8_lossy(bytes));
}
