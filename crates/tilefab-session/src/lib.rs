//! Prompt session: a readline-style prompt at the bottom of the terminal, output printed above
//! it from any thread or task, and the user's input as awaitable events.
//!
//! [`Session::open`] takes the terminal over; [`Session::writer`] gives cloneable
//! [`SessionWriter`]s (an `io::Write` for `writeln!`, a logger, any task) and
//! [`Session::status`] a cloneable [`SessionStatus`] for the status rows;
//! [`Session::control`] a cloneable [`SessionControl`] for the prompt line (the prompt, the
//! completer, the hinter, the history);
//! [`Session::next_event`] waits for the next [`SessionEvent`] (a submitted line, a resize,
//! Ctrl+C, Ctrl+D); [`Session::finish`] prints what is left and gives the terminal back.
//!
//! The session is built on the other layers: `tilefab-term` for the inline terminal and
//! `tilefab-input` for the line editor. It uses only `tokio::sync`, and spawns no task: it
//! needs no runtime, except to listen to termination signals (`signals` feature).

// The entire public API is documented; the lint catches omissions.
#![warn(missing_docs)]

mod control;
mod options;
mod owner;
mod session;
mod shared;
#[cfg(feature = "signals")]
mod signals;
mod status;
#[cfg(any(test, feature = "testing"))]
mod testing;
mod writer;

#[cfg(test)]
mod tests;

pub use control::SessionControl;
pub use options::{AfterClose, DEFAULT_OUTPUT_BUDGET, Secret, SessionEvent, SessionOptions};
pub use session::Session;
#[cfg(feature = "signals")]
pub use signals::{FORCE_EXIT_GRACE, SecondSignal, Signal};
pub use status::{SessionStatus, StatusRow};
#[cfg(any(test, feature = "testing"))]
pub use testing::{CapturedLines, CapturedStatus, SimulatedTerminal, StatusUpdate};
pub use writer::SessionWriter;

// The session and its writers cross threads and tasks: a compile error here means a field
// broke that.
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    const fn assert_send<T: Send>() {}
    const fn assert_static<T: 'static>() {}
    assert_send_sync::<Session>();
    assert_send_sync::<SessionWriter>();
    assert_static::<SessionWriter>();
    assert_send_sync::<SessionEvent>();
    assert_send_sync::<Secret>();
    // Not `Sync`: a completer or a hinter only needs to be `Send`.
    assert_send::<SessionOptions>();
    assert_send_sync::<StatusRow>();
    assert_send_sync::<SessionStatus>();
    assert_static::<SessionStatus>();
    assert_send_sync::<SessionControl>();
    assert_static::<SessionControl>();
};
