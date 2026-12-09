//! [`SessionControl`]: the cloneable handle that controls the prompt line.

use std::sync::Arc;

use tilefab_core::text::Line;
use tilefab_input::{Completer, Hinter};

use crate::shared::{Item, Shared};

/// Cloneable handle controlling the prompt line of a [`Session`](crate::Session): the
/// prompt, the completer, the hinter, the history and the screen.
/// `Clone + Send + Sync + 'static`, usable from any thread or task, so that a background
/// task (a network task that learns of a reconnection, of a new catalogue) changes them
/// without going through the code that awaits the input events.
///
/// Its rules:
///
/// 1. **In order with everything else.** Every change is queued in the same queue as the
///    keys, the output of the [`SessionWriter`](crate::SessionWriter)s, the status rows and
///    the other changes. Keys queued before a [`set_completer`](Self::set_completer) are
///    handled with the old completer, keys queued after it with the new one; a prompt set
///    after a write appears with or after that write, never before. Across handles and
///    threads, the order is the order in which the calls reached the queue.
/// 2. **Never waits.** No method waits for the terminal, and none counts in the
///    [`output_budget`](crate::SessionOptions::output_budget).
/// 3. **An open menu is kept.** If the completion menu is open when the completer is
///    replaced, its candidates (computed by the old completer) stay: the user can still pick
///    one or cancel. The new completer is used from the next Tab.
/// 4. **Hints are computed again.** After [`set_hinter`](Self::set_hinter), the next frame
///    asks the new hinter; a hint dismissed with `Esc` stays dismissed until the next change
///    of the line.
/// 5. **Same constraints as the options.** The completer and the hinter run on the session
///    thread: they must answer quickly and never block (see
///    [`SessionOptions::completer`](crate::SessionOptions::completer) and
///    [`SessionOptions::hinter`](crate::SessionOptions::hinter)). A completer backed by the
///    network answers from local data (a catalogue received earlier), never by a request.
/// 6. **During and after the close.** From the start of
///    [`Session::finish`](crate::Session::finish), and once a failure ended the session,
///    every method does nothing and [`is_open`](Self::is_open) returns false: a handle kept
///    by a background task cannot grow the queue of a closed session.
/// 7. It holds no reference to the terminal: it can outlive the session.
///
/// ```
/// # #[cfg(feature = "testing")]
/// # fn main() -> std::io::Result<()> {
/// use tilefab_core::layout::Size;
/// use tilefab_core::text::Line;
/// use tilefab_session::{Session, SessionOptions};
///
/// let (session, terminal) =
///     Session::open_simulated(SessionOptions::new("engine-a> "), Size::new(40, 5))?;
/// let control = session.control();
/// // A network task learns that the connection was lost.
/// std::thread::spawn(move || control.set_prompt(Line::from("(disconnected)> ")))
///     .join()
///     .unwrap();
/// # let start = std::time::Instant::now();
/// # while !terminal.screen_lines().iter().any(|line| line.starts_with("(disconnected)>")) {
/// #     assert!(start.elapsed() < std::time::Duration::from_secs(10));
/// #     std::thread::sleep(std::time::Duration::from_millis(5));
/// # }
/// session.finish_blocking(None)?;
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "testing"))]
/// # fn main() {}
/// ```
#[derive(Clone)]
pub struct SessionControl {
    shared: Arc<Shared>,
}

impl SessionControl {
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    /// Replace the prompt from the next frame on.
    pub fn set_prompt(&self, prompt: Line<'static>) {
        self.shared.push_if_open(Item::Prompt(prompt));
    }

    /// Replace the completer of the line editor, from the next key on (`None`: Tab does
    /// nothing). An open completion menu is kept (rule 3).
    pub fn set_completer(&self, completer: Option<Box<dyn Completer>>) {
        self.shared.push_if_open(Item::Completer(completer));
    }

    /// Replace the hinter of the line editor, from the next frame on. `None` turns hints
    /// off; `Some(Box::new(HistoryHinter))` restores the default
    /// ([`HistoryHinter`](tilefab_input::HistoryHinter)).
    pub fn set_hinter(&self, hinter: Option<Box<dyn Hinter>>) {
        self.shared.push_if_open(Item::Hinter(hinter));
    }

    /// Record `line` in the history (filtered as `History::add`), after everything already
    /// queued.
    pub fn add_history(&self, line: &str) {
        self.shared.push_if_open(Item::History(line.to_string()));
    }

    /// Clear the screen and put the prompt on the top row, once the output queued before
    /// this call has been printed. The terminal history is kept.
    pub fn clear_screen(&self) {
        self.shared.push_if_open(Item::ClearScreen);
    }

    /// Whether the session still takes changes: false from the start of
    /// [`Session::finish`](crate::Session::finish), or after a failure ended it.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.shared.lock().is_open()
    }
}

impl std::fmt::Debug for SessionControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionControl")
            .field("open", &self.is_open())
            .finish_non_exhaustive()
    }
}
