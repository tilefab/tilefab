//! `Text::from_ansi` and `Line::from_ansi` with arbitrary text mixing SGR and other escape
//! sequences: no panic, and the security property holds: no control character, no ESC and no
//! bidi control in any span; drawn into a buffer, the text keeps the buffer invariants.

#![no_main]

#[path = "common.rs"]
mod common;

use arbitrary::Arbitrary;
use common::{Piece, check_buffer, text};
use libfuzzer_sys::fuzz_target;
use tilefab_core::{Buffer, Line, Rect, Text};

/// Pieces that random bytes would rarely produce: escape sequences of every kind, cut or
/// whole, and the bidi controls.
const SEQUENCES: &[&str] = &[
    "\x1b",
    "\x1b[",
    "\x1b[1;32m",
    "\x1b[38;5;208m",
    "\x1b[48;2;1;2;3m",
    "\x1b[38:2::1:2:3m",
    "\x1b[0m",
    "\x1b[2J",
    "\x1b[?25l",
    "\x1b]52;c;aGk=\x07",
    "\x1b]0;title\x1b\\",
    "\x1bP1$q",
    "\x1b_",
    "\x1b(B",
    "\u{9b}",
    "\u{9c}",
    "\u{9d}",
    "\u{202e}",
    "\u{2066}",
    "\u{2069}",
    "\u{200f}",
    "\u{61c}",
    ";",
    "m",
    "\r\n",
];

#[derive(Debug, Arbitrary)]
enum Part {
    Text(Vec<Piece>),
    Sequence(u8),
    Raw(String),
}

/// Characters `from_ansi` must never keep.
fn forbidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{61c}'
        )
}

fn check<'a>(lines: impl IntoIterator<Item = &'a Line<'a>>) {
    for line in lines {
        for span in &line.spans {
            assert!(
                !span.content.chars().any(forbidden),
                "forbidden character kept in {:?}",
                span.content
            );
            assert!(!span.content.is_empty(), "empty span");
        }
    }
}

fuzz_target!(|parts: Vec<Part>| {
    let mut input = String::new();
    for part in parts.iter().take(64) {
        match part {
            Part::Text(pieces) => input.push_str(&text(pieces)),
            Part::Sequence(i) => input.push_str(SEQUENCES[usize::from(*i) % SEQUENCES.len()]),
            Part::Raw(raw) => input.push_str(raw),
        }
    }
    let text = Text::from_ansi(&input);
    assert_eq!(text.lines.len(), input.matches('\n').count() + 1);
    check(&text.lines);
    let line = Line::from_ansi(&input);
    check([&line]);
    let mut buf = Buffer::empty(Rect::new(0, 0, 40, 8));
    text.render_to(buf.area(), &mut buf);
    check_buffer(&buf);
});
