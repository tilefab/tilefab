//! The owner thread: the only code that writes to the terminal. It takes every queued item
//! at once, applies them in order, hands the output over without dropping any of it, and
//! draws one frame per batch.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::thread::JoinHandle;

use tilefab_core::convert::saturating_u16;
use tilefab_core::layout::{Rect, Size};
use tilefab_core::text::{Line, Span};
use tilefab_core::wrap::wrap_lines;
use tilefab_input::{EditorEvent, LineEditor, Mask};
use tilefab_term::Terminal;
use tokio::sync::{mpsc, oneshot};

use crate::options::{Secret, SessionEvent};
use crate::shared::{Finish, Item, Lines, Shared, WriterState, copy_error, panicked};
use crate::status::{self, StatusRow};

/// The terminal the owner thread draws on: the real one, or a simulated one (tests).
pub(crate) trait Screen: Send + 'static {
    /// Its stream.
    type Writer: Write;

    fn terminal(&mut self) -> &mut Terminal<Self::Writer>;

    /// Give a simulated terminal its new size (a real one reads it from the system).
    fn set_size(&mut self, _size: Size) {}

    /// Clear the viewport and restore the terminal.
    fn finish(self) -> io::Result<()>;
}

/// How long the shutdown waits for the keyboard thread to stop (it checks every 50 ms).
const KEYBOARD_JOIN: std::time::Duration = std::time::Duration::from_millis(500);

/// How long `finish` keeps printing what writers send meanwhile before making them wait.
const DRAIN_TIME: std::time::Duration = std::time::Duration::from_secs(1);

/// Output waiting for room above the viewport: the lines of one `write` call (or an echo),
/// the bytes it counts in the budget, and whether a `clear_screen` follows it.
///
/// The lines are wrapped only when the terminal has room for them (see [`Entry::refill`]),
/// at the width of that moment: what waits is kept once, as lines, never also as rows.
struct Entry {
    /// The rows of the lines wrapped already and not handed over yet.
    rows: VecDeque<Line<'static>>,
    /// The lines not wrapped yet: what goes to the after-close destination, after `rows`,
    /// if the session fails first.
    source: VecDeque<Line<'static>>,
    bytes: usize,
    clear: bool,
}

impl Entry {
    /// An entry that clears the screen once the output before it is in.
    fn clear() -> Self {
        Self {
            rows: VecDeque::new(),
            source: VecDeque::new(),
            bytes: 0,
            clear: true,
        }
    }

    /// Wrap the next lines at `width`, until `rows` holds `room` rows or every line is
    /// wrapped. With `width` 0, the lines move as they are: `insert_rows` wraps them once the
    /// screen has columns again.
    fn refill(&mut self, room: usize, width: u16) {
        while self.rows.len() < room
            && let Some(line) = self.source.pop_front()
        {
            if width == 0 {
                self.rows.push_back(line);
            } else {
                self.rows.extend(wrap_lines([line], width));
            }
        }
    }
}

/// A secret being read (`SessionControl::ask_secret`).
struct SecretPrompt {
    /// The prompt shown instead of the normal one.
    prompt: Line<'static>,
    /// What the user was typing before, put back afterwards.
    draft: String,
}

pub(crate) struct Owner<S: Screen> {
    pub shared: Arc<Shared>,
    pub screen: S,
    pub editor: LineEditor,
    pub prompt: Line<'static>,
    pub echo: bool,
    pub events: mpsc::UnboundedSender<io::Result<SessionEvent>>,
    pub keyboard: Option<JoinHandle<()>>,
    entries: VecDeque<Entry>,
    /// Copies of the rows handed to the terminal and not yet written by a `draw` (those still
    /// pending in it), oldest first: undrawn output if the session fails.
    in_flight: VecDeque<Line<'static>>,
    /// The status rows, drawn between the output and the prompt.
    status: Vec<StatusRow>,
    pub status_tick: std::time::Duration,
    /// The first error of the session, reported by `next_event` and `finish`.
    error: Option<io::Error>,
    /// Set while a secret is read.
    secret: Option<SecretPrompt>,
}

impl<S: Screen> Owner<S> {
    pub fn new(
        shared: Arc<Shared>,
        screen: S,
        editor: LineEditor,
        prompt: Line<'static>,
        echo: bool,
        events: mpsc::UnboundedSender<io::Result<SessionEvent>>,
    ) -> Self {
        Self {
            shared,
            screen,
            editor,
            prompt,
            echo,
            events,
            keyboard: None,
            entries: VecDeque::new(),
            in_flight: VecDeque::new(),
            status: Vec::new(),
            status_tick: std::time::Duration::from_millis(100),
            error: None,
            secret: None,
        }
    }

    /// The thread's body: serve until `finish` or an error, then shut down and send the
    /// result to `done`.
    pub fn run(mut self, done: oneshot::Sender<io::Result<()>>) {
        let _ = self.shared.owner.set(std::thread::current().id());
        let served = panic::catch_unwind(AssertUnwindSafe(|| self.serve()));
        let message = served.unwrap_or_else(|_| {
            self.fail(panicked());
            None
        });
        let result = self.shut_down(message.as_deref());
        // `finish` may be gone (a dropped session waits on the thread instead).
        let _ = done.send(result);
    }

    /// Apply batches of items until `finish` is called (its message) or the session fails.
    fn serve(&mut self) -> Option<String> {
        self.flush_output(false);
        loop {
            let (items, finish) = self.wait();
            self.apply(items, true);
            self.flush_output(false);
            // `finish` was taken from the queue: its message is kept even after a failure.
            if let Some(finish) = finish {
                return finish.message;
            }
            if self.error.is_some() {
                return None;
            }
        }
    }

    /// Wait for items or for `finish`, and take them all.
    /// Wait for items or for `finish`, and take them all. With status rows, also return
    /// after `status_tick`, so that the next frame redraws them.
    fn wait(&self) -> (Vec<Item>, Option<Finish>) {
        let mut state = self.shared.lock();
        while state.items.is_empty() && state.finish.is_none() {
            if self.status.is_empty() {
                state = self
                    .shared
                    .owner_wake
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            } else {
                let (guard, timeout) = self
                    .shared
                    .owner_wake
                    .wait_timeout(state, self.status_tick)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state = guard;
                if timeout.timed_out() {
                    break;
                }
            }
        }
        (state.items.drain(..).collect(), state.finish.take())
    }

    /// Apply `items` in order. Without `input` (during the shutdown), keys and pastes are
    /// ignored.
    fn apply(&mut self, items: Vec<Item>, input: bool) {
        let mut resized = None;
        for item in items {
            match item {
                Item::Output { lines, bytes } => self.queue_lines(lines, bytes),
                Item::Key(key) if input => {
                    let event = self.editor.handle_key(key);
                    self.editor_event(event);
                }
                Item::Paste(text) if input => {
                    let event = self.editor.paste(&text);
                    self.editor_event(event);
                }
                Item::Key(_) | Item::Paste(_) => {}
                Item::Resize { cols, rows, apply } => {
                    if apply {
                        self.screen.set_size(Size::new(cols, rows));
                    }
                    resized = Some((cols, rows));
                }
                Item::History(line) => {
                    self.editor.add_history(&line);
                    self.keep_history_error();
                }
                Item::ClearScreen => self.entries.push_back(Entry::clear()),
                Item::Prompt(prompt) => self.prompt = prompt,
                Item::Completer(completer) => self.editor.set_completer(completer),
                Item::Hinter(hinter) => self.editor.set_hinter(hinter),
                Item::AskSecret { prompt, mask } => self.ask_secret(prompt, mask),
                Item::CancelSecret => {
                    if self.secret.is_some() {
                        self.editor.set_value("");
                        self.end_secret();
                        self.send(SessionEvent::SecretCancelled);
                    }
                }
                Item::Status { rows, lines, bytes } => {
                    if !lines.is_empty() {
                        self.queue_lines(lines, bytes);
                    }
                    self.status = rows;
                }
                Item::InputError(error) => self.fail(error),
                #[cfg(test)]
                Item::Run(function) => function(),
            }
        }
        if let Some((cols, rows)) = resized {
            // Drawn at the new size first, then known to `Session::size`, then reported.
            self.flush_output(false);
            self.shared.set_size(Size::new(cols, rows));
            self.send(SessionEvent::Resized { cols, rows });
        }
    }

    /// Start reading a secret, or change the prompt and the mask of the one being read.
    fn ask_secret(&mut self, prompt: Line<'static>, mask: Mask) {
        if let Some(secret) = &mut self.secret {
            secret.prompt = prompt;
        } else {
            let draft = self.editor.value().to_string();
            self.editor.set_value("");
            self.secret = Some(SecretPrompt { prompt, draft });
        }
        self.editor.set_mask(Some(mask));
    }

    /// Back to the normal line, with the draft; returns the prompt of the secret.
    fn end_secret(&mut self) -> Option<Line<'static>> {
        let secret = self.secret.take()?;
        self.editor.set_mask(None);
        self.editor.set_value(&secret.draft);
        Some(secret.prompt)
    }

    /// What the editor reported for a key or a paste while a secret is read: never echoed
    /// nor recorded.
    fn secret_event(&mut self, event: EditorEvent) {
        match event {
            EditorEvent::Submit(line) => {
                let prompt = self.end_secret();
                if self.echo
                    && let Some(prompt) = prompt
                {
                    self.queue_rows(vec![prompt], 0);
                }
                self.send(SessionEvent::Secret(Secret::new(line)));
            }
            EditorEvent::Interrupt { .. } => {
                let prompt = self.end_secret();
                if self.echo
                    && let Some(mut echo) = prompt
                {
                    echo.spans.push(Span::raw("^C"));
                    self.queue_rows(vec![echo], 0);
                }
                self.send(SessionEvent::SecretCancelled);
            }
            EditorEvent::Eof => {
                let _ = self.end_secret();
                self.send(SessionEvent::SecretCancelled);
            }
            EditorEvent::ClearScreen => self.entries.push_back(Entry::clear()),
            _ => {}
        }
    }

    /// What the editor reported for a key or a paste.
    fn editor_event(&mut self, event: EditorEvent) {
        if self.secret.is_some() {
            self.secret_event(event);
            return;
        }
        match event {
            EditorEvent::Submit(line) => {
                // Recorded by the editor (`auto_history`): its file may have failed.
                self.keep_history_error();
                if self.echo {
                    let mut echo = self.prompt.clone();
                    echo.spans.push(Span::raw(line.clone()));
                    self.queue_rows(vec![echo], 0);
                }
                self.send(SessionEvent::Line(line));
            }
            EditorEvent::Interrupt { abandoned } => {
                if self.echo && !abandoned.is_empty() {
                    let mut echo = self.prompt.clone();
                    echo.spans.push(Span::raw(abandoned.clone()));
                    echo.spans.push(Span::raw("^C"));
                    self.queue_rows(vec![echo], 0);
                }
                self.send(SessionEvent::Interrupted { abandoned });
            }
            EditorEvent::Eof => self.send(SessionEvent::Eof),
            // Ctrl+L: like `Session::clear_screen`, after the output already queued.
            EditorEvent::ClearScreen => self.entries.push_back(Entry::clear()),
            // `Changed`, `Ignored`: the next frame redraws the line.
            _ => {}
        }
    }

    fn send(&self, event: SessionEvent) {
        // The session may be gone (dropped): nobody to tell.
        let _ = self.events.send(Ok(event));
    }

    /// The lines of one queue item: raw ones filtered by `Line::from_ansi`, styled ones as
    /// they are.
    fn queue_lines(&mut self, lines: Lines, bytes: usize) {
        self.queue_rows(lines.into_lines(), bytes);
    }

    /// Queue `lines` as one entry of `bytes` bytes, wrapped when handed over.
    fn queue_rows(&mut self, lines: Vec<Line<'static>>, bytes: usize) {
        self.entries.push_back(Entry {
            rows: VecDeque::new(),
            source: lines.into(),
            bytes,
            clear: false,
        });
    }

    /// Hand the waiting output over to the terminal and draw, as long as the frames make
    /// room for more. `finishing`: the viewport is one row, so that everything can go.
    fn flush_output(&mut self, finishing: bool) {
        loop {
            let released = self.hand_over();
            self.shared.release(released);
            let width = self.screen.terminal().area().width;
            let height = if finishing {
                1
            } else {
                let editor = self.editor.extra_rows(width).saturating_add(1);
                let screen_rows = self.shared.size().height;
                editor.saturating_add(status::height(self.status.len(), screen_rows, editor))
            };
            let terminal = self.screen.terminal();
            terminal.set_height(height);
            let room = terminal.pending_room();
            if let Err(error) = self.draw() {
                self.fail(error);
                return;
            }
            // Written, except those the terminal still keeps pending (no room on screen).
            let pending = self.screen.terminal().pending_rows();
            let written = self.in_flight.len().saturating_sub(pending);
            self.in_flight.drain(..written);
            let progress = self.screen.terminal().pending_room() > room;
            if self.entries.is_empty() || !progress {
                return;
            }
        }
    }

    /// Move the waiting rows into the terminal, as many as it takes; apply a clear of the
    /// screen once the rows before it are in. Return the bytes of the entries handed over.
    fn hand_over(&mut self) -> usize {
        let mut released = 0;
        while let Some(entry) = self.entries.front_mut() {
            let terminal = self.screen.terminal();
            loop {
                // Only the lines the terminal has room for are wrapped.
                let room = terminal.pending_room();
                entry.refill(room, terminal.wrap_width());
                if room == 0 || entry.rows.is_empty() {
                    break;
                }
                // The rows that fit, copied for `in_flight`; `insert_rows` gives back (wrapped
                // again) those that turn out wider than the screen.
                let fit = room.min(entry.rows.len());
                let mut batch: VecDeque<Line<'static>> = entry.rows.drain(..fit).collect();
                let snapshot: Vec<Line<'static>> = batch.iter().cloned().collect();
                let moved = terminal.insert_rows(&mut batch);
                if moved == snapshot.len() {
                    self.in_flight.extend(snapshot);
                } else {
                    // Wrapped again: the rows moved are the first pieces of `snapshot`.
                    self.in_flight.extend(snapshot.into_iter().take(moved));
                }
                while let Some(row) = batch.pop_back() {
                    entry.rows.push_front(row);
                }
                if moved == 0 {
                    break;
                }
            }
            if !entry.rows.is_empty() || !entry.source.is_empty() {
                break;
            }
            if entry.clear {
                terminal.clear_screen();
            }
            released += entry.bytes;
            self.entries.pop_front();
        }
        released
    }

    fn draw(&mut self) -> io::Result<()> {
        let prompt = self
            .secret
            .as_ref()
            .map_or(&self.prompt, |secret| &secret.prompt);
        let (editor, rows) = (&mut self.editor, &self.status);
        let screen_rows = self.shared.size().height;
        self.screen.terminal().draw(|frame| {
            let area = frame.area();
            // The status rows first, the rows the prompt needs below them.
            let editor_rows = editor.extra_rows(area.width).saturating_add(1);
            let used = area.height.saturating_sub(editor_rows).min(status::height(
                rows.len(),
                screen_rows,
                editor_rows,
            ));
            let (shown, hidden) = status::layout(rows.len(), screen_rows, editor_rows);
            let buf = frame.buffer_mut();
            for (i, row) in rows.iter().take(shown.min(usize::from(used))).enumerate() {
                let y = area.y + saturating_u16(i);
                row.render(Rect::new(area.x, y, area.width, 1), buf);
            }
            if hidden > 0 && usize::from(used) > shown {
                let y = area.y + saturating_u16(shown);
                Line::from(format!("+{hidden} more"))
                    .render_to(Rect::new(area.x, y, area.width, 1), buf);
            }
            let prompt_area = Rect::new(area.x, area.y + used, area.width, area.height - used);
            if let Some(cursor) = editor.render(prompt_area, frame.buffer_mut(), prompt) {
                frame.set_cursor_position(cursor);
            }
        })
    }

    /// The output not drawn: the rows of the failed frame (some may have reached the screen:
    /// shown twice rather than lost), then what waits in `entries` (the remaining rows of a
    /// line partly handed over, then the original lines not wrapped yet).
    fn take_undrawn(&mut self) -> Vec<Line<'static>> {
        let mut undrawn: Vec<Line<'static>> = self.in_flight.drain(..).collect();
        for entry in self.entries.drain(..) {
            undrawn.extend(entry.rows);
            undrawn.extend(entry.source);
            self.shared.release(entry.bytes);
        }
        undrawn
    }

    /// Copy an error writing the history file where `Session::take_history_error` finds it.
    fn keep_history_error(&mut self) {
        if let Some(error) = self.editor.take_history_error() {
            *self
                .shared
                .history_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(error);
        }
    }

    /// Record the first error of the session and report it once through `next_event`.
    fn fail(&mut self, error: io::Error) {
        if self.error.is_none() {
            let _ = self.events.send(Err(copy_error(&error)));
            self.error = Some(error);
        }
    }

    /// The orderly shutdown (see `Session::finish`); return the first error of the session.
    fn shut_down(mut self, message: Option<&str>) -> io::Result<()> {
        // 1. The keyboard thread notices within one poll period.
        self.shared
            .stop_input
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // A terminal that went away (its pty closed) can keep crossterm's `read` from
        // returning: after `KEYBOARD_JOIN`, the thread is left to end with the process.
        if let Some(keyboard) = self.keyboard.take() {
            let deadline = std::time::Instant::now() + KEYBOARD_JOIN;
            while !keyboard.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            if keyboard.is_finished() && keyboard.join().is_err() {
                self.fail(panicked());
            }
        }
        // 2. Drain everything queued, including what arrives meanwhile, then 3. switch the
        // writers to the closing state (new writes wait), in the same lock. A writer that
        // never stops would keep the drain going: after `DRAIN_TIME`, the writers wait, and
        // what they had queued is still printed.
        let deadline = std::time::Instant::now() + DRAIN_TIME;
        // After a failure, the output that never reached the screen: kept, in order, for the
        // after-close destination (writer rule 4).
        let mut queued_lines = Vec::new();
        loop {
            let (items, closing) = {
                let mut state = self.shared.lock();
                let closing = state.items.is_empty()
                    || self.error.is_some()
                    || std::time::Instant::now() >= deadline;
                if closing {
                    state.writers = WriterState::Closing;
                }
                (state.items.drain(..).collect::<Vec<Item>>(), closing)
            };
            if self.error.is_none() {
                self.apply(items, false);
                self.flush_output(true);
            } else {
                for item in items {
                    if let Item::Output { lines, bytes } | Item::Status { lines, bytes, .. } = item
                    {
                        queued_lines.extend(lines.into_lines());
                        self.shared.release(bytes);
                    }
                }
            }
            if closing {
                // Writers waiting for room may still be blocked: let them see `Closing`.
                self.shared.writers_wake.notify_all();
                break;
            }
        }
        if self.error.is_none() {
            // 4. The message, above the viewport.
            if let Some(message) = message {
                let text = tilefab_core::text::Text::from_ansi(message);
                self.queue_rows(text.lines, 0);
            }
            self.flush_output(true);
        }
        let undrawn = if self.error.is_none() {
            // Output that found no room (a screen of one row) is printed by the restoration.
            let released = self.hand_over();
            self.shared.release(released);
            Vec::new()
        } else {
            let mut undrawn = self.take_undrawn();
            undrawn.append(&mut queued_lines);
            undrawn
        };
        // 5. Clear the viewport, restore the terminal, then let the writers through.
        let screen = self.screen;
        let finished = catch(|| screen.finish());
        self.shared.set_size(Size::new(0, 0));
        // A `finish` called after the failure: its message goes with the undrawn output.
        let late_message = {
            let mut state = self.shared.lock();
            state.writers = WriterState::Closed;
            state.finish.take().and_then(|finish| finish.message)
        };
        self.shared.writers_wake.notify_all();
        if self.error.is_some() {
            let mut undrawn = undrawn;
            if let Some(message) = message.map(str::to_string).or(late_message) {
                undrawn.extend(tilefab_core::text::Text::from_ansi(&message).lines);
            }
            if !undrawn.is_empty() {
                let _ = self.shared.write_lines_after_close(&undrawn);
            }
        }
        let late = std::mem::take(&mut self.shared.lock().late);
        if !late.is_empty() {
            let late: Vec<Line<'static>> = late.into_iter().flat_map(Lines::into_lines).collect();
            let _ = self.shared.write_lines_after_close(&late);
        }
        // 6. The signal listener keeps running: from now on a signal ends the process (tokio
        // never gives a signal back its default action once it is handled).
        #[cfg(feature = "signals")]
        self.shared
            .signals_exit
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // 7. The first error, if any.
        match (self.error.take(), finished) {
            (Some(error), _) | (None, Err(error)) => Err(error),
            (None, Ok(())) => Ok(()),
        }
    }
}

/// Run `f`, turning a panic into an error.
fn catch(f: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    panic::catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(panicked()))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use tilefab_core::text::Line;

    use super::Entry;

    fn entry(lines: &[&str]) -> Entry {
        Entry {
            rows: VecDeque::new(),
            source: lines
                .iter()
                .map(|line| Line::from(line.to_string()))
                .collect(),
            bytes: 0,
            clear: false,
        }
    }

    fn widths(rows: &VecDeque<Line<'static>>) -> Vec<usize> {
        rows.iter().map(Line::width).collect()
    }

    #[test]
    fn only_the_lines_the_room_takes_are_wrapped() {
        let long = "x".repeat(100);
        let mut entry = entry(&[&long, &long, &long]);
        entry.refill(0, 40);
        assert!(entry.rows.is_empty(), "no room: nothing wrapped");
        assert_eq!(entry.source.len(), 3);
        // Room for 2 rows: the first line is wrapped whole (3 rows), the others wait as lines.
        entry.refill(2, 40);
        assert_eq!(widths(&entry.rows), [40, 40, 20]);
        assert_eq!(entry.source.len(), 2);
        entry.rows.clear();
        entry.refill(5, 50);
        assert_eq!(widths(&entry.rows), [50, 50, 50, 50]);
        assert!(entry.source.is_empty());
    }

    #[test]
    fn without_columns_the_lines_move_unwrapped() {
        let mut entry = entry(&["abc", "", "de"]);
        entry.refill(2, 0);
        assert_eq!(widths(&entry.rows), [3, 0]);
        assert_eq!(entry.source.len(), 1);
    }
}
