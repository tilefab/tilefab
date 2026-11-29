//! Termination signals (`signals` feature): [`Signal`], [`SecondSignal`] and the listener.
//!
//! Without handling, SIGTERM or SIGHUP would end the process while the terminal is in raw
//! mode, leaving the shell without echo. The session reports them as
//! [`SessionEvent::Terminated`] instead; the application shuts down normally.
//!
//! After the session ([`Session::finish`](crate::Session::finish), or dropping it), the listener
//! stays: a SIGTERM or SIGHUP then ends the process at once with
//! [`Signal::exit_code`], since tokio never gives a signal back its default action. It stops
//! with the tokio runtime, and signals are ignored from then on: a program that must stay
//! killable while the runtime shuts down should use `Runtime::shutdown_timeout`. The listener
//! is a task of that runtime: on a current-thread runtime whose thread the application
//! blocks, it cannot run either.
//!
//! SIGINT keeps its default action: in raw mode Ctrl+C is a key
//! ([`SessionEvent::Interrupted`]), so only an external `kill -INT` is concerned. SIGQUIT,
//! SIGTSTP and SIGCONT are not handled either (Ctrl+\ and Ctrl+Z are keys in raw mode).

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::sync::mpsc;

use crate::options::{SessionEvent, SessionOptions};
use crate::shared::Shared;

/// Signals received less than this after the first one are ignored by
/// [`SecondSignal::ForceExit`]: the same request is often delivered twice (a `kill` aimed at
/// the process group, a terminal hang-up and the shell forwarding SIGHUP to its jobs).
pub const FORCE_EXIT_GRACE: Duration = Duration::from_secs(1);

/// How long a forced exit waits for the terminal to be restored.
const FORCED_RESTORE_WAIT: Duration = Duration::from_millis(500);

/// A termination request received by the process.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// SIGTERM (Windows: `ctrl_shutdown`, `ctrl_logoff`): a request to stop.
    Terminate,
    /// SIGHUP (Windows: `ctrl_close`): the controlling terminal is usually gone.
    Hangup,
}

impl Signal {
    /// Conventional exit status of a process ended by this signal: `128 + number` on Unix
    /// (143 for SIGTERM, 129 for SIGHUP); 1 elsewhere.
    ///
    /// ```
    /// use tilefab_session::Signal;
    ///
    /// # #[cfg(unix)]
    /// assert_eq!(Signal::Terminate.exit_code(), 143);
    /// ```
    #[must_use]
    pub const fn exit_code(self) -> i32 {
        if cfg!(unix) {
            match self {
                Self::Terminate => 128 + 15,
                Self::Hangup => 128 + 1,
            }
        } else {
            1
        }
    }
}

/// What a later termination signal does while the application is still shutting down.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SecondSignal {
    /// A later SIGTERM, received at least [`FORCE_EXIT_GRACE`] after the first signal,
    /// restores the terminal (waiting at most 500 ms for it), then ends the process at once
    /// with the first signal's exit code. **This skips the application's own cleanup, and
    /// output still queued may be lost**: it is meant for an application stuck in its
    /// shutdown, as a better outcome than the SIGKILL that would come next. A signal within
    /// the grace period is ignored, and a repeated SIGHUP never forces the exit (nobody is
    /// waiting at a terminal that is gone: letting the cleanup finish is always better).
    #[default]
    ForceExit,
    /// Report every later signal as another [`SessionEvent::Terminated`]; the application
    /// decides.
    Report,
}

/// What to do with a signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Report(Signal),
    Ignore,
    /// Restore the terminal (for a bounded time), then exit with this code.
    ForceExit(i32),
    /// The session is over, the terminal restored: exit with this code at once.
    Exit(i32),
}

/// The rules of [`SecondSignal`], with the time given (testable without signals).
#[derive(Debug)]
pub(crate) struct Policy {
    second: SecondSignal,
    first: Option<(Signal, Instant)>,
    /// The session has ended.
    closed: bool,
}

impl Policy {
    pub fn new(second: SecondSignal) -> Self {
        Self {
            second,
            first: None,
            closed: false,
        }
    }

    /// The session has ended: every signal now ends the process with its own code.
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// The action for `signal`, received at `now`.
    pub fn on_signal(&mut self, signal: Signal, now: Instant) -> Action {
        if self.closed {
            return Action::Exit(signal.exit_code());
        }
        let Some((first, at)) = self.first else {
            self.first = Some((signal, now));
            return Action::Report(signal);
        };
        match self.second {
            SecondSignal::Report => Action::Report(signal),
            SecondSignal::ForceExit
                if signal == Signal::Terminate
                    && now.saturating_duration_since(at) >= FORCE_EXIT_GRACE =>
            {
                Action::ForceExit(first.exit_code())
            }
            SecondSignal::ForceExit => Action::Ignore,
        }
    }
}

/// The runtime the listener will run on, when the options ask for it.
pub(crate) fn runtime(options: &SessionOptions) -> io::Result<Option<(Handle, SecondSignal)>> {
    if !options.handle_signals {
        return Ok(None);
    }
    let handle = Handle::try_current().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "handling termination signals needs a tokio runtime: open the session from \
             within one, or turn `handle_signals` off",
        )
    })?;
    Ok(Some((handle, options.second_signal)))
}

/// Register the signal handlers and start the listener task.
pub(crate) fn listen(
    runtime: &Handle,
    shared: &Arc<Shared>,
    events: mpsc::UnboundedSender<io::Result<SessionEvent>>,
    second: SecondSignal,
) -> io::Result<()> {
    let _context = runtime.enter();
    let mut source = Source::new()?;
    let mut policy = Policy::new(second);
    let shared = Arc::clone(shared);
    // Not stopped with the session: once it is over, a signal ends the process (see
    // `Session::finish`). It ends with the runtime.
    drop(runtime.spawn(async move {
        while let Some(signal) = source.recv().await {
            if shared
                .signals_exit
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                policy.close();
            }
            match policy.on_signal(signal, Instant::now()) {
                Action::Report(signal) => {
                    // Nobody to tell if the session is gone: the next signal exits.
                    let _ = events.send(Ok(SessionEvent::Terminated { signal }));
                }
                Action::Ignore => {}
                Action::ForceExit(code) => force_exit(code),
                Action::Exit(code) => std::process::exit(code),
            }
        }
    }));
    Ok(())
}

/// Restore what can be, and exit with `code` at once: the owner thread may be stuck on a
/// write to a terminal that reads nothing.
fn force_exit(code: i32) -> ! {
    // Raw mode first: an `ioctl`, no write to stdout, which the stuck thread may hold.
    let _ = crossterm::terminal::disable_raw_mode();
    // The rest of the restoration writes to stdout: in a thread, for a bounded time.
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tilefab_term::restore();
        let _ = done.send(());
    });
    let _ = wait.recv_timeout(FORCED_RESTORE_WAIT);
    std::process::exit(code);
}

/// The signals listened to.
#[cfg(unix)]
struct Source {
    terminate: tokio::signal::unix::Signal,
    hangup: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl Source {
    fn new() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            terminate: signal(SignalKind::terminate())?,
            hangup: signal(SignalKind::hangup())?,
        })
    }

    async fn recv(&mut self) -> Option<Signal> {
        std::future::poll_fn(|cx| {
            first_ready([
                (self.terminate.poll_recv(cx), Signal::Terminate),
                (self.hangup.poll_recv(cx), Signal::Hangup),
            ])
        })
        .await
    }
}

#[cfg(windows)]
struct Source {
    close: tokio::signal::windows::CtrlClose,
    logoff: tokio::signal::windows::CtrlLogoff,
    shutdown: tokio::signal::windows::CtrlShutdown,
}

#[cfg(windows)]
impl Source {
    fn new() -> io::Result<Self> {
        use tokio::signal::windows::{ctrl_close, ctrl_logoff, ctrl_shutdown};
        Ok(Self {
            close: ctrl_close()?,
            logoff: ctrl_logoff()?,
            shutdown: ctrl_shutdown()?,
        })
    }

    async fn recv(&mut self) -> Option<Signal> {
        std::future::poll_fn(|cx| {
            first_ready([
                (self.close.poll_recv(cx), Signal::Hangup),
                (self.logoff.poll_recv(cx), Signal::Terminate),
                (self.shutdown.poll_recv(cx), Signal::Terminate),
            ])
        })
        .await
    }
}

/// The first signal received among `polls`; `None` once every stream has ended.
#[cfg(any(unix, windows))]
fn first_ready<const N: usize>(
    polls: [(std::task::Poll<Option<()>>, Signal); N],
) -> std::task::Poll<Option<Signal>> {
    use std::task::Poll;
    let mut ended = 0;
    for (poll, signal) in polls {
        match poll {
            Poll::Ready(Some(())) => return Poll::Ready(Some(signal)),
            Poll::Ready(None) => ended += 1,
            Poll::Pending => {}
        }
    }
    if ended == N {
        Poll::Ready(None)
    } else {
        Poll::Pending
    }
}

/// Elsewhere, no signal to listen to.
#[cfg(not(any(unix, windows)))]
struct Source;

#[cfg(not(any(unix, windows)))]
impl Source {
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the same signature as the Unix and Windows variants"
    )]
    fn new() -> io::Result<Self> {
        Ok(Self)
    }

    async fn recv(&mut self) -> Option<Signal> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes() {
        #[cfg(unix)]
        {
            assert_eq!(Signal::Terminate.exit_code(), 143);
            assert_eq!(Signal::Hangup.exit_code(), 129);
        }
        #[cfg(not(unix))]
        assert_eq!(Signal::Terminate.exit_code(), 1);
    }

    #[test]
    fn the_first_signal_is_reported() {
        let now = Instant::now();
        let mut policy = Policy::new(SecondSignal::ForceExit);
        assert_eq!(
            policy.on_signal(Signal::Hangup, now),
            Action::Report(Signal::Hangup)
        );
    }

    #[test]
    fn a_second_signal_within_the_grace_period_is_ignored() {
        let now = Instant::now();
        let mut policy = Policy::new(SecondSignal::ForceExit);
        policy.on_signal(Signal::Terminate, now);
        let soon = now + Duration::from_millis(999);
        assert_eq!(policy.on_signal(Signal::Terminate, soon), Action::Ignore);
    }

    #[test]
    fn a_later_sigterm_forces_the_exit_with_the_first_code() {
        for first in [Signal::Terminate, Signal::Hangup] {
            let now = Instant::now();
            let mut policy = Policy::new(SecondSignal::ForceExit);
            policy.on_signal(first, now);
            assert_eq!(
                policy.on_signal(Signal::Terminate, now + FORCE_EXIT_GRACE),
                Action::ForceExit(first.exit_code()),
                "{first:?}"
            );
        }
    }

    #[test]
    fn a_repeated_sighup_never_forces_the_exit() {
        let now = Instant::now();
        let mut policy = Policy::new(SecondSignal::ForceExit);
        policy.on_signal(Signal::Hangup, now);
        for seconds in [1, 5, 60] {
            let later = now + Duration::from_secs(seconds);
            assert_eq!(policy.on_signal(Signal::Hangup, later), Action::Ignore);
        }
    }

    #[test]
    fn report_turns_every_later_signal_into_an_event() {
        let now = Instant::now();
        let mut policy = Policy::new(SecondSignal::Report);
        policy.on_signal(Signal::Terminate, now);
        for signal in [Signal::Terminate, Signal::Hangup, Signal::Terminate] {
            assert_eq!(policy.on_signal(signal, now), Action::Report(signal));
            let later = now + FORCE_EXIT_GRACE * 2;
            assert_eq!(policy.on_signal(signal, later), Action::Report(signal));
        }
    }

    #[test]
    fn after_the_session_every_signal_exits_with_its_own_code() {
        let now = Instant::now();
        for second in [SecondSignal::ForceExit, SecondSignal::Report] {
            let mut policy = Policy::new(second);
            policy.on_signal(Signal::Terminate, now);
            policy.close();
            // No grace period, and SIGHUP too.
            assert_eq!(
                policy.on_signal(Signal::Hangup, now),
                Action::Exit(Signal::Hangup.exit_code())
            );
            assert_eq!(
                policy.on_signal(Signal::Terminate, now),
                Action::Exit(Signal::Terminate.exit_code())
            );
        }
        let mut policy = Policy::new(SecondSignal::ForceExit);
        policy.close();
        assert_eq!(
            policy.on_signal(Signal::Terminate, now),
            Action::Exit(Signal::Terminate.exit_code()),
            "even as the first signal"
        );
    }

    #[test]
    fn opening_without_a_runtime_is_an_invalid_input() {
        let options = SessionOptions::new("> ");
        let error = runtime(&options).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        // Checked before the terminal is touched.
        let error = crate::Session::open(SessionOptions::new("> ")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(runtime(&options.handle_signals(false)).unwrap().is_none());
    }
}
