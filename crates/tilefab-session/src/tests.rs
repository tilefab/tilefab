//! Tests of the session on a simulated terminal.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use tilefab_core::layout::Size;
use tilefab_core::text::Line;
use tilefab_input::{EditorConfig, Mask};

use crate::shared::{Item, LateSink};
use crate::{AfterClose, Session, SessionEvent, SessionOptions, SessionWriter, SimulatedTerminal};

fn open(options: SessionOptions) -> (Session, SimulatedTerminal) {
    Session::open_simulated(options, Size::new(80, 24)).unwrap()
}

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn ctrl(c: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

fn type_text(terminal: &SimulatedTerminal, text: &str) {
    for c in text.chars() {
        terminal.push(key(KeyCode::Char(c)));
    }
}

/// Wait until `condition` holds, for at most 10 s.
fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The last non-empty row of the screen (the prompt, at rest).
fn prompt_row(terminal: &SimulatedTerminal) -> String {
    terminal
        .screen_lines()
        .into_iter()
        .rfind(|line| !line.is_empty())
        .unwrap_or_default()
}

/// Replace stderr, for the writes after close, with a buffer.
fn capture_stderr(session: &Session, terminal: bool) -> Arc<Mutex<Vec<u8>>> {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    *session.shared().late_sink.lock().unwrap() = LateSink::Memory {
        buffer: Arc::clone(&buffer),
        terminal,
    };
    buffer
}

fn text_of(buffer: &Mutex<Vec<u8>>) -> String {
    String::from_utf8(buffer.lock().unwrap().clone()).unwrap()
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
}

#[test]
fn typing_during_a_flood_of_output_loses_nothing() {
    let (session, terminal) = open(SessionOptions::new("> ").output_budget(4096));
    let writers: Vec<_> = (0..4)
        .map(|t| {
            let mut out = session.writer();
            std::thread::spawn(move || {
                for i in 0..2500 {
                    writeln!(out, "w{t}-{i:04}").unwrap();
                }
            })
        })
        .collect();
    type_text(&terminal, "hello");
    for writer in writers {
        writer.join().unwrap();
    }
    wait_until("all the output drawn", || {
        let lines = terminal.all_lines();
        (0..4).all(|t| lines.contains(&format!("w{t}-2499")))
    });
    wait_until("the prompt", || prompt_row(&terminal) == "> hello");
    let lines = terminal.all_lines();
    for t in 0..4 {
        for i in 0..2500 {
            let marker = format!("w{t}-{i:04}");
            let count = lines.iter().filter(|line| **line == marker).count();
            assert_eq!(count, 1, "{marker} printed {count} times");
        }
    }
    session.finish_blocking(None).unwrap();
}

#[test]
fn one_write_is_never_interleaved_with_another_writer() {
    let (session, terminal) = open(SessionOptions::new("> "));
    let other = {
        let mut out = session.writer();
        std::thread::spawn(move || {
            for i in 0..300 {
                writeln!(out, "other {i}").unwrap();
            }
        })
    };
    let mut out = session.writer();
    for i in 0..100 {
        write!(out, "block {i} a\nblock {i} b\nblock {i} c\n").unwrap();
    }
    other.join().unwrap();
    session.finish_blocking(None).unwrap();
    let lines = terminal.all_lines();
    for i in 0..100 {
        let a = lines
            .iter()
            .position(|line| *line == format!("block {i} a"))
            .unwrap();
        assert_eq!(lines[a + 1], format!("block {i} b"));
        assert_eq!(lines[a + 2], format!("block {i} c"));
    }
}

#[test]
fn flush_and_drop_queue_a_partial_line_and_crlf_is_one_line() {
    let (session, terminal) = open(SessionOptions::new("> "));
    let mut out = session.writer();
    write!(out, "partial").unwrap();
    out.flush().unwrap();
    write!(out, "windows\r\nnext").unwrap();
    drop(out);
    let mut other = session.writer();
    write!(other, "dropped without newline").unwrap();
    drop(other);
    session.finish_blocking(None).unwrap();
    let lines = terminal.all_lines();
    for expected in ["partial", "windows", "next", "dropped without newline"] {
        assert!(
            lines.iter().any(|line| line == expected),
            "{expected}: {lines:?}"
        );
    }
    assert!(!lines.iter().any(|line| line.contains('\r')));
}

#[test]
fn a_long_line_without_a_line_break_is_cut_and_loses_nothing() {
    let (session, terminal) = open(SessionOptions::new("> ").output_budget(4096));
    // More than two lines of the maximum length (64 KiB), in one `write`.
    let text = "0123456789".repeat(15_000);
    let mut out = session.writer();
    out.write_all(text.as_bytes()).unwrap();
    drop(out);
    session.finish_blocking(None).unwrap();
    let drawn: String = terminal
        .all_lines()
        .into_iter()
        .filter(|line| !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit()))
        .collect();
    assert_eq!(drawn, text);
}

/// Keep the owner thread busy until the returned sender is used (or dropped): what is queued
/// meanwhile reaches it in one batch.
fn hold_owner(session: &Session) -> std::sync::mpsc::Sender<()> {
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let (held, is_held) = std::sync::mpsc::channel();
    session.shared().push(Item::Run(Box::new(move || {
        held.send(()).unwrap();
        let _ = wait.recv();
    })));
    is_held.recv_timeout(Duration::from_secs(10)).unwrap();
    release
}

#[test]
fn output_is_wrapped_at_the_width_it_is_drawn_at() {
    let (session, terminal) = open(SessionOptions::new("> "));
    // The line and the resize reach the owner thread in one batch.
    let release = hold_owner(&session);
    let mut out = session.writer();
    writeln!(out, "{}", "0123456789".repeat(16)).unwrap();
    terminal.resize(Size::new(30, 24));
    release.send(()).unwrap();
    session.finish_blocking(None).unwrap();
    // Wrapped at 30 columns, the width it is drawn at: not at 80, then cut to 30.
    let widths: Vec<usize> = terminal
        .all_lines()
        .iter()
        .filter(|line| !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit()))
        .map(String::len)
        .collect();
    assert_eq!(widths, [30, 30, 30, 30, 30, 10]);
}

#[test]
fn the_owner_thread_never_waits_for_the_budget() {
    let (session, terminal) = open(SessionOptions::new("> ").output_budget(0));
    // Exhaust the budget: the session cannot draw while the first frame is being made.
    let writer = session.writer();
    let (done, finished) = std::sync::mpsc::channel();
    session.shared().push(Item::Run(Box::new(move || {
        // A `tracing` subscriber writing into the session, as an application's logger does,
        // and a warning raised on the owner thread (as tilefab's own warnings are).
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            for i in 0..100 {
                tracing::warn!("warning {i} from the owner thread");
            }
        });
        done.send(()).unwrap();
    })));
    finished
        .recv_timeout(Duration::from_secs(10))
        .expect("the owner thread blocked on its own writes");
    wait_until("the warnings drawn", || {
        terminal
            .all_lines()
            .iter()
            .any(|line| line.contains("warning 99 from the owner thread"))
    });
    session.finish_blocking(None).unwrap();
}

#[test]
fn a_dropped_next_event_future_loses_no_line() {
    runtime().block_on(async {
        let (mut session, terminal) = open(SessionOptions::new("> ").echo_submitted(false));
        let typist = std::thread::spawn(move || {
            for i in 0..50 {
                type_text(&terminal, &format!("line {i}"));
                terminal.push(key(KeyCode::Enter));
            }
            terminal
        });
        let mut lines = Vec::new();
        let mut dropped = 0;
        while lines.len() < 50 {
            tokio::select! {
                event = session.next_event() => match event.unwrap() {
                    SessionEvent::Line(line) => lines.push(line),
                    other => panic!("unexpected {other:?}"),
                },
                () = tokio::task::yield_now() => dropped += 1,
            }
        }
        assert!(dropped > 0, "the future was never dropped");
        let expected: Vec<String> = (0..50).map(|i| format!("line {i}")).collect();
        assert_eq!(lines, expected);
        let _terminal = typist.join().unwrap();
        session.finish(None).await.unwrap();
    });
}

#[test]
fn next_event_survives_1000_drops() {
    runtime().block_on(async {
        let (mut session, terminal) = open(SessionOptions::new("> "));
        for _ in 0..1000 {
            let _ = tokio::time::timeout(Duration::ZERO, session.next_event()).await;
        }
        type_text(&terminal, "kept");
        terminal.push(key(KeyCode::Enter));
        let mut dropped = 0;
        let line = loop {
            if let Ok(event) = tokio::time::timeout(Duration::ZERO, session.next_event()).await {
                break event.unwrap();
            }
            dropped += 1;
            tokio::time::sleep(Duration::from_millis(1)).await;
        };
        assert_eq!(
            line,
            SessionEvent::Line("kept".into()),
            "after {dropped} drops"
        );
        session.finish(None).await.unwrap();
    });
}

#[test]
fn finish_drains_the_output_and_prints_the_message() {
    let (session, terminal) = open(SessionOptions::new("> "));
    let mut out = session.writer();
    for i in 0..200 {
        writeln!(out, "queued {i}").unwrap();
    }
    session
        .finish_blocking(Some("\x1b[1mgoodbye\x1b[0m"))
        .unwrap();
    let lines = terminal.all_lines();
    let last = lines.iter().position(|line| line == "queued 199").unwrap();
    let message = lines.iter().position(|line| line == "goodbye").unwrap();
    assert!(message > last, "the message comes after the output");
    assert!(
        lines.iter().all(|line| !line.starts_with('>')),
        "viewport left on screen"
    );
}

#[test]
fn writes_during_the_close_wait_then_reach_stderr() {
    let (session, terminal) = open(SessionOptions::new("> "));
    let stderr = capture_stderr(&session, false);
    let mut out = session.writer();
    let writer = std::thread::spawn(move || {
        let mut i = 0;
        // Until the session is closed: the writes after it go to stderr.
        loop {
            writeln!(out, "line {i}").unwrap();
            i += 1;
            if i % 16 == 0 {
                std::thread::sleep(Duration::from_micros(200));
            }
            if i % 64 == 0 && out.shared_is_closed() {
                // A few more, after the close.
                for _ in 0..3 {
                    writeln!(out, "line {i}").unwrap();
                    i += 1;
                }
                return i;
            }
        }
    });
    // Close while the writer runs: once some of its lines are on screen.
    wait_until("the first lines on screen", || {
        terminal
            .all_lines()
            .iter()
            .any(|line| line.starts_with("line "))
    });
    session.finish_blocking(None).unwrap();
    let written = writer.join().unwrap();
    let on_screen: std::collections::HashSet<String> = terminal.all_lines().into_iter().collect();
    let late = text_of(&stderr);
    let late: Vec<&str> = late.lines().collect();
    assert!(!late.is_empty(), "nothing reached stderr");
    // Every line exactly once, and stderr only has the end, in order.
    let first_late: usize = late[0]["line ".len()..].parse().unwrap();
    for i in 0..written {
        let line = format!("line {i}");
        if i < first_late {
            assert!(on_screen.contains(&line), "{line} lost");
        } else {
            assert_eq!(late[i - first_late], line);
            assert!(!on_screen.contains(&line), "{line} printed twice");
        }
    }
}

#[test]
fn writes_after_close_are_discarded_on_request() {
    let (session, _terminal) = open(SessionOptions::new("> ").after_close(AfterClose::Discard));
    let mut out = session.writer();
    session.finish_blocking(None).unwrap();
    let error = writeln!(out, "too late").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn a_late_line_reaches_stderr_filtered() {
    let (session, _terminal) = open(SessionOptions::new("> "));
    let plain = capture_stderr(&session, false);
    let mut out = session.writer();
    session.finish_blocking(None).unwrap();
    writeln!(out, "\x1b[31mred\x1b[0m \x1b]52;c;c2VjcmV0\x07text").unwrap();
    assert_eq!(text_of(&plain), "red text\n");

    let (session, _terminal) = open(SessionOptions::new("> "));
    let styled = capture_stderr(&session, true);
    let mut out = session.writer();
    session.finish_blocking(None).unwrap();
    writeln!(out, "\x1b[31mred\x1b[0m \x1b]52;c;c2VjcmV0\x07text").unwrap();
    assert_eq!(text_of(&styled), "\x1b[0;31mred\x1b[0m text\n");
}

#[test]
fn a_write_error_ends_the_session_once() {
    runtime().block_on(async {
        let (mut session, terminal) =
            open(SessionOptions::new("> ").after_close(AfterClose::Discard));
        let mut out = session.writer();
        terminal.fail_next_write();
        writeln!(out, "this frame fails").unwrap();
        let error = session.next_event().await.unwrap_err();
        assert_eq!(error.to_string(), "injected write error");
        let again = session.next_event().await.unwrap_err();
        assert_eq!(again.kind(), io::ErrorKind::BrokenPipe);
        let finished = session.finish(None).await.unwrap_err();
        assert_eq!(finished.to_string(), "injected write error");
        // The writers are closed.
        assert_eq!(
            writeln!(out, "late").unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    });
}

#[test]
fn the_echo_precedes_the_response() {
    runtime().block_on(async {
        let (mut session, terminal) =
            open(SessionOptions::new(Line::from_ansi("\x1b[1m>\x1b[0m ")));
        let mut out = session.writer();
        type_text(&terminal, "status");
        terminal.push(key(KeyCode::Enter));
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::Line("status".into())
        );
        writeln!(out, "all good").unwrap();
        session.finish(None).await.unwrap();
        let lines = terminal.all_lines();
        let echo = lines.iter().position(|line| line == "> status").unwrap();
        let response = lines.iter().position(|line| line == "all good").unwrap();
        assert_eq!(response, echo + 1);
    });
}

#[test]
fn keys_resize_and_history() {
    runtime().block_on(async {
        let options = SessionOptions::new("> ").editor(EditorConfig::default().auto_history(false));
        let (mut session, terminal) = open(options);
        terminal.push(ctrl('c'));
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::Interrupted {
                abandoned: String::new()
            }
        );
        terminal.push(ctrl('d'));
        assert_eq!(session.next_event().await.unwrap(), SessionEvent::Eof);
        terminal.push(Event::Resize(120, 36));
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::Resized {
                cols: 120,
                rows: 36
            }
        );
        assert_eq!(terminal.screen_lines().len(), 36);
        // History: nothing recorded automatically; `add_history` does it.
        type_text(&terminal, "scan");
        terminal.push(key(KeyCode::Enter));
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::Line("scan".into())
        );
        terminal.push(key(KeyCode::Up));
        session.add_history("scan --all");
        terminal.push(key(KeyCode::Up));
        wait_until("the recalled entry", || {
            prompt_row(&terminal) == "> scan --all"
        });
        session.finish(None).await.unwrap();
    });
}

#[test]
fn clear_screen_and_set_prompt() {
    let (session, terminal) = open(SessionOptions::new("> "));
    let mut out = session.writer();
    for i in 0..40 {
        writeln!(out, "before {i}").unwrap();
    }
    session.clear_screen();
    writeln!(out, "after").unwrap();
    session.set_prompt(Line::from("$ "));
    wait_until("the cleared screen", || {
        let screen = terminal.screen_lines();
        screen[0] == "after" && screen[1] == "$"
    });
    assert!(terminal.screen_lines()[2..].iter().all(String::is_empty));
    session.finish_blocking(None).unwrap();
}

#[test]
fn a_paste_never_submits() {
    runtime().block_on(async {
        let (mut session, terminal) = open(SessionOptions::new("> "));
        terminal.push(Event::Paste("one\ntwo".into()));
        wait_until("the pasted text", || prompt_row(&terminal) == "> one two");
        terminal.push(key(KeyCode::Enter));
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::Line("one two".into())
        );
        session.finish(None).await.unwrap();
    });
}

#[test]
fn capture_yields_filtered_lines() {
    let (mut writer, lines) = SessionWriter::capture();
    let mut clone = writer.clone();
    writeln!(writer, "\x1b[1mone\x1b[0m\ntwo").unwrap();
    write!(clone, "three").unwrap();
    drop(writer);
    drop(clone);
    let texts: Vec<String> = lines
        .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert_eq!(texts, ["one", "two", "three"]);
}

#[test]
fn undrawn_output_survives_a_failure() {
    let (session, terminal) = open(SessionOptions::new("> "));
    let stderr = capture_stderr(&session, false);
    let mut out = session.writer();
    terminal.fail_writes();
    for i in 0..100 {
        writeln!(out, "undrawn {i}").unwrap();
    }
    let error = session.finish_blocking(Some("message")).unwrap_err();
    assert_eq!(error.to_string(), "injected write error");
    writeln!(out, "late").unwrap();
    let text = text_of(&stderr);
    let lines: Vec<&str> = text.lines().collect();
    let mut expected: Vec<String> = (0..100).map(|i| format!("undrawn {i}")).collect();
    expected.push("message".into());
    expected.push("late".into());
    // Rows of the failed frame may be shown twice, never lost: compare without repeats.
    let mut unique: Vec<&str> = Vec::new();
    for line in &lines {
        if !unique.contains(line) {
            unique.push(line);
        }
    }
    assert_eq!(unique, expected);
}

#[test]
fn undrawn_output_is_discarded_on_request() {
    let (session, terminal) = open(SessionOptions::new("> ").after_close(AfterClose::Discard));
    let stderr = capture_stderr(&session, false);
    let mut out = session.writer();
    terminal.fail_writes();
    // Held: the failed draw cannot close the session before every line is written.
    let release = hold_owner(&session);
    for i in 0..100 {
        writeln!(out, "undrawn {i}").unwrap();
    }
    drop(release);
    let error = session.finish_blocking(None).unwrap_err();
    assert_eq!(error.to_string(), "injected write error");
    assert_eq!(text_of(&stderr), "");
}

#[test]
fn ctrl_c_echoes_the_abandoned_line() {
    runtime().block_on(async {
        let (mut session, terminal) = open(SessionOptions::new("> "));
        let mut out = session.writer();
        type_text(&terminal, "lib sc");
        terminal.push(ctrl('c'));
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::Interrupted {
                abandoned: "lib sc".into()
            }
        );
        writeln!(out, "after").unwrap();
        // On an empty line: no echo.
        terminal.push(ctrl('c'));
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::Interrupted {
                abandoned: String::new()
            }
        );
        wait_until("the empty prompt", || prompt_row(&terminal) == ">");
        session.finish(None).await.unwrap();
        let lines = terminal.all_lines();
        let echo = lines.iter().position(|line| line == "> lib sc^C").unwrap();
        assert_eq!(lines[echo + 1], "after");
        assert_eq!(lines.iter().filter(|line| line.ends_with("^C")).count(), 1);
    });
}

#[test]
fn the_size_is_known_from_the_start_and_before_resized() {
    runtime().block_on(async {
        let (mut session, terminal) = open(SessionOptions::new("> "));
        assert_eq!(session.size(), Size::new(80, 24));
        let writer = session.writer();
        assert_eq!(writer.terminal_size(), Size::new(80, 24));
        terminal.push(Event::Resize(100, 30));
        let event = session.next_event().await.unwrap();
        assert_eq!(
            event,
            SessionEvent::Resized {
                cols: 100,
                rows: 30
            }
        );
        assert_eq!(session.size(), Size::new(100, 30));
        assert_eq!(writer.terminal_size(), Size::new(100, 30));
        session.finish(None).await.unwrap();
        assert_eq!(writer.terminal_size(), Size::new(0, 0));
    });
    let (writer, _lines) = SessionWriter::capture_with_size(Size::new(132, 40));
    assert_eq!(writer.terminal_size(), Size::new(132, 40));
    assert_eq!(
        SessionWriter::capture().0.terminal_size(),
        Size::new(80, 24)
    );
}

#[test]
fn ctrl_l_puts_the_prompt_on_the_top_row() {
    let (session, terminal) = open(SessionOptions::new("> "));
    let mut out = session.writer();
    for i in 0..40 {
        writeln!(out, "line {i}").unwrap();
    }
    type_text(&terminal, "draft");
    terminal.push(ctrl('l'));
    wait_until("the prompt at the top", || {
        terminal.screen_lines()[0] == "> draft"
    });
    assert!(terminal.screen_lines()[1..].iter().all(String::is_empty));
    session.finish_blocking(None).unwrap();
}

#[test]
fn status_rows_sit_between_the_output_and_the_prompt() {
    use crate::StatusRow;
    let (session, terminal) = open(SessionOptions::new("> "));
    let mut out = session.writer();
    let rows = |names: &[&str]| -> Vec<StatusRow> {
        names
            .iter()
            .map(|name| StatusRow::Line(Line::from(format!("[{name}]"))))
            .collect()
    };
    session.set_status(rows(&["a", "b", "c"]));
    for i in 0..30 {
        writeln!(out, "out {i}").unwrap();
    }
    let bottom = |terminal: &SimulatedTerminal| -> Vec<String> {
        let screen = terminal.screen_lines();
        screen[screen.len() - 5..].to_vec()
    };
    wait_until("the status above the prompt", || {
        bottom(&terminal) == ["out 29", "[a]", "[b]", "[c]", ">"]
    });
    // A task ends: its last line and the removal of its row in one frame, no blank row.
    session.print_and_set_status("b finished", rows(&["a", "c"]));
    wait_until("the row removed", || {
        let screen = terminal.screen_lines();
        screen[screen.len() - 4..] == ["b finished", "[a]", "[c]", ">"]
    });
    let screen = terminal.screen_lines();
    assert!(
        screen.iter().all(|line| !line.is_empty()),
        "blank row: {screen:#?}"
    );
    session.finish_blocking(None).unwrap();
}

#[test]
fn too_many_status_rows_are_summarized() {
    use crate::StatusRow;
    let (session, terminal) =
        Session::open_simulated(SessionOptions::new("> "), Size::new(40, 10)).unwrap();
    let rows: Vec<StatusRow> = (0..8)
        .map(|i| StatusRow::Line(Line::from(format!("task {i}"))))
        .collect();
    session.set_status(rows);
    // 10 rows: 5 for the viewport, 1 for the prompt: 3 tasks and `+5 more`.
    // Nothing printed yet: the viewport is on the top rows.
    wait_until("the summary", || {
        let screen = terminal.screen_lines();
        screen[..5] == ["task 0", "task 1", "task 2", "+5 more", ">"]
    });
    session.finish_blocking(None).unwrap();
}

#[cfg(feature = "widget")]
#[test]
fn a_line_widget_as_a_status_row() {
    use tilefab_widget::{Entry, LineWidget};
    let (session, terminal) =
        Session::open_simulated(SessionOptions::new("> "), Size::new(30, 10)).unwrap();
    let mut widget = LineWidget::builder("N B0 I10 B0 P")
        .names([Entry::new("build")])
        .barriers([Entry::new(" ")])
        .build()
        .unwrap();
    widget.set_progress(50.0).unwrap();
    session.set_status(vec![widget.into()]);
    // Both rows in one wait: the owner thread may still be drawing the prompt row when the
    // widget row is already there.
    wait_until("the widget and the prompt", || {
        let screen = terminal.screen_lines();
        screen[0] == "build █████░░░░░  50%" && screen[1] == ">"
    });
    session.finish_blocking(None).unwrap();
}

#[cfg(feature = "widget")]
#[test]
fn a_background_task_updates_its_row_while_the_session_waits_for_input() {
    use tilefab_widget::{Entry, LineWidget};
    let (mut session, terminal) =
        Session::open_simulated(SessionOptions::new("> "), Size::new(30, 10)).unwrap();
    let terminal = Arc::new(terminal);
    let status = session.status();
    let screen = Arc::clone(&terminal);
    runtime().block_on(async move {
        let task = tokio::spawn(async move {
            let mut widget = LineWidget::builder("N B0 I10 B0 P")
                .names([Entry::new("scan")])
                .barriers([Entry::new(" ")])
                .build()
                .unwrap();
            let mut seen = Vec::new();
            for percent in [20.0, 60.0, 100.0] {
                widget.set_progress(percent).unwrap();
                status.set(vec![widget.clone().into()]);
                let start = Instant::now();
                loop {
                    let row = screen.screen_lines()[0].clone();
                    if row.ends_with(&format!("{percent:3}%")) {
                        seen.push(row);
                        break;
                    }
                    assert!(start.elapsed() < Duration::from_secs(10), "row: {row:?}");
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
            // Only now does the session get an input event.
            type_text(&screen, "ok");
            screen.push(key(KeyCode::Enter));
            seen
        });
        // No key until the task is done: the rows changed while this awaited.
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::Line("ok".into())
        );
        let seen = task.await.unwrap();
        assert_eq!(
            seen,
            [
                "scan ██░░░░░░░░  20%",
                "scan ██████░░░░  60%",
                "scan ██████████ 100%"
            ]
        );
        session.finish(None).await.unwrap();
    });
}

#[test]
fn a_status_handle_outliving_its_session_queues_nothing() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use crate::StatusRow;
    let (session, _terminal) = open(SessionOptions::new("> "));
    let shared = Arc::clone(session.shared());
    let status = session.status();
    let stop = Arc::new(AtomicBool::new(false));
    let ticks = Arc::new(AtomicU64::new(0));
    let ticker = {
        let stop = Arc::clone(&stop);
        let ticks = Arc::clone(&ticks);
        std::thread::spawn(move || {
            let mut i = 0_u64;
            while !stop.load(Ordering::SeqCst) {
                status.set(vec![StatusRow::Line(Line::from(format!("tick {i}")))]);
                i += 1;
                ticks.store(i, Ordering::SeqCst);
            }
            status.clear();
            i
        })
    };
    wait_until("a few ticks", || {
        !shared.lock().items.is_empty() || ticker.is_finished()
    });
    drop(session);
    // The ticker keeps going after the session ended: nothing is queued any more, however
    // many ticks it makes (counted, not timed, so that a slow machine cannot skip them).
    let after_drop = ticks.load(Ordering::SeqCst);
    wait_until("ticks after the end of the session", || {
        ticks.load(Ordering::SeqCst) >= after_drop + 100
    });
    assert!(shared.lock().items.is_empty());
    stop.store(true, Ordering::SeqCst);
    let made = ticker.join().expect("the ticker panicked");
    assert!(made > after_drop);
    assert!(shared.lock().items.is_empty());
}

/// Completes the word after `lib ` with a subcommand.
struct LibCommands;

impl tilefab_input::Completer for LibCommands {
    fn complete(&self, line: &str, cursor: usize) -> tilefab_input::Completions {
        let typed = &line[..cursor];
        let Some(word) = typed.strip_prefix("lib ") else {
            return tilefab_input::Completions::default();
        };
        let candidates = ["check", "clean", "scan"]
            .into_iter()
            .filter(|name| name.starts_with(word))
            .map(|name| tilefab_input::Candidate::new(name).append_space())
            .collect();
        tilefab_input::Completions {
            start: "lib ".len(),
            candidates,
        }
    }
}

#[test]
fn the_completer_of_the_options_completes_on_tab() {
    let (session, terminal) = open(SessionOptions::new("> ").completer(LibCommands));
    type_text(&terminal, "lib ch");
    terminal.push(key(KeyCode::Tab));
    wait_until("the completion", || prompt_row(&terminal) == "> lib check");
    // An ambiguous word: the second Tab opens the menu below the prompt.
    terminal.push(ctrl('u'));
    type_text(&terminal, "lib c");
    terminal.push(key(KeyCode::Tab));
    terminal.push(key(KeyCode::Tab));
    // The menu, in columns on the row below the prompt.
    wait_until("the menu", || {
        let screen = terminal.screen_lines();
        screen.len() > 1
            && screen.iter().any(|line| line.starts_with("> lib c"))
            && screen.iter().any(|line| {
                line.contains("check") && line.contains("clean") && !line.starts_with('>')
            })
    });
    session.finish_blocking(None).unwrap();
}

/// A hinter that always suggests `!`.
struct Fixed;

impl tilefab_input::Hinter for Fixed {
    fn hint(&self, _line: &str, _history: &tilefab_input::History) -> Option<String> {
        Some("!".into())
    }
}

#[test]
fn hinter_none_turns_the_hints_off() {
    let history = || {
        let mut history = tilefab_input::History::new(10);
        history.add("status --all");
        history
    };
    let options = |hinter: Option<Box<dyn tilefab_input::Hinter>>| {
        SessionOptions::new("> ").history(history()).hinter(hinter)
    };
    // The default hinter shows the rest of the entry, dimmed.
    let (session, terminal) = open(SessionOptions::new("> ").history(history()));
    type_text(&terminal, "sta");
    wait_until("the hint", || prompt_row(&terminal) == "> status --all");
    session.finish_blocking(None).unwrap();
    // Without a hinter: only what was typed.
    let (session, terminal) = open(options(None));
    type_text(&terminal, "sta");
    // The hint is drawn in the same frame as the text it follows (`render` brings it up to
    // date): a frame with the typed text alone shows there is none.
    wait_until("the typed text", || prompt_row(&terminal) == "> sta");
    session.finish_blocking(None).unwrap();
    // A custom hinter.
    let (session, terminal) = open(options(Some(Box::new(Fixed))));
    type_text(&terminal, "x");
    wait_until("the custom hint", || prompt_row(&terminal) == "> x!");
    session.finish_blocking(None).unwrap();
}

#[cfg(unix)]
#[test]
fn a_history_write_error_is_reported_once() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("tilefab-session-history-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("history");
    let (history, error) = tilefab_input::History::with_file(&path, 10);
    assert!(error.is_none());
    std::fs::write(&path, "").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    let (session, _terminal) = open(SessionOptions::new("> ").history(history));
    assert!(session.take_history_error().is_none());
    session.add_history("scan");
    wait_until("the error", || {
        let error = session.take_history_error();
        error.is_some()
    });
    assert!(session.take_history_error().is_none(), "reported once");
    session.finish_blocking(None).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A red span, then a plain one.
fn styled_line(red: &str, plain: &str) -> Line<'static> {
    use tilefab_core::style::{Color, Style};
    use tilefab_core::text::Span;
    Line::from(vec![
        Span::styled(red.to_string(), Style::new().fg(Color::Red)),
        Span::raw(plain.to_string()),
    ])
}

#[test]
fn a_styled_line_gives_the_cells_of_the_same_text_written_as_sgr() {
    use tilefab_core::buffer::Buffer;
    use tilefab_core::layout::Rect;

    use crate::shared::Lines;
    let styled = styled_line("red", " plain");
    let decoded = Lines::Ansi(vec!["\x1b[31mred\x1b[0m plain".into()]).into_lines();
    let cells = |line: &Line<'_>| {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 1));
        line.render_to(buf.area(), &mut buf);
        buf
    };
    assert_eq!(cells(&styled), cells(&decoded[0]));
    // On screen: the same text, by both paths.
    let (session, terminal) = open(SessionOptions::new("> "));
    let mut out = session.writer();
    writeln!(out, "\x1b[31mred\x1b[0m plain (ansi)").unwrap();
    out.write_lines([styled_line("red", " plain (styled)")])
        .unwrap();
    session.finish_blocking(None).unwrap();
    let lines = terminal.all_lines();
    for expected in ["red plain (ansi)", "red plain (styled)"] {
        assert!(lines.iter().any(|line| line == expected), "{lines:?}");
    }
}

#[test]
fn styled_lines_keep_their_order_with_every_other_writer() {
    use crate::StatusRow;
    let (session, terminal) = open(SessionOptions::new("> ").output_budget(256));
    let threads: Vec<_> = ["a", "b"]
        .into_iter()
        .map(|name| {
            let mut out = session.writer();
            let status = session.status();
            std::thread::spawn(move || {
                for i in 0..100 {
                    writeln!(out, "{name}{i:03} ansi").unwrap();
                    out.write_lines([Line::from(format!("{name}{i:03} styled"))])
                        .unwrap();
                    status.set(vec![StatusRow::Line(Line::from(format!("{name}{i}")))]);
                    status
                        .print_lines_and_set(
                            [Line::from(format!("{name}{i:03} status"))],
                            Vec::new(),
                        )
                        .unwrap();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    session.finish_blocking(None).unwrap();
    let lines = terminal.all_lines();
    for name in ["a", "b"] {
        let mine: Vec<&String> = lines.iter().filter(|line| line.starts_with(name)).collect();
        let expected: Vec<String> = (0..100)
            .flat_map(|i| ["ansi", "styled", "status"].map(|kind| format!("{name}{i:03} {kind}")))
            .collect();
        assert_eq!(mine, expected.iter().collect::<Vec<_>>(), "{name}");
    }
}

#[test]
fn a_partial_line_is_printed_before_styled_lines() {
    let (session, terminal) = open(SessionOptions::new("> "));
    let mut out = session.writer();
    write!(out, "abc").unwrap();
    out.write_lines([Line::from("x")]).unwrap();
    write!(out, "\nend\n").unwrap();
    session.finish_blocking(None).unwrap();
    let lines = terminal.all_lines();
    let start = lines.iter().position(|line| line == "abc").unwrap();
    assert_eq!(lines[start..start + 4], ["abc", "x", "", "end"]);
}

/// A span with a line break, ESC, a bidi override and a line separator.
const HOSTILE: &str = "a\nb\x1b[31mc\u{202E}d\u{2028}e";

#[test]
fn a_styled_line_is_one_line_without_the_characters_never_shown() {
    let (session, terminal) = open(SessionOptions::new("> "));
    let mut out = session.writer();
    out.write_lines([styled_line(HOSTILE, "!")]).unwrap();
    session.print_lines_and_set_status([styled_line(HOSTILE, "?")], Vec::new());
    session.finish_blocking(None).unwrap();
    let lines = terminal.all_lines();
    for expected in ["ab[31mcde!", "ab[31mcde?"] {
        assert_eq!(
            lines.iter().filter(|line| *line == expected).count(),
            1,
            "{lines:?}"
        );
    }
    // After the close: on stderr, plain and styled.
    for (terminal, expected) in [
        (false, "ab[31mcde!\n"),
        (true, "\x1b[0;31mab[31mcde\x1b[0m!\n"),
    ] {
        let (session, _terminal) = open(SessionOptions::new("> "));
        let stderr = capture_stderr(&session, terminal);
        let mut out = session.writer();
        session.finish_blocking(None).unwrap();
        out.write_lines([styled_line(HOSTILE, "!")]).unwrap();
        assert_eq!(text_of(&stderr), expected);
    }
    // Discarded on request.
    let (session, _terminal) = open(SessionOptions::new("> ").after_close(AfterClose::Discard));
    let mut out = session.writer();
    session.finish_blocking(None).unwrap();
    let error = out.write_lines([Line::from("late")]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn write_lines_waits_for_room_in_the_budget() {
    let (session, terminal) = open(SessionOptions::new("> ").output_budget(0));
    let release = hold_owner(&session);
    let mut out = session.writer();
    let (done, finished) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        // The first call is let in (nothing waits yet), the second one waits.
        out.write_lines([Line::from("first")]).unwrap();
        out.write_lines([Line::from("second")]).unwrap();
        done.send(()).unwrap();
    });
    assert!(
        finished.recv_timeout(Duration::from_millis(200)).is_err(),
        "the writer did not wait"
    );
    release.send(()).unwrap();
    finished
        .recv_timeout(Duration::from_secs(10))
        .expect("the writer never resumed");
    writer.join().unwrap();
    session.finish_blocking(None).unwrap();
    let lines = terminal.all_lines();
    assert!(lines.contains(&"first".to_string()) && lines.contains(&"second".to_string()));
}

#[test]
fn captured_styled_lines_are_unchanged() {
    let line = styled_line(HOSTILE, "!");
    let (mut writer, mut lines) = SessionWriter::capture();
    writer.write_lines([line.clone()]).unwrap();
    assert_eq!(lines.try_next().unwrap(), line);
    let (status, mut updates) = crate::SessionStatus::capture();
    status
        .print_lines_and_set([line.clone()], Vec::new())
        .unwrap();
    assert_eq!(updates.try_next().unwrap().lines, [line]);
}

/// Completes the word after `lib ` with `chown`.
struct OtherCommands;

impl tilefab_input::Completer for OtherCommands {
    fn complete(&self, line: &str, cursor: usize) -> tilefab_input::Completions {
        let candidates = line[..cursor]
            .strip_prefix("lib ")
            .filter(|word| "chown".starts_with(word))
            .map(|_| tilefab_input::Candidate::new("chown").append_space())
            .into_iter()
            .collect();
        tilefab_input::Completions {
            start: "lib ".len(),
            candidates,
        }
    }
}

#[test]
fn keys_before_and_after_set_completer_use_the_old_and_the_new_one() {
    runtime().block_on(async {
        let (mut session, terminal) = open(
            SessionOptions::new("> ")
                .completer(LibCommands)
                .echo_submitted(false),
        );
        let control = session.control();
        // All queued at once: the order of the queue decides.
        type_text(&terminal, "lib ch");
        terminal.push(key(KeyCode::Tab));
        terminal.push(key(KeyCode::Enter));
        control.set_completer(Some(Box::new(OtherCommands)));
        type_text(&terminal, "lib ch");
        terminal.push(key(KeyCode::Tab));
        terminal.push(key(KeyCode::Enter));
        control.set_completer(None);
        type_text(&terminal, "lib ch");
        terminal.push(key(KeyCode::Tab));
        terminal.push(key(KeyCode::Enter));
        for expected in ["lib check ", "lib chown ", "lib ch"] {
            assert_eq!(
                session.next_event().await.unwrap(),
                SessionEvent::Line(expected.into())
            );
        }
        session.finish(None).await.unwrap();
    });
}

#[test]
fn set_hinter_changes_the_hint_of_the_next_frame() {
    let (session, terminal) = open(SessionOptions::new("> "));
    type_text(&terminal, "x");
    wait_until("the typed text", || prompt_row(&terminal) == "> x");
    session.set_hinter(Some(Box::new(Fixed)));
    wait_until("the new hint", || prompt_row(&terminal) == "> x!");
    session.control().set_hinter(None);
    wait_until("no hint", || prompt_row(&terminal) == "> x");
    session.finish_blocking(None).unwrap();
}

#[test]
fn a_prompt_set_after_a_write_is_never_drawn_before_it() {
    let (session, terminal) = open(SessionOptions::new("> "));
    let mut out = session.writer();
    let control = session.control();
    let worker = std::thread::spawn(move || {
        for i in 0..200 {
            writeln!(out, "marker {i}").unwrap();
            control.set_prompt(Line::from(format!("p{i}> ")));
        }
    });
    let start = Instant::now();
    loop {
        // One snapshot: the history, the screen, and the prompt on its last row.
        let lines = terminal.all_lines();
        let prompt = lines.last().cloned().unwrap_or_default();
        if let Some(i) = prompt
            .strip_prefix('p')
            .and_then(|rest| rest.split_once('>'))
            .and_then(|(i, _)| i.parse::<usize>().ok())
        {
            assert!(
                lines.contains(&format!("marker {i}")),
                "prompt p{i} drawn before its write"
            );
            if i == 199 {
                break;
            }
        }
        assert!(start.elapsed() < Duration::from_secs(10), "timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
    worker.join().unwrap();
    session.finish_blocking(None).unwrap();
}

#[test]
fn add_history_from_a_handle_reaches_the_history_navigation() {
    let options = SessionOptions::new("> ").editor(EditorConfig::default().auto_history(false));
    let (session, terminal) = open(options);
    let control = session.control();
    std::thread::spawn(move || control.add_history("deploy --all"))
        .join()
        .unwrap();
    terminal.push(key(KeyCode::Up));
    wait_until("the recalled entry", || {
        prompt_row(&terminal) == "> deploy --all"
    });
    session.finish_blocking(None).unwrap();
}

#[test]
fn a_control_handle_outliving_its_session_queues_nothing() {
    let (session, _terminal) = open(SessionOptions::new("> "));
    let shared = Arc::clone(session.shared());
    let control = session.control();
    assert!(control.is_open());
    session.finish_blocking(None).unwrap();
    assert!(!control.is_open());
    control.set_prompt(Line::from("late> "));
    control.set_completer(Some(Box::new(LibCommands)));
    control.set_hinter(None);
    control.add_history("late");
    control.clear_screen();
    assert!(shared.lock().items.is_empty());
    drop(control);
}

#[test]
fn control_is_closed_from_the_start_of_finish() {
    let (session, _terminal) = open(SessionOptions::new("> "));
    let control = session.control();
    // The owner thread is held: `finish` is requested but not served yet.
    let release = hold_owner(&session);
    let shared = Arc::clone(session.shared());
    let finishing = std::thread::spawn(move || session.finish_blocking(None));
    wait_until("finish requested", || shared.lock().finish_requested);
    assert!(!control.is_open());
    control.set_prompt(Line::from("late> "));
    assert!(shared.lock().items.is_empty());
    release.send(()).unwrap();
    finishing.join().unwrap().unwrap();
}

#[test]
fn try_write_is_refused_while_the_terminal_lags_then_accepted() {
    let (session, terminal) = open(SessionOptions::new("> ").output_budget(10));
    let release = hold_owner(&session);
    let mut out = session.writer();
    out.try_write(b"0123456789ab\n").unwrap();
    // Over the budget: `write` would wait, `try_write` is refused, the partial line kept.
    out.try_write(b"part").unwrap();
    let error = out.try_write(b"ial\nmore").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    let error = out.try_write_lines([Line::from("styled")]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    release.send(()).unwrap();
    wait_until("room in the budget", || out.try_write(b"\nafter\n").is_ok());
    session.finish_blocking(None).unwrap();
    let lines = terminal.all_lines();
    for expected in ["0123456789ab", "part", "after"] {
        assert!(lines.iter().any(|line| line == expected), "{lines:?}");
    }
    for refused in ["partial", "more", "styled"] {
        assert!(!lines.iter().any(|line| line == refused), "{lines:?}");
    }
}

#[test]
fn try_write_after_the_close_goes_to_stderr() {
    let (session, _terminal) = open(SessionOptions::new("> "));
    let stderr = capture_stderr(&session, false);
    let mut out = session.writer();
    session.finish_blocking(None).unwrap();
    out.try_write(b"late\n").unwrap();
    out.try_write_lines([Line::from("styled")]).unwrap();
    assert_eq!(text_of(&stderr), "late\nstyled\n");
}

#[test]
fn try_write_on_the_owner_thread_is_never_refused() {
    let (session, terminal) = open(SessionOptions::new("> ").output_budget(0));
    let mut out = session.writer();
    let (done, finished) = std::sync::mpsc::channel();
    session.shared().push(Item::Run(Box::new(move || {
        // Far over the budget, nothing drawn meanwhile.
        let refused = (0..100)
            .filter(|i| out.try_write(format!("owner {i}\n").as_bytes()).is_err())
            .count();
        done.send(refused).unwrap();
    })));
    assert_eq!(finished.recv_timeout(Duration::from_secs(10)).unwrap(), 0);
    session.finish_blocking(None).unwrap();
    assert!(terminal.all_lines().contains(&"owner 99".to_string()));
}

#[test]
fn a_secret_is_masked_never_echoed_nor_recorded_and_the_draft_comes_back() {
    runtime().block_on(async {
        let (mut session, terminal) = open(SessionOptions::new("> "));
        type_text(&terminal, "status");
        terminal.push(key(KeyCode::Enter));
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::Line("status".into())
        );
        // Typed before the request: the normal line keeps it.
        type_text(&terminal, "run deploy");
        session.ask_secret(Line::from("token: "), Mask::Char('*'));
        type_text(&terminal, "hunter2");
        wait_until("the masked secret", || {
            prompt_row(&terminal) == "token: *******"
        });
        terminal.push(key(KeyCode::Enter));
        let event = session.next_event().await.unwrap();
        assert!(!format!("{event:?}").contains("hunter2"), "{event:?}");
        let SessionEvent::Secret(secret) = event else {
            panic!("expected a secret, got {event:?}");
        };
        assert_eq!(secret.expose(), "hunter2");
        wait_until("the draft", || prompt_row(&terminal) == "> run deploy");
        // The history holds the line before, never the secret.
        terminal.push(ctrl('u'));
        terminal.push(key(KeyCode::Up));
        wait_until("the recalled entry", || prompt_row(&terminal) == "> status");
        session.finish(None).await.unwrap();
        let lines = terminal.all_lines();
        assert!(lines.iter().any(|line| line == "token:"), "{lines:?}");
        assert!(
            lines
                .iter()
                .all(|line| !line.contains("hunter2") && !line.contains('*')),
            "{lines:?}"
        );
    });
}

#[test]
fn a_secret_is_abandoned_by_ctrl_c_ctrl_d_or_the_application() {
    runtime().block_on(async {
        let (mut session, terminal) = open(SessionOptions::new("> "));
        type_text(&terminal, "draft");
        session.ask_secret(Line::from("password: "), Mask::Hidden);
        type_text(&terminal, "hunter2");
        wait_until("the hidden secret", || prompt_row(&terminal) == "password:");
        terminal.push(ctrl('c'));
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::SecretCancelled
        );
        wait_until("the draft", || prompt_row(&terminal) == "> draft");

        // Ctrl+D on an empty secret: abandoned, not the end of the input.
        session.ask_secret(Line::from("password: "), Mask::Hidden);
        terminal.push(ctrl('d'));
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::SecretCancelled
        );

        // By the application; a second request only changes the prompt.
        session.ask_secret(Line::from("password: "), Mask::Hidden);
        session.ask_secret(Line::from("passphrase: "), Mask::default());
        type_text(&terminal, "abc");
        wait_until("the new prompt", || {
            prompt_row(&terminal) == "passphrase: ***"
        });
        session.cancel_secret();
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::SecretCancelled
        );
        wait_until("the draft", || prompt_row(&terminal) == "> draft");
        // Nothing to cancel: nothing happens, the next event is the next line.
        session.cancel_secret();
        terminal.push(key(KeyCode::Enter));
        assert_eq!(
            session.next_event().await.unwrap(),
            SessionEvent::Line("draft".into())
        );
        session.finish(None).await.unwrap();
        let lines = terminal.all_lines();
        assert!(lines.iter().any(|line| line == "password: ^C"), "{lines:?}");
        assert!(
            lines.iter().all(|line| !line.contains("hunter2")),
            "{lines:?}"
        );
    });
}

#[test]
fn set_prompt_during_a_secret_changes_the_normal_prompt() {
    runtime().block_on(async {
        let (mut session, terminal) = open(SessionOptions::new("> "));
        session.ask_secret(Line::from("token: "), Mask::default());
        session.set_prompt(Line::from("$ "));
        type_text(&terminal, "x");
        wait_until("the secret prompt", || prompt_row(&terminal) == "token: *");
        terminal.push(key(KeyCode::Enter));
        let event = session.next_event().await.unwrap();
        assert!(matches!(&event, SessionEvent::Secret(s) if s.expose() == "x"));
        wait_until("the new prompt", || prompt_row(&terminal) == "$");
        session.finish(None).await.unwrap();
    });
}
