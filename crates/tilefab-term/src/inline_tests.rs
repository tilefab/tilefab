//! Inline viewport frame commit tests on a simulated terminal (`sim.rs`).
//!
//! Each test drives a real `Terminal` with a `Vec<u8>` backend, then replays the emitted bytes
//! in the simulator: check what the user *would see* and what was written to achieve it
//! (scrolling, rewritten lines, synchronized blocks).

use std::collections::BTreeSet;

use super::sim::{BlockStats, Growth, Sim};
use super::{Backend, Frame, MAX_PENDING_LINES, ScrollMode, Terminal, TerminalOptions, Viewport};
use tilefab_core::convert::saturating_u16;
use tilefab_core::{Position, Rect, Size, Style};

const W: u16 = 30;
const H: u16 = 10;

/// An inline terminal and its simulator.
struct Rig {
    term: Terminal<Vec<u8>>,
    sim: Sim,
    /// Bytes emitted during the last `pump` (the last commit, after `commit`).
    last: Vec<u8>,
}

impl Rig {
    /// An `H`-row screen prefilled with `prefill` text lines (`avant0`, `avant1`…), then
    /// an inline viewport of `height` rows created at the cursor position.
    ///
    /// `ScrollMode::Region` assumes xterm's scrollback (a region whose top is row 0 saves its
    /// lines): it runs on [`Sim::xterm`]; the other modes on the strict simulator.
    fn new(prefill: usize, height: u16, mode: ScrollMode) -> Self {
        let mut sim = if mode == ScrollMode::Region {
            Sim::xterm(W, H)
        } else {
            Sim::new(W, H)
        };
        for i in 0..prefill {
            sim.feed_str(&format!("avant{i}\r\n"));
        }
        // Prefilling simulates the shell: it does not count as application output.
        sim.outside_sync.clear();
        let (x, y) = sim.cursor;
        let backend = Backend::with_fixed(Vec::new(), Size::new(W, H), Position::new(x, y));
        let term = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Inline(height),
                scroll_mode: mode,
            },
        )
        .unwrap();
        let mut rig = Self {
            term,
            sim,
            last: Vec::new(),
        };
        rig.pump();
        rig
    }

    /// Send bytes emitted since the last call to the simulator.
    fn pump(&mut self) {
        let bytes = std::mem::take(self.term.backend_mut().writer_mut());
        self.sim.feed(&bytes);
        self.last = bytes;
    }

    /// A full commit: height = `view.len()`, `logs` inserted above, `view` drawn
    /// (the last line is the prompt, where the cursor is placed). Return statistics for the
    /// resulting synchronized block: there must be **exactly one**, or none at all when the
    /// commit writes nothing (empty statistics then).
    fn commit(&mut self, logs: &[&str], view: &[&str]) -> BlockStats {
        let before = self.sim.blocks.len();
        self.term.set_height(saturating_u16(view.len()));
        for log in logs {
            self.term.insert_before(1, |buf| {
                buf.set_string(0, 0, log, Style::new());
            });
        }
        self.term
            .draw(|frame| {
                let area = frame.area();
                for (i, text) in view.iter().enumerate() {
                    frame.buffer_mut().set_string(
                        area.x,
                        area.y + saturating_u16(i),
                        text,
                        Style::new(),
                    );
                }
                frame.set_cursor_position((2, area.bottom() - 1));
            })
            .unwrap();
        self.pump();
        if self.last.is_empty() {
            assert_eq!(self.sim.blocks.len(), before);
            return BlockStats::default();
        }
        assert_eq!(
            self.sim.blocks.len(),
            before + 1,
            "a commit must fit in a single synchronized block"
        );
        assert!(
            self.sim.outside_sync.is_empty(),
            "bytes emitted outside a synchronized block: {:?}",
            String::from_utf8_lossy(&self.sim.outside_sync)
        );
        assert!(
            self.sim.out_of_range.is_empty(),
            "sequences beyond the screen: {:?}",
            self.sim.out_of_range
        );
        self.sim.blocks.last().unwrap().clone()
    }

    fn screen(&self) -> Vec<String> {
        self.sim.screen_lines()
    }
}

fn set(rows: &[u16]) -> BTreeSet<u16> {
    rows.iter().copied().collect()
}

/// The viewport displays `view` in the last screen rows.
fn assert_bottom(rig: &Rig, view: &[&str]) {
    let screen = rig.screen();
    let n = view.len();
    assert_eq!(&screen[H as usize - n..], view, "screen: {screen:#?}");
}

// --- initialization -------------------------------------------------------------------------

#[test]
fn init_at_the_top_reserves_lines_without_scrolling() {
    let rig = Rig::new(0, 3, ScrollMode::Region);
    assert_eq!(rig.term.area(), Rect::new(0, 0, W, 3));
    assert_eq!(rig.sim.scrollback, Vec::<String>::new());
}

#[test]
fn init_clears_exactly_the_reserved_rows() {
    // A screen full of old text, the cursor moved to `row`: only the `height` reserved
    // rows are cleared, the text above and below is kept.
    for row in [0u16, 2] {
        let mut sim = Sim::new(W, H);
        let old: Vec<String> = (0..H).map(|i| format!("old{i}")).collect();
        sim.feed_str(&old.join("\r\n"));
        sim.feed_str(&format!("\x1b[{};1H", row + 1));
        sim.outside_sync.clear();
        let backend = Backend::with_fixed(Vec::new(), Size::new(W, H), Position::new(0, row));
        let mut term = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Inline(3),
                scroll_mode: ScrollMode::Region,
            },
        )
        .unwrap();
        sim.feed(&std::mem::take(term.backend_mut().writer_mut()));
        let expected: Vec<String> = (0..H)
            .map(|i| {
                if (row..row + 3).contains(&i) {
                    String::new()
                } else {
                    format!("old{i}")
                }
            })
            .collect();
        assert_eq!(sim.screen_lines(), expected, "cursor on row {row}");
    }
}

#[test]
fn init_at_the_bottom_scrolls_to_make_room() {
    // 10 text lines: the cursor is on the last screen row.
    let rig = Rig::new(12, 3, ScrollMode::Region);
    assert_eq!(rig.term.area(), Rect::new(0, 7, W, 3));
    // The preceding text is intact, only shifted upward.
    assert_eq!(rig.screen()[6], "avant11");
}

#[test]
fn init_after_a_prompt_starts_on_the_next_line() {
    let mut sim = Sim::new(W, H);
    sim.feed_str("avant0\r\n$ ls");
    let (x, y) = sim.cursor;
    let backend = Backend::with_fixed(Vec::new(), Size::new(W, H), Position::new(x, y));
    let term = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(2),
            scroll_mode: ScrollMode::Region,
        },
    )
    .unwrap();
    assert_eq!(term.area(), Rect::new(0, 2, W, 2));
}

// --- cases of the placement rule (`viewport.rs`) ---------------------------------------------

/// Screen full of logs, 4-row viewport (3 tasks + prompt) anchored at the bottom: rows 6 to 9.
fn at_bottom(mode: ScrollMode) -> Rig {
    let mut rig = Rig::new(15, 4, mode);
    rig.commit(&[], &["alpha 50%", "beta 20%", "gamma 5%", ">"]);
    assert_bottom(&rig, &["alpha 50%", "beta 20%", "gamma 5%", ">"]);
    rig
}

#[test]
fn shrink_by_one_with_one_line_does_not_scroll_and_keeps_the_prompt() {
    let mut rig = at_bottom(ScrollMode::Region);
    let stats = rig.commit(&["[INFO] alpha finished"], &["beta 20%", "gamma 5%", ">"]);
    assert_eq!(stats.scrolled, 0, "no scrolling expected");
    assert!(!stats.erased_screen);
    // Only the freed line is written: the log line replaces “alpha”.
    assert_eq!(stats.rows_written, set(&[6]));
    assert!(stats.rows_erased.is_empty());
    let screen = rig.screen();
    assert_eq!(screen[6], "[INFO] alpha finished");
    assert_bottom(&rig, &["beta 20%", "gamma 5%", ">"]);
    // No empty line between the last log and the viewport; the previous log is above it.
    assert_eq!(screen[5], "avant14");
    assert_eq!((rig.sim.cursor, rig.sim.cursor_visible), ((2, 9), true));
}

#[test]
fn shrink_by_two_with_one_line_erases_the_freed_row_below_the_viewport() {
    let mut rig = at_bottom(ScrollMode::Region);
    let stats = rig.commit(&["[INFO] fin"], &["gamma 5%", ">"]);
    assert_eq!(stats.scrolled, 0);
    // Case `d > n`: the viewport moves down one row; the last screen row is cleared.
    assert_eq!(stats.rows_erased, set(&[9]));
    let screen = rig.screen();
    assert_eq!(&screen[6..], ["[INFO] fin", "gamma 5%", ">", ""]);
    assert!(!stats.erased_screen);
}

#[test]
fn same_height_with_two_lines_scrolls_by_two_and_leaves_the_viewport_alone() {
    let mut rig = at_bottom(ScrollMode::Region);
    let stats = rig.commit(
        &["log one", "log two"],
        &["alpha 50%", "beta 20%", "gamma 5%", ">"],
    );
    assert_eq!(stats.scrolled, 2);
    assert_eq!(stats.rows_written, set(&[4, 5]), "only the two log lines");
    let screen = rig.screen();
    assert_eq!(&screen[4..6], ["log one", "log two"]);
    assert_bottom(&rig, &["alpha 50%", "beta 20%", "gamma 5%", ">"]);
    assert_eq!(screen[3], "avant14");
}

#[test]
fn grow_by_one_with_one_line_at_the_bottom_scrolls_by_two() {
    let mut rig = at_bottom(ScrollMode::Region);
    let stats = rig.commit(
        &["[INFO] delta started"],
        &["alpha 50%", "beta 20%", "gamma 5%", "delta 0%", ">"],
    );
    assert_eq!(stats.scrolled, 2);
    let screen = rig.screen();
    assert_eq!(screen[4], "[INFO] delta started");
    assert_bottom(
        &rig,
        &["alpha 50%", "beta 20%", "gamma 5%", "delta 0%", ">"],
    );
    assert_eq!(screen[3], "avant14");
    // The prompt stays on the same screen row.
    assert!(!stats.rows_written.contains(&9));
}

#[test]
fn grow_alone_at_the_bottom_scrolls_by_the_growth() {
    let mut rig = at_bottom(ScrollMode::Region);
    let stats = rig.commit(&[], &["a", "b", "c", "d", ">"]);
    assert_eq!(stats.scrolled, 1);
    let screen = rig.screen();
    assert_eq!(screen[5], "a");
    assert_eq!(screen[4], "avant14");
}

#[test]
fn grow_with_room_below_draws_downwards_without_scrolling() {
    let mut rig = Rig::new(2, 2, ScrollMode::Region);
    rig.commit(&[], &["a", ">"]);
    let stats = rig.commit(&[], &["a", "b", "c", ">"]);
    assert_eq!(stats.scrolled, 0);
    assert_eq!(&rig.screen()[..6], ["avant0", "avant1", "a", "b", "c", ">"]);
    // The viewport top has not moved, so “a” is not rewritten.
    assert!(!stats.rows_written.contains(&2));
}

#[test]
fn lines_with_room_below_push_the_viewport_down() {
    let mut rig = Rig::new(2, 2, ScrollMode::Region);
    rig.commit(&[], &["a", ">"]);
    let stats = rig.commit(&["log"], &["a", ">"]);
    assert_eq!(stats.scrolled, 0);
    assert_eq!(&rig.screen()[..5], ["avant0", "avant1", "log", "a", ">"]);
}

#[test]
fn frames_without_inserted_lines_rewrite_only_what_changed() {
    // The fast path of the commit: the viewport in place, nothing inserted.
    for mode in [ScrollMode::Screen, ScrollMode::Region, ScrollMode::Fallback] {
        let mut rig = at_bottom(mode);
        let view = ["alpha 60%", "beta 20%", "gamma 5%", ">"];
        let stats = rig.commit(&[], &view);
        assert_bottom(&rig, &view);
        assert_eq!(stats.rows_written, set(&[H - 4]), "mode {mode:?}");
        assert_eq!(stats.scrolled, 0);
        assert!(stats.rows_erased.is_empty() && !stats.erased_screen);
        assert_eq!(rig.sim.cursor, (2, H - 1), "the cursor is placed again");

        // A wide character over two narrow ones, then back.
        let wide = ["alpha 60%", "界 20%", "gamma 5%", ">"];
        let stats = rig.commit(&[], &wide);
        assert_bottom(&rig, &wide);
        assert_eq!(stats.rows_written, set(&[H - 3]), "mode {mode:?}");
        rig.commit(&[], &view);
        assert_bottom(&rig, &view);
    }
}

#[test]
fn nothing_changed_emits_nothing() {
    let mut rig = at_bottom(ScrollMode::Region);
    let stats = rig.commit(&[], &["alpha 50%", "beta 20%", "gamma 5%", ">"]);
    assert_eq!(stats, BlockStats::default());
}

#[test]
fn an_unchanged_frame_writes_nothing() {
    // Viewport at the bottom (row 6) and at the top (row 0, too high for a scroll region),
    // in both modes: no scrolling, so nothing to clear or rewrite, and no cursor move.
    let view = ["alpha 50%", "beta 20%", "gamma 5%", ">"];
    for mode in [ScrollMode::Region, ScrollMode::Fallback] {
        for prefill in [15, 0] {
            let mut rig = Rig::new(prefill, 4, mode);
            rig.commit(&[], &view);
            rig.commit(&[], &view);
            assert_eq!(
                String::from_utf8_lossy(&rig.last),
                "",
                "mode {mode:?}, prefill {prefill}"
            );
        }
    }
}

/// Whether `bytes` set a scroll region (`CSI top ; bottom r`, DECSTBM).
fn sets_scroll_region(bytes: &[u8]) -> bool {
    bytes.windows(2).enumerate().any(|(i, w)| {
        w == b"\x1b[" && {
            let rest = &bytes[i + 2..];
            let digits = rest
                .iter()
                .take_while(|b| b.is_ascii_digit() || **b == b';')
                .count();
            digits > 0 && rest.get(digits) == Some(&b'r')
        }
    })
}

#[test]
fn fallback_mode_never_sets_a_scroll_region() {
    // Viewport at row 7: high enough for a region, which Region mode does use.
    for (mode, expected) in [(ScrollMode::Region, true), (ScrollMode::Fallback, false)] {
        let mut rig = Rig::new(15, 3, mode);
        let stats = rig.commit(&["log"], &["a", "b", ">"]);
        assert!(stats.scrolled > 0, "the commit must scroll");
        assert_eq!(sets_scroll_region(&rig.last), expected, "mode {mode:?}");
    }
}

#[test]
fn cursor_is_put_back_after_lines_applied_in_chunks() {
    // The prompt stays at the same place, so only "the writes moved the cursor"
    // can trigger its repositioning: it must hold across several chunks.
    let view = ["alpha 50%", "beta 20%", "gamma 5%", ">"];
    for mode in [ScrollMode::Region, ScrollMode::Fallback] {
        let mut rig = at_bottom(mode);
        let logs: Vec<String> = (0..25).map(|i| format!("log {i:02}")).collect();
        let refs: Vec<&str> = logs.iter().map(String::as_str).collect();
        rig.commit(&refs, &view);
        assert_bottom(&rig, &view);
        assert_eq!(rig.sim.cursor, (2, H - 1), "mode {mode:?}");
    }
}

// --- sequences -------------------------------------------------------------------------------

/// Height cycle 1 → 5 → 1 with a log on each commit. Check at each step: a single block,
/// no screen clearing, no blank line above the viewport, and ultimately
/// every log exactly once, in order.
fn run_cycle(mode: ScrollMode, prefill: usize) {
    let mut rig = Rig::new(prefill, 1, mode);
    let heights: Vec<usize> = (1..=5).chain((1..=4).rev()).collect();
    let mut next_log = 0;
    for &h in &heights {
        let view: Vec<String> = (0..h)
            .map(|i| {
                if i == h - 1 {
                    ">".into()
                } else {
                    format!("t{i} {h}")
                }
            })
            .collect();
        let view_refs: Vec<&str> = view.iter().map(String::as_str).collect();
        let log = format!("log {next_log:02}");
        next_log += 1;
        let stats = rig.commit(&[&log], &view_refs);
        assert!(!stats.erased_screen, "ESC[J or ESC[2J emitted (height {h})");

        let screen = rig.screen();
        let top = rig.term.area().y as usize;
        assert_eq!(rig.term.area().height as usize, h);
        assert_eq!(
            &screen[top..top + h],
            &view_refs[..],
            "viewport (height {h})"
        );
        // Immediately above the viewport: the last log, never a blank line.
        assert_eq!(screen[top - 1], log, "line above the viewport (height {h})");
    }
    // Every log exactly once, in order.
    let logs: Vec<String> = rig
        .sim
        .all_lines()
        .into_iter()
        .filter(|l| l.starts_with("log "))
        .collect();
    let expected: Vec<String> = (0..next_log).map(|i| format!("log {i:02}")).collect();
    assert_eq!(logs, expected);
}

#[test]
fn height_cycle_with_logs_at_the_bottom_region_mode() {
    run_cycle(ScrollMode::Region, 20);
}

#[test]
fn height_cycle_with_logs_at_the_bottom_fallback_mode() {
    run_cycle(ScrollMode::Fallback, 20);
}

#[test]
fn height_cycle_from_the_top_of_the_screen_region_mode() {
    run_cycle(ScrollMode::Region, 0);
}

#[test]
fn height_cycle_from_the_top_of_the_screen_fallback_mode() {
    run_cycle(ScrollMode::Fallback, 0);
}

#[test]
fn height_cycle_with_logs_at_the_bottom_screen_mode() {
    run_cycle(ScrollMode::Screen, 20);
}

#[test]
fn height_cycle_from_the_top_of_the_screen_screen_mode() {
    run_cycle(ScrollMode::Screen, 0);
}

#[test]
fn screen_mode_keeps_every_line_of_a_commit_in_the_strict_scrollback() {
    let mut rig = at_bottom(ScrollMode::Screen);
    let stats = rig.commit(
        &["log one", "log two"],
        &["alpha 50%", "beta 20%", "gamma 5%", ">"],
    );
    // Two line feeds at the bottom, no scroll region, no erase.
    assert_eq!(stats.scrolled, 2);
    assert!(!sets_scroll_region(&rig.last));
    assert!(!stats.erased_screen && stats.rows_erased.is_empty());
    let screen = rig.screen();
    assert_eq!(&screen[4..6], ["log one", "log two"]);
    assert_bottom(&rig, &["alpha 50%", "beta 20%", "gamma 5%", ">"]);
    // The two rows that left the screen are in the scrollback, the viewport is not.
    assert_eq!(
        rig.sim.scrollback[rig.sim.scrollback.len() - 2..],
        ["avant9", "avant10"]
    );
    assert!(rig.sim.scrollback.iter().all(|l| !l.contains('%')));
}

#[test]
fn many_lines_at_once_are_applied_in_chunks_without_loss() {
    for mode in [ScrollMode::Region, ScrollMode::Fallback, ScrollMode::Screen] {
        let mut rig = Rig::new(15, 3, mode);
        let logs: Vec<String> = (0..25).map(|i| format!("log {i:02}")).collect();
        let refs: Vec<&str> = logs.iter().map(String::as_str).collect();
        let stats = rig.commit(&refs, &["a", "b", ">"]);
        assert!(!stats.erased_screen);
        let got: Vec<String> = rig
            .sim
            .all_lines()
            .into_iter()
            .filter(|l| l.starts_with("log "))
            .collect();
        assert_eq!(got, logs, "mode {mode:?}");
        assert_bottom(&rig, &["a", "b", ">"]);
        assert_eq!(rig.screen()[6], "log 24");
    }
}

#[test]
fn fallback_mode_gives_the_same_screen_as_region_mode() {
    let steps: [(&[&str], &[&str]); 4] = [
        (&["un"], &["a", "b", ">"]),
        (&["deux", "trois"], &["a", ">"]),
        (&[], &["a", "b", "c", "d", ">"]),
        (&["quatre"], &[">"]),
    ];
    let mut screens = Vec::new();
    for mode in [ScrollMode::Region, ScrollMode::Fallback, ScrollMode::Screen] {
        let mut rig = Rig::new(14, 2, mode);
        for (logs, view) in steps {
            rig.commit(logs, view);
        }
        screens.push(rig.sim.all_lines());
    }
    assert_eq!(screens[0], screens[1]);
    assert_eq!(screens[0], screens[2]);
}

#[test]
fn a_viewport_as_tall_as_the_screen_ignores_inserted_lines() {
    let mut rig = Rig::new(0, 1, ScrollMode::Region);
    let view: Vec<&str> = vec!["x"; H as usize];
    rig.commit(&["perdu"], &view);
    assert!(!rig.sim.all_lines().iter().any(|l| l == "perdu"));
    assert_eq!(rig.term.area().height, H);
}

#[test]
fn height_is_clamped_to_the_screen_and_to_at_least_one() {
    let mut rig = Rig::new(0, 2, ScrollMode::Region);
    rig.term.set_height(0);
    rig.term.draw(|_| {}).unwrap();
    assert_eq!(rig.term.area().height, 1);
    rig.term.set_height(99);
    rig.term.draw(|_| {}).unwrap();
    assert_eq!(rig.term.area().height, H);
}

#[test]
fn prompt_row_never_moves_during_a_cycle_at_the_bottom() {
    let mut rig = Rig::new(20, 1, ScrollMode::Region);
    rig.commit(&[], &[">"]);
    let mut views: Vec<Vec<&str>> = Vec::new();
    for h in [2usize, 3, 4, 5, 4, 3, 2, 1] {
        let mut v = vec!["task"; h - 1];
        v.push(">");
        views.push(v);
    }
    for (i, view) in views.iter().enumerate() {
        let log = format!("log {i}");
        rig.commit(&[&log], view);
        assert_eq!(rig.sim.cursor, (2, H - 1), "the prompt moved at step {i}");
        assert_eq!(rig.screen()[H as usize - 1], ">");
    }
}

// --- resizing and cleanup ---------------------------------------------------------------------

#[test]
fn resize_redraws_the_whole_viewport_in_one_sync_block() {
    let mut rig = Rig::new(3, 3, ScrollMode::Region);
    rig.commit(&[], &["a", "b", ">"]);
    // The terminal widens; the cursor stays on the prompt line (row 5).
    rig.sim.resize(40, H);
    rig.term.backend_mut().set_fixed_size(Size::new(40, H));
    rig.term.backend_mut().set_fixed_cursor(Position::new(2, 5));
    let stats = rig.commit(&[], &["a", "b", ">"]);
    assert!(stats.erased_screen, "ESC[J expected on resize");
    assert_eq!(rig.term.area(), Rect::new(0, 3, 40, 3));
    assert_eq!(&rig.screen()[3..6], ["a", "b", ">"]);
}

#[test]
fn growth_moves_a_viewport_at_the_bottom_to_the_new_bottom() {
    // Screen filled: the viewport occupies the last 3 rows.
    let mut rig = Rig::new(12, 3, ScrollMode::Region);
    rig.commit(&[], &["a", "b", ">"]);
    assert_eq!(rig.term.area(), Rect::new(0, H - 3, W, 3));
    // The terminal grows by 4 rows, added at the bottom, and does not reply to the query.
    // tilefab cannot tell this terminal from one that pulled scrollback lines down: it goes
    // to the new bottom, which loses nothing. The copy of the old viewport stays above
    // (known limitation, see the module header).
    rig.sim.resize(W, H + 4);
    rig.term.backend_mut().set_fixed_size(Size::new(W, H + 4));
    rig.term.backend_mut().fail_cursor_queries();
    let stats = rig.commit(&[], &["a", "b", ">"]);
    assert!(stats.erased_screen, "ESC[J expected on resize");
    assert_eq!(rig.term.area(), Rect::new(0, H + 1, W, 3));
    let screen = rig.screen();
    assert_eq!(&screen[H as usize - 3..H as usize], ["a", "b", ">"]);
    assert_eq!(screen[H as usize], "");
    assert_eq!(&screen[H as usize + 1..], ["a", "b", ">"]);
    assert_eq!(
        rig.sim.all_lines()[..12],
        (0..12).map(|i| format!("avant{i}")).collect::<Vec<_>>()
    );
}

#[test]
fn growth_keeps_the_row_of_a_floating_viewport() {
    // Nearly empty screen: the viewport floats at rows 1..4, blank rows below it.
    let mut rig = Rig::new(1, 3, ScrollMode::Region);
    rig.commit(&[], &["a", "b", ">"]);
    rig.sim.resize_with(W, H + 4, Growth::PullScrollback);
    rig.term.backend_mut().set_fixed_size(Size::new(W, H + 4));
    rig.term.backend_mut().fail_cursor_queries();
    rig.commit(&[], &["a", "b", ">"]);
    assert_eq!(rig.term.area(), Rect::new(0, 1, W, 3));
    assert_eq!(rig.sim.all_lines(), ["avant0", "a", "b", ">"]);
}

#[test]
fn resize_without_cursor_reply_keeps_a_floating_viewport_row() {
    // Nearly empty screen: the viewport floats at rows 1..4.
    let mut rig = Rig::new(1, 3, ScrollMode::Region);
    rig.commit(&[], &["a", "b", ">"]);
    assert_eq!(rig.term.area(), Rect::new(0, 1, W, 3));
    rig.sim.resize(40, H);
    rig.term.backend_mut().set_fixed_size(Size::new(40, H));
    rig.term.backend_mut().fail_cursor_queries();
    rig.commit(&[], &["a", "b", ">"]);
    assert_eq!(rig.term.area(), Rect::new(0, 1, 40, 3));
    assert_eq!(&rig.screen()[1..4], ["a", "b", ">"]);
}

#[test]
fn resize_without_cursor_reply_fits_the_viewport_on_a_smaller_screen() {
    let mut rig = Rig::new(12, 3, ScrollMode::Region);
    rig.commit(&[], &["a", "b", ">"]);
    rig.sim.resize(W, 5);
    rig.term.backend_mut().set_fixed_size(Size::new(W, 5));
    rig.term.backend_mut().fail_cursor_queries();
    rig.commit(&[], &["a", "b", ">"]);
    assert_eq!(rig.term.area(), Rect::new(0, 2, W, 3));
    assert_eq!(&rig.screen()[2..], ["a", "b", ">"]);
}

// --- growing on a terminal that pulls scrollback lines back (xterm.js) ------------------------

/// The line printed just above the live status row, that a resize must never erase.
const FRESH: &str = "pass 6 done";
const STATUS: [&str; 2] = ["pass 7 running", ">"];

/// Screen full of logs, `FRESH` printed just above a 2-row status viewport at the bottom,
/// the cursor on its last row. Then the window grows by 4 rows, xterm.js pulling 4
/// scrollback lines back into the top rows: the content and the cursor move down by 4.
fn grown_after_fresh_output() -> Rig {
    let mut rig = Rig::new(15, 2, ScrollMode::Region);
    rig.commit(&[FRESH], &STATUS);
    assert_bottom(&rig, &STATUS);
    assert_eq!(rig.sim.cursor.1, H - 1);
    rig.sim.resize_with(W, H + 4, Growth::PullScrollback);
    assert_eq!(
        rig.sim.cursor.1,
        H + 3,
        "the cursor moves down with the content"
    );
    assert_eq!(rig.screen()[usize::from(H + 1)], FRESH);
    rig
}

/// After the resize: `FRESH` is still there exactly once, and the viewport is at the bottom
/// of the grown screen.
fn assert_fresh_line_kept(rig: &Rig) {
    let all = rig.sim.all_lines();
    assert_eq!(
        all.iter().filter(|line| *line == FRESH).count(),
        1,
        "the line above the viewport must survive the resize: {all:#?}"
    );
    let screen = rig.screen();
    assert_eq!(&screen[usize::from(H + 2)..], STATUS, "screen: {screen:#?}");
    assert_eq!(screen[usize::from(H + 1)], FRESH, "screen: {screen:#?}");
    assert_eq!(rig.term.area(), Rect::new(0, H + 2, W, 2));
}

#[test]
fn growth_pulling_scrollback_with_a_reply_after_the_reflow_keeps_the_line_above() {
    let mut rig = grown_after_fresh_output();
    let (x, y) = rig.sim.cursor;
    rig.term.backend_mut().set_fixed_size(Size::new(W, H + 4));
    rig.term.backend_mut().set_fixed_cursor(Position::new(x, y));
    rig.commit(&[], &STATUS);
    assert_fresh_line_kept(&rig);
}

#[test]
fn growth_pulling_scrollback_with_a_reply_before_the_reflow_keeps_the_line_above() {
    let mut rig = grown_after_fresh_output();
    // The reply describes the screen before the pull-down: the cursor's old row.
    rig.term.backend_mut().set_fixed_size(Size::new(W, H + 4));
    rig.term
        .backend_mut()
        .set_fixed_cursor(Position::new(2, H - 1));
    rig.commit(&[], &STATUS);
    assert_fresh_line_kept(&rig);
}

#[test]
fn growth_pulling_scrollback_without_a_cursor_reply_keeps_the_line_above() {
    let mut rig = grown_after_fresh_output();
    rig.term.backend_mut().set_fixed_size(Size::new(W, H + 4));
    rig.term.backend_mut().fail_cursor_queries();
    rig.commit(&[], &STATUS);
    assert_fresh_line_kept(&rig);
}

#[test]
fn growth_pulling_scrollback_with_a_size_behind_the_screen_keeps_the_line_above() {
    let mut rig = grown_after_fresh_output();
    // The emulator already has its 4 new rows, but the pty still reports 2 of them (two
    // resize events in a row): the reply is beyond the reported screen.
    let (x, y) = rig.sim.cursor;
    rig.term.backend_mut().set_fixed_size(Size::new(W, H + 2));
    rig.term.backend_mut().set_fixed_cursor(Position::new(x, y));
    rig.commit(&[], &STATUS);
    // The second resize event: the pty size catches up; the cursor is where tilefab left it.
    let (x, y) = rig.sim.cursor;
    rig.term.backend_mut().set_fixed_size(Size::new(W, H + 4));
    rig.term.backend_mut().set_fixed_cursor(Position::new(x, y));
    rig.commit(&[], &STATUS);
    assert_fresh_line_kept(&rig);
}

#[test]
fn a_cursor_reply_below_the_screen_puts_the_redraw_off_only_once() {
    let mut rig = grown_after_fresh_output();
    // A lasting mismatch: the reply stays below the reported screen.
    rig.term.backend_mut().set_fixed_size(Size::new(W, H + 2));
    rig.term
        .backend_mut()
        .set_fixed_cursor(Position::new(2, H + 3));
    let stats = rig.commit(&[], &STATUS);
    assert_eq!(
        stats,
        BlockStats::default(),
        "the first draw writes nothing"
    );
    rig.commit(&[], &STATUS);
    assert_eq!(rig.term.area(), Rect::new(0, H, W, 2));
}

#[test]
fn growth_pulling_scrollback_needs_the_cursor_on_the_last_row() {
    // xterm.js pulls lines back only while the cursor is on the last row: here it is higher,
    // so the new rows are blank rows at the bottom.
    let mut sim = Sim::new(W, H);
    for i in 0..15 {
        sim.feed_str(&format!("line{i}\r\n"));
    }
    sim.feed_str("\x1b[5;1H");
    let before = sim.all_lines();
    sim.resize_with(W, H + 4, Growth::PullScrollback);
    assert_eq!(sim.cursor, (0, 4));
    assert_eq!(sim.all_lines(), before);
    assert!(
        sim.screen_lines()[usize::from(H)..]
            .iter()
            .all(String::is_empty)
    );
}

#[test]
fn clear_erases_only_the_viewport_and_leaves_the_cursor_at_its_top() {
    let mut rig = Rig::new(15, 3, ScrollMode::Region);
    rig.commit(&["log"], &["a", "b", ">"]);
    rig.term.clear().unwrap();
    rig.pump();
    let screen = rig.screen();
    assert_eq!(&screen[7..], ["", "", ""]);
    assert_eq!(screen[6], "log");
    assert_eq!(rig.sim.cursor, (0, 7));
    assert_eq!(rig.sim.outside_sync, b"");
}

#[test]
fn clear_writes_the_lines_still_pending_before_quitting() {
    let mut rig = Rig::new(0, 1, ScrollMode::Screen);
    // A viewport as tall as the screen: the lines wait.
    let view: Vec<&str> = vec!["x"; H as usize];
    rig.commit(&["first", "second"], &view);
    assert!(!rig.sim.all_lines().iter().any(|l| l == "first"));
    rig.term.clear().unwrap();
    rig.pump();
    let lines = rig.sim.all_lines();
    let first = lines
        .iter()
        .position(|l| l == "first")
        .expect("first line lost");
    assert_eq!(lines[first + 1], "second", "{lines:#?}");
    // The one-row viewport is cleared, the cursor at its start, below the lines.
    let screen = rig.screen();
    let row = usize::from(rig.sim.cursor.1);
    assert_eq!(screen[row], "", "{screen:#?}");
    assert_eq!(screen[row - 1], "second", "{screen:#?}");
    assert_eq!(rig.sim.cursor.0, 0);
    assert_eq!(rig.sim.outside_sync, b"");
    // The requested height is kept for the next frame.
    rig.commit(&[], &view);
    assert_eq!(rig.term.area().height, H);
}

#[test]
fn clear_without_pending_lines_writes_no_frame() {
    let mut rig = Rig::new(15, 3, ScrollMode::Screen);
    rig.commit(&["log"], &["a", "b", ">"]);
    let blocks = rig.sim.blocks.len();
    rig.term.clear().unwrap();
    rig.pump();
    // Only the clearing block.
    assert_eq!(rig.sim.blocks.len(), blocks + 1);
}

// --- random operation sequences ----------------------------------------------------------------

/// One step of a random session on an inline terminal.
#[derive(Debug, Clone)]
enum Op {
    /// The terminal reports a new size (0 rows or 0 columns included); `reply` is false
    /// when it does not answer the cursor position query that follows.
    Resize {
        width: u16,
        height: u16,
        reply: bool,
    },
    /// Queue that many one-row lines above the viewport.
    Insert(u8),
    /// Request a viewport height.
    SetHeight(u16),
    /// Draw a frame (applies the queued lines and the height).
    Draw,
}

fn op() -> impl proptest::strategy::Strategy<Value = Op> {
    use proptest::prelude::*;
    prop_oneof![
        1 => (0u16..=14, 0u16..=9, proptest::bool::weighted(0.8))
            .prop_map(|(width, height, reply)| Op::Resize { width, height, reply }),
        2 => (1u8..=3).prop_map(Op::Insert),
        1 => (1u16..=9).prop_map(Op::SetHeight),
        3 => Just(Op::Draw),
    ]
}

/// Draw `~` at the start of each row of the viewport, so that a viewport row is recognized
/// wherever it lands; return the viewport area.
fn fill_viewport(frame: &mut Frame<'_>) -> Rect {
    let area = frame.area();
    for y in area.top()..area.bottom() {
        frame.buffer_mut().set_string(area.x, y, "~", Style::new());
    }
    area
}

/// Run `ops` on a 14x9 inline terminal and its simulator, then restore a normal size and
/// draw. After every draw: no error, nothing outside a synchronized block, no sequence
/// beyond the screen, and (when the screen has rows and columns) a viewport on screen.
/// At the end, each inserted line appears at most once.
fn run_session(
    mode: ScrollMode,
    prefill: usize,
    ops: &[Op],
) -> Result<(), proptest::test_runner::TestCaseError> {
    use proptest::{prop_assert, prop_assert_eq};

    let (mut width, mut height) = (14u16, 9u16);
    let mut sim = Sim::new(width, height);
    for i in 0..prefill {
        sim.feed_str(&format!("avant{i}\r\n"));
    }
    sim.outside_sync.clear();
    let (x, y) = sim.cursor;
    let backend = Backend::with_fixed(Vec::new(), Size::new(width, height), Position::new(x, y));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(2),
            scroll_mode: mode,
        },
    )
    .unwrap();
    // The initialization (rows reserved for the viewport) reaches the screen right away.
    let bytes = std::mem::take(term.backend_mut().writer_mut());
    sim.feed(&bytes);
    let mut labels = Vec::new();
    // The size at the last draw, and whether the screen took another size since then: a
    // resize and its undo between two draws are invisible to tilefab (it reads the size when
    // it draws), while the simulator moved its content and cursor. Relative moves from the
    // row tilefab knows may then reach past the top or bottom, where the terminal stops them:
    // not a sequence beyond the screen. tilefab's row stays wrong (`stale`) until it is the
    // real one again: a move stopped by the edge, or an absolute move once the row is
    // unknown; not after the next frame (an unchanged frame writes nothing, and a frame may
    // move as far as the error). A resize tilefab sees puts it right at once.
    let (mut drawn_size, mut other_size, mut stale) = ((width, height), false, false);

    let final_ops = [
        Op::Resize {
            width: 14,
            height: 9,
            reply: true,
        },
        Op::SetHeight(1),
        Op::Draw,
        Op::Draw,
    ];
    for op in ops.iter().chain(&final_ops) {
        match *op {
            Op::Resize {
                width: w,
                height: h,
                reply,
            } => {
                (width, height) = (w, h);
                other_size |= (w, h) != drawn_size;
                sim.resize(w, h);
                let backend = term.backend_mut();
                backend.set_fixed_size(Size::new(w, h));
                if reply {
                    // What a terminal reports: its cursor, within the reported size.
                    let (cx, cy) = sim.cursor;
                    backend.set_fixed_cursor(Position::new(
                        cx.min(w.saturating_sub(1)),
                        cy.min(h.saturating_sub(1)),
                    ));
                } else {
                    backend.fail_cursor_queries();
                }
            }
            Op::Insert(count) => {
                for _ in 0..count {
                    // Same length for every label: none is a substring of another.
                    let label = format!("#{:03}", labels.len());
                    term.insert_before(1, |buf| {
                        buf.set_string(0, 0, &label, Style::new());
                    });
                    labels.push(label);
                }
            }
            Op::SetHeight(h) => term.set_height(h),
            Op::Draw => {
                let drawn = term.draw(|frame| {
                    let area = fill_viewport(frame);
                    frame.set_cursor_position((area.x, area.bottom().saturating_sub(1)));
                });
                prop_assert!(drawn.is_ok(), "draw failed: {drawn:?}");
                stale = (width, height) == drawn_size && (stale || other_size);
                let bytes = std::mem::take(term.backend_mut().writer_mut());
                sim.feed(&bytes);
                prop_assert!(
                    sim.outside_sync.is_empty(),
                    "bytes outside a synchronized block: {:?}",
                    String::from_utf8_lossy(&sim.outside_sync)
                );
                prop_assert!(
                    stale || sim.out_of_range.is_empty(),
                    "sequences beyond the {width}x{height} screen: {:?}",
                    sim.out_of_range
                );
                sim.out_of_range.clear();
                stale &= term.backend().row().is_some_and(|row| row != sim.cursor.1);
                (drawn_size, other_size) = ((width, height), false);
                if width > 0 && height > 0 {
                    let area = term.area();
                    prop_assert_eq!(area.width, width);
                    prop_assert!(area.height >= 1 && area.bottom() <= height, "{area:?}");
                }
            }
        }
    }

    let text = sim.all_lines().join("\n");
    for label in &labels {
        let count = text.matches(label.as_str()).count();
        prop_assert!(count <= 1, "{label} written {count} times:\n{text}");
    }
    Ok(())
}

proptest::proptest! {
    #[test]
    fn random_sessions_with_zero_sizes_keep_the_terminal_consistent(
        mode in proptest::sample::select(vec![
            ScrollMode::Screen,
            ScrollMode::Region,
            ScrollMode::Fallback,
        ]),
        prefill in 0usize..12,
        ops in proptest::collection::vec(op(), 1..40),
    ) {
        run_session(mode, prefill, &ops)?;
    }
}

// --- the scrollback ----------------------------------------------------------------------------

/// A change without resizing (a terminal that reflows its lines on resize may lose some).
fn scrollback_op() -> impl proptest::strategy::Strategy<Value = Op> {
    use proptest::prelude::*;
    prop_oneof![
        2 => (1u8..=4).prop_map(Op::Insert),
        1 => (1u16..=9).prop_map(Op::SetHeight),
        3 => Just(Op::Draw),
    ]
}

/// Run `ops` on a 14x9 inline terminal in `mode`, replayed on `sim`, then shrink the viewport
/// to one row and draw. Every inserted line must then be found exactly once and in order in
/// the scrollback and the screen, and no viewport row (drawn as `~`) may ever enter the
/// scrollback.
fn run_scrollback(
    mut sim: Sim,
    mode: ScrollMode,
    prefill: usize,
    ops: &[Op],
) -> Result<(), proptest::test_runner::TestCaseError> {
    use proptest::{prop_assert, prop_assert_eq};

    for i in 0..prefill {
        sim.feed_str(&format!("avant{i}\r\n"));
    }
    let (x, y) = sim.cursor;
    let backend = Backend::with_fixed(Vec::new(), Size::new(14, 9), Position::new(x, y));
    let mut term = Terminal::with_options(
        backend,
        TerminalOptions::default()
            .viewport(Viewport::Inline(2))
            .scroll_mode(mode),
    )
    .unwrap();
    sim.feed(&std::mem::take(term.backend_mut().writer_mut()));
    let mut labels = Vec::new();
    let final_ops = [Op::SetHeight(1), Op::Draw, Op::Draw];
    for op in ops.iter().chain(&final_ops) {
        match *op {
            Op::Insert(count) => {
                for _ in 0..count {
                    let label = format!("#{:03}", labels.len());
                    term.insert_before(1, |buf| {
                        buf.set_string(0, 0, &label, Style::new());
                    });
                    labels.push(label);
                }
            }
            Op::SetHeight(h) => term.set_height(h),
            Op::Draw => {
                term.draw(|frame| {
                    fill_viewport(frame);
                })
                .unwrap();
                sim.feed(&std::mem::take(term.backend_mut().writer_mut()));
                prop_assert!(
                    !sim.scrollback.iter().any(|line| line.starts_with('~')),
                    "a viewport row entered the scrollback: {:?}",
                    sim.scrollback
                );
            }
            Op::Resize { .. } => unreachable!("no resize here"),
        }
    }
    let found: Vec<String> = sim
        .all_lines()
        .into_iter()
        .filter(|line| line.starts_with('#'))
        .collect();
    prop_assert_eq!(found, labels, "scrollback: {:?}", sim.scrollback);
    Ok(())
}

proptest::proptest! {
    #[test]
    fn every_inserted_line_reaches_the_scrollback_of_a_strict_terminal(
        prefill in 0usize..12,
        ops in proptest::collection::vec(scrollback_op(), 1..40),
    ) {
        run_scrollback(Sim::new(14, 9), ScrollMode::default(), prefill, &ops)?;
    }

    #[test]
    fn every_inserted_line_reaches_the_scrollback_of_xterm_in_every_mode(
        mode in proptest::sample::select(vec![
            ScrollMode::default(),
            ScrollMode::Region,
            ScrollMode::Fallback,
        ]),
        prefill in 0usize..12,
        ops in proptest::collection::vec(scrollback_op(), 1..40),
    ) {
        run_scrollback(Sim::xterm(14, 9), mode, prefill, &ops)?;
    }
}

// --- insert_lines ---------------------------------------------------------------------------

#[test]
fn insert_lines_wraps_long_lines_at_the_screen_width() {
    let mut rig = Rig::new(0, 1, ScrollMode::default());
    let long = "abcdefghij".repeat(4);
    rig.term.insert_lines([long.as_str(), "short"]);
    rig.term.insert_line(String::from("last"));
    rig.commit(&[], &["> "]);
    let screen = rig.screen();
    let rows: Vec<&str> = screen[..4].iter().map(|row| row.trim_end()).collect();
    assert_eq!(rows, [&long[..30], &long[30..], "short", "last"]);
    assert_eq!(screen[4].trim_end(), ">");
}

#[test]
fn rows_queued_before_a_narrowing_draw_are_wrapped_at_the_new_width() {
    let mut rig = Rig::new(0, 1, ScrollMode::default());
    rig.commit(&[], &["> "]);
    // The terminal narrows to 20 columns; the next `draw` will apply it.
    rig.sim.resize(20, H);
    rig.term.backend_mut().set_fixed_size(Size::new(20, H));
    rig.term.backend_mut().fail_cursor_queries();
    assert_eq!(rig.term.wrap_width(), 20);
    let long = "abcdefghij".repeat(5);
    rig.term.insert_lines([long.as_str()]);
    let mut rows: std::collections::VecDeque<_> = tilefab_core::wrap::wrap_lines(
        [tilefab_core::Line::from(long.as_str())],
        rig.term.wrap_width(),
    )
    .into();
    assert_eq!(rig.term.insert_rows(&mut rows), 3);
    rig.commit(&[], &["> "]);
    let screen = rig.screen();
    let text: Vec<&str> = screen.iter().map(|row| row.trim_end()).collect();
    let pieces = [&long[..20], &long[20..40], &long[40..]];
    let expected: Vec<&str> = pieces.iter().chain(&pieces).copied().collect();
    let found: Vec<&str> = text
        .iter()
        .filter(|row| row.starts_with(['a', 'k', 'u']))
        .copied()
        .collect();
    assert_eq!(found, expected, "screen: {text:?}");
}

#[test]
fn insert_lines_keeps_the_newest_rows_of_a_huge_burst() {
    let mut rig = Rig::new(0, 1, ScrollMode::default());
    let lines: Vec<String> = (0..MAX_PENDING_LINES + 5)
        .map(|i| format!("#{i}"))
        .collect();
    rig.term.insert_lines(lines.iter().map(String::as_str));
    rig.commit(&[], &["> "]);
    let screen = rig.screen();
    let last = format!("#{}", MAX_PENDING_LINES + 4);
    assert_eq!(screen[H as usize - 2].trim_end(), last);
}

#[test]
fn insert_lines_does_nothing_in_fullscreen() {
    let backend = Backend::with_fixed(Vec::new(), Size::new(W, H), Position::new(0, 0));
    let mut term = Terminal::new(backend).unwrap();
    term.insert_lines(["ignored"]);
    term.draw(|_| {}).unwrap();
    let bytes = String::from_utf8_lossy(term.backend().writer());
    assert!(!bytes.contains("ignored"));
}

// --- clear_screen ---------------------------------------------------------------------------

#[test]
fn clear_screen_puts_the_viewport_at_the_top_in_one_block() {
    for mode in [ScrollMode::Screen, ScrollMode::Region, ScrollMode::Fallback] {
        let mut rig = Rig::new(H as usize, 2, mode);
        let logs: Vec<String> = (0..50).map(|i| format!("log{i}")).collect();
        let logs: Vec<&str> = logs.iter().map(String::as_str).collect();
        rig.commit(&logs, &["status", "> "]);
        assert_bottom(&rig, &["status", ">"]);
        rig.term.clear_screen();
        rig.term.insert_before(1, |buf| {
            buf.set_string(0, 0, "after", Style::new());
        });
        let stats = rig.commit(&[], &["status", "> x"]);
        assert!(stats.erased_screen, "{mode:?}");
        let screen = rig.screen();
        assert_eq!(
            &screen[..3],
            ["after", "status", "> x"],
            "{mode:?}: {screen:#?}"
        );
        assert!(
            screen[3..].iter().all(String::is_empty),
            "{mode:?}: {screen:#?}"
        );
        // The logs that had scrolled off stay in the history (the visible ones are erased).
        assert!(
            rig.sim.scrollback.iter().any(|line| line == "log30"),
            "{mode:?}: scrollback lost: {:?}",
            rig.sim.scrollback
        );
        // Typing still works; output scrolls normally once the screen fills.
        rig.commit(&[], &["status", "> xy"]);
        assert_eq!(rig.screen()[2], "> xy");
        let more: Vec<String> = (0..20).map(|i| format!("more{i}")).collect();
        let more: Vec<&str> = more.iter().map(String::as_str).collect();
        rig.commit(&more, &["status", "> xy"]);
        assert_bottom(&rig, &["status", "> xy"]);
        assert_eq!(rig.screen()[H as usize - 3], "more19", "{mode:?}");
    }
}

// --- a resize the program learns of late ---------------------------------------------------

/// A progress bar drawn every few milliseconds, with a log line now and then, while the
/// terminal is resized: xterm.js (VS Code) resizes its screen, moving the content and the
/// cursor, before the pty reports the new size, so tilefab draws frames meanwhile in the
/// coordinates of the old screen. Every log line must be kept, once and in order, and no
/// copy of the bar may be left above the viewport.
fn resize_learned_late(mode: ScrollMode, heights: &[u16]) {
    let mut rig = Rig::new(12, 1, mode);
    let mut logs = Vec::new();
    let mut frame = 0;
    let mut tick = |rig: &mut Rig, log: bool| {
        let line = format!("log{}", logs.len());
        let bar = format!("bar {frame}");
        frame += 1;
        let inserted: &[&str] = if log { &[&line] } else { &[] };
        rig.commit(inserted, &[&bar]);
        if log {
            logs.push(line);
        }
    };
    for i in 0..4 {
        tick(&mut rig, i % 2 == 0);
    }
    for &height in heights {
        // The emulator resizes; the pty still reports the old size.
        rig.sim.resize_with(W, height, Growth::PullScrollback);
        for i in 0..4 {
            tick(&mut rig, i % 2 == 0);
        }
        // The pty catches up: tilefab sees the new size and queries the cursor.
        let (x, y) = rig.sim.cursor;
        let backend = rig.term.backend_mut();
        backend.set_fixed_size(Size::new(W, height));
        backend.set_fixed_cursor(Position::new(x, y));
        for i in 0..4 {
            tick(&mut rig, i % 2 == 0);
        }
    }

    let all = rig.sim.all_lines();
    let kept: Vec<&String> = all.iter().filter(|line| line.starts_with("log")).collect();
    assert_eq!(kept, logs.iter().collect::<Vec<_>>(), "lines: {all:#?}");
    let bars = all.iter().filter(|line| line.starts_with("bar")).count();
    assert_eq!(bars, 1, "copies of the bar: {all:#?}");
    assert!(
        all.last().is_some_and(|line| line.starts_with("bar")),
        "{all:#?}"
    );
}

#[test]
fn a_growth_learned_late_keeps_every_line() {
    for mode in [ScrollMode::Screen, ScrollMode::Fallback] {
        resize_learned_late(mode, &[H + 3, H + 6]);
    }
}

#[test]
fn a_shrink_learned_late_keeps_every_line() {
    for mode in [ScrollMode::Screen, ScrollMode::Fallback] {
        resize_learned_late(mode, &[H - 2, H - 5]);
    }
}

#[test]
fn resizes_back_and_forth_learned_late_keep_every_line() {
    for mode in [ScrollMode::Screen, ScrollMode::Fallback] {
        resize_learned_late(mode, &[H + 4, H - 3, H + 2, H]);
    }
}

// --- a cursor reply that does not match the screen ----------------------------------------

/// A block of lines ending with a table border, inserted in one commit above a one-row
/// prompt at the bottom of the screen, then the resizes of `steps` (width, height). After
/// each one, the cursor query gets a reply `rows_above` rows above the real cursor (a reply
/// raced by the reflow or by a later resize), or fails when `rows_above` is `None`. The
/// viewport must never land on the border: `ESC[J` from a row too high used to erase the last
/// line inserted, and the prompt took its place.
fn resize_with_a_wrong_reply(mode: ScrollMode, steps: &[(u16, u16)], rows_above: Option<u16>) {
    let mut rig = Rig::new(12, 1, mode);
    rig.commit(&[], &["> "]);
    let block = ["| 1 | a", "| 2 | b", "| 3 | c", "|---|---"];
    rig.commit(&block, &["> "]);
    for &(width, height) in steps {
        rig.sim.resize_with(width, height, Growth::PullScrollback);
        let (x, y) = rig.sim.cursor;
        let backend = rig.term.backend_mut();
        backend.set_fixed_size(Size::new(width, height));
        match rows_above {
            Some(rows) => backend.set_fixed_cursor(Position::new(x, y.saturating_sub(rows))),
            None => backend.fail_cursor_queries(),
        }
        // Twice: a reply below the screen puts the resize off to the next draw.
        rig.commit(&[], &["> l"]);
        rig.commit(&[], &["> li"]);
    }

    let all = rig.sim.all_lines();
    let kept: Vec<&str> = all
        .iter()
        .map(String::as_str)
        .filter(|line| line.starts_with('|'))
        .collect();
    assert_eq!(
        kept, block,
        "{mode:?}, steps {steps:?}, reply {rows_above:?}: {all:#?}"
    );
    assert!(
        all.last().is_some_and(|line| line.starts_with("> li")),
        "{mode:?}, steps {steps:?}, reply {rows_above:?}: {all:#?}"
    );
}

/// Resizes where `lowest_top` sets no floor (the screen does not grow), and a shrink undone
/// over two draws.
const RESIZES_WITHOUT_GROWTH: [&[(u16, u16)]; 6] = [
    &[(W - 6, H)],
    &[(W + 6, H)],
    &[(W, H - 1)],
    &[(W + 6, H - 2)],
    &[(W, H - 3), (W, H)],
    &[(W - 6, H), (W, H)],
];

#[test]
fn a_cursor_reply_one_row_too_high_erases_no_line() {
    for mode in [ScrollMode::Screen, ScrollMode::Fallback] {
        for steps in RESIZES_WITHOUT_GROWTH {
            resize_with_a_wrong_reply(mode, steps, Some(1));
        }
    }
}

#[test]
fn a_failed_cursor_query_after_a_resize_erases_no_line() {
    for mode in [ScrollMode::Screen, ScrollMode::Fallback] {
        for steps in RESIZES_WITHOUT_GROWTH {
            resize_with_a_wrong_reply(mode, steps, None);
        }
    }
}

/// A short log line inserted where a longer viewport row stood must not leave written
/// spaces after its text: they become content in the terminal (copy/paste, scrollback).
#[test]
fn short_log_over_a_longer_task_row_writes_no_trailing_spaces() {
    let mut rig = at_bottom(ScrollMode::Screen);
    rig.commit(
        &[],
        &["task #1 running xxxxxxxxxx", "beta 20%", "gamma 5%", ">"],
    );
    rig.commit(&["done"], &["beta 20%", "gamma 5%", ">"]);
    let bytes = String::from_utf8_lossy(&rig.last).to_string();
    let at = bytes.find("done").expect("inserted line written");
    // The rest of the inserted row, up to the move back to the viewport (CSI n B).
    let after = &bytes[at + 4..];
    let row = &after[..after.find('B').unwrap_or(after.len())];
    let spaces = row.matches(' ').count();
    assert_eq!(
        spaces, 0,
        "spaces written after the inserted line: {spaces}; {row:?}"
    );
    // The end of the old row is erased right after the text, without a move.
    assert!(
        bytes.contains("done\x1b[K"),
        "no erase right after the inserted line: {bytes:?}"
    );
}

/// The simulator keeps printed spaces at the end of a line, as a terminal does: the log
/// lines, on screen then in the scrollback, end with their text in every scroll mode.
#[test]
fn log_lines_over_longer_viewport_rows_end_with_their_text_in_the_scrollback() {
    for mode in [ScrollMode::Screen, ScrollMode::Region, ScrollMode::Fallback] {
        let mut rig = at_bottom(mode);
        rig.commit(
            &[],
            &[
                "task #1 running xxxxxxxxxx",
                "task #2 running yyyy",
                "gamma 5%",
                ">",
            ],
        );
        rig.commit(&["done #1"], &["task #2 running yyyy", "gamma 5%", ">"]);
        rig.commit(&["#2"], &["gamma 5%", ">"]);
        // Push everything into the scrollback.
        for i in 0..H {
            rig.commit(&[&format!("log {i}")], &[">"]);
        }
        let lines = rig.sim.all_lines();
        for wanted in ["done #1", "#2"] {
            assert!(
                lines.iter().any(|line| line == wanted),
                "mode {mode:?}: {wanted:?} not found as a whole line in {lines:#?}"
            );
        }
        assert!(
            lines.iter().all(|line| !line.ends_with(' ')),
            "mode {mode:?}: a line ends with written spaces: {lines:#?}"
        );
    }
}
