//! A prompt session: background output above the prompt, commands, and an orderly
//! shutdown.
//!
//! ```sh
//! cargo run -p tilefab --example session --features signals
//! ```
//!
//! A thread prints a `tick` line every 500 ms while you type (`--quiet` turns it off), and with
//! `--ticker` another one drives a `ticker` status row that keeps moving while no key is typed.
//! Commands: `task <name>` (a task of about two seconds in a thread, shown as a status row
//! above the prompt, which prints a last line when it ends), `clear`, `quit`; any other line
//! is echoed back. The threads update their rows through a `SessionStatus`, without going
//! through the event loop. Ctrl+C abandons the line (and
//! quits on an empty one), Ctrl+D quits, the resizes are reported. With the `signals` feature, SIGTERM and SIGHUP end it through the same
//! shutdown, and it exits with the signal's code. `TILEFAB_SESSION_SLOW_EXIT=<ms>` makes the
//! shutdown after a signal take that long (to try a second signal), and
//! `TILEFAB_SESSION_SLEEP_AFTER=<ms>` makes the program wait that long after the session (a
//! signal then ends it at once). The pty checks of
//! `tools/check_session.py` drive it.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tilefab::{AfterClose, Line, Session, SessionEvent, SessionOptions, SessionStatus, StatusRow};

fn main() -> io::Result<()> {
    let quiet = std::env::args().any(|arg| arg == "--quiet");
    let ticker = std::env::args().any(|arg| arg == "--ticker");
    // The session itself needs no runtime; the `signals` feature listens to the signals on
    // the current one, with its I/O driver.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let code = runtime.block_on(run(quiet, ticker))?;
    // `println!` would panic on a terminal that went away (SIGHUP).
    let _ = writeln!(io::stdout(), "finished");
    if let Some(code) = code {
        std::process::exit(code);
    }
    Ok(())
}

/// The status rows shared by the threads: the progress of each running task, drawn through a
/// [`SessionStatus`] by whichever thread changed it.
#[derive(Clone)]
struct Progress {
    tasks: Arc<Mutex<BTreeMap<String, u8>>>,
    status: SessionStatus,
}

impl Progress {
    /// The progress of `name`; when it ends (`None`), its last line and the removal of its
    /// row, in the same frame.
    fn update(&self, name: &str, percent: Option<u8>) {
        // Locked while queueing: the last update queued holds every row.
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(percent) = percent {
            tasks.insert(name.to_string(), percent);
            self.status.set(status_rows(&tasks));
        } else {
            tasks.remove(name);
            // An error means that the session is over (`AfterClose::Discard`).
            let _ = self
                .status
                .print_and_set(&format!("task {name} done"), status_rows(&tasks));
        }
    }
}

/// A task of about two seconds, in a thread that shows its progress.
fn start_task(name: &str, progress: Progress) {
    let name = name.to_string();
    std::thread::spawn(move || {
        for percent in (0..=100).step_by(5) {
            progress.update(&name, Some(percent));
            std::thread::sleep(Duration::from_millis(100));
        }
        progress.update(&name, None);
    });
}

/// The `ticker` row: a progress that goes round every five seconds, updated every 250 ms by
/// its own thread whatever the event loop does. Once the session is over, its updates do
/// nothing, and the thread ends with the process.
fn start_ticker(progress: Progress) {
    std::thread::spawn(move || {
        for step in (0..20).cycle() {
            progress.update("ticker", Some(step * 5));
            std::thread::sleep(Duration::from_millis(250));
        }
    });
}

/// One status row per task: a line widget (name, bar, percentage) with the `widget` feature.
fn status_rows(tasks: &BTreeMap<String, u8>) -> Vec<StatusRow> {
    tasks
        .iter()
        .map(|(name, &percent)| {
            #[cfg(feature = "widget")]
            if let Ok(mut widget) = tilefab::LineWidget::builder("N B0 I B0 P")
                .names([tilefab::Entry::new(name.as_str())])
                .barriers([tilefab::Entry::new(" ")])
                .build()
            {
                let _ = widget.set_progress(f64::from(percent));
                return StatusRow::Widget(widget);
            }
            StatusRow::Line(Line::from(format!("{name} {percent}%")))
        })
        .collect()
}

/// The session; the exit code of the signal that ended it, if any.
async fn run(quiet: bool, ticker: bool) -> io::Result<Option<i32>> {
    let prompt = Line::from_ansi("\x1b[1;32m>\x1b[0m ");
    let Some(mut session) =
        Session::open(SessionOptions::new(prompt).after_close(AfterClose::Discard))?
    else {
        eprintln!("not a terminal: nothing to do");
        return Ok(None);
    };
    let mut out = session.writer();
    if !quiet {
        let mut ticks = session.writer();
        std::thread::spawn(move || {
            for n in 1.. {
                std::thread::sleep(Duration::from_millis(500));
                // The session is over (`AfterClose::Discard`): stop.
                if writeln!(ticks, "\x1b[2mtick {n}\x1b[0m").is_err() {
                    return;
                }
            }
        });
    }
    #[cfg_attr(
        not(feature = "signals"),
        expect(unused_mut, reason = "only a signal sets the exit code")
    )]
    let mut exit_code = None;
    let progress = Progress {
        tasks: Arc::default(),
        status: session.status(),
    };
    if ticker {
        start_ticker(progress.clone());
    }
    loop {
        match session.next_event().await {
            Ok(SessionEvent::Line(line)) => match line.trim() {
                "quit" => break,
                "clear" => session.clear_screen(),
                "" => {}
                command if command.starts_with("task ") => {
                    start_task(command["task ".len()..].trim(), progress.clone());
                }
                other => writeln!(out, "you typed: {other}")?,
            },
            Ok(SessionEvent::Resized { cols, rows }) => writeln!(out, "resized {cols}x{rows}")?,
            // The line was abandoned (printed above with `^C`); Ctrl+C on an empty line quits.
            Ok(SessionEvent::Interrupted { abandoned }) if abandoned.is_empty() => break,
            Ok(SessionEvent::Interrupted { .. }) => writeln!(out, "interrupted")?,
            Ok(SessionEvent::Eof) => break,
            #[cfg(feature = "signals")]
            Ok(SessionEvent::Terminated { signal }) => {
                writeln!(out, "terminated by {signal:?}")?;
                exit_code = Some(signal.exit_code());
                if let Some(ms) = std::env::var("TILEFAB_SESSION_SLOW_EXIT")
                    .ok()
                    .and_then(|ms| ms.parse().ok())
                {
                    writeln!(out, "slow shutdown: {ms} ms")?;
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                break;
            }
            Ok(_) => {}
            Err(error) => {
                // The terminal or the keyboard failed: report it after the restoration.
                let _ = session.finish(None).await;
                return Err(error);
            }
        }
    }
    let finished = session.finish(Some("\x1b[1mbye\x1b[0m")).await;
    if let Some(ms) = std::env::var("TILEFAB_SESSION_SLEEP_AFTER")
        .ok()
        .and_then(|ms| ms.parse().ok())
    {
        let _ = writeln!(io::stdout(), "sleeping {ms} ms after the session");
        // A tokio sleep: the signal listener runs on this runtime's only thread.
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
    // Ended by a signal: the terminal may be gone (SIGHUP), report and keep its exit code.
    match (finished, exit_code) {
        (Err(error), Some(_)) => {
            let _ = writeln!(io::stderr(), "session: {error}");
        }
        (finished, _) => finished?,
    }
    Ok(exit_code)
}
