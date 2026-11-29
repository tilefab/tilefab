//! The characters tilefab never puts on the screen: [`is_forbidden`].
//!
//! Control characters ([`char::is_control`]) are refused on every path to the screen. So are a
//! few Unicode *format* characters that are not controls but change how text is displayed:
//! the bidi embeddings, overrides, isolates and marks, the mechanism of "Trojan Source" attacks
//! (CVE-2021-42574, text displayed in another order than it is stored), and the line and
//! paragraph separators. A terminal that reordered text would no longer match tilefab's model
//! of the screen either. The filter cannot be turned off: text that relies on explicit bidi
//! controls is shown in logical order.
//!
//! Kept, because legitimate text needs them and they do not reorder anything: the zero-width
//! joiner and non-joiner (`U+200D`, `U+200C`: emoji sequences, Indic and Persian scripts),
//! variation selectors (`U+FE00`–`U+FE0F`, `U+E0100`–`U+E01EF`), emoji tag characters
//! (`U+E0020`–`U+E007F`, subdivision flags). Other invisible characters (`U+200B` zero-width
//! space, `U+2060` word joiner, `U+FEFF`, the soft hyphen `U+00AD`) do not reorder text and are
//! kept too; filtering them is a possible later extension.

/// True for the characters that tilefab never puts on the screen although they are not
/// [`char::is_control`]: the bidi embeddings and overrides (`U+202A`–`U+202E`), isolates
/// (`U+2066`–`U+2069`) and marks (`U+200E`, `U+200F`, `U+061C`), and the line and paragraph
/// separators (`U+2028`, `U+2029`).
///
/// ```
/// use tilefab_core::is_unsafe_format;
///
/// assert!(is_unsafe_format('\u{202E}')); // RIGHT-TO-LEFT OVERRIDE
/// assert!(!is_unsafe_format('\u{200D}')); // ZERO WIDTH JOINER, in emoji sequences
/// assert!(!is_unsafe_format('\n')); // a control character, not a format one
/// ```
#[must_use]
pub const fn is_unsafe_format(c: char) -> bool {
    matches!(
        c,
        '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{61c}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// True for `char::is_control(c) || is_unsafe_format(c)`: the single predicate every tilefab
/// path to the screen uses (cells, widgets, the line editor, its history, `Text::from_ansi`).
///
/// ```
/// use tilefab_core::is_forbidden;
///
/// assert!(is_forbidden('\u{1b}'));
/// assert!(is_forbidden('\u{2066}'));
/// assert!(!is_forbidden('é'));
/// ```
#[must_use]
pub fn is_forbidden(c: char) -> bool {
    c.is_control() || is_unsafe_format(c)
}

/// Whether `c` is a line or paragraph separator, read as a line break where line breaks mean
/// something (`Text::from_ansi`, a paste).
pub(crate) const fn is_separator(c: char) -> bool {
    matches!(c, '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unsafe_format_characters_and_their_boundaries() {
        for c in [
            '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}', '\u{200e}', '\u{200f}', '\u{61c}',
            '\u{2028}', '\u{2029}',
        ] {
            assert!(is_unsafe_format(c), "{c:?}");
            assert!(is_forbidden(c), "{c:?}");
        }
        for c in [
            '\u{2065}'..='\u{2065}',
            '\u{206a}'..='\u{206a}',
            '\u{202f}'..='\u{202f}',
            '\u{200d}'..='\u{200d}',
            '\u{200c}'..='\u{200c}',
            '\u{200b}'..='\u{200b}',
            '\u{2060}'..='\u{2060}',
            '\u{feff}'..='\u{feff}',
            '\u{ad}'..='\u{ad}',
            '\u{fe00}'..='\u{fe0f}',
            '\u{e0100}'..='\u{e01ef}',
            '\u{e0020}'..='\u{e007f}',
        ]
        .into_iter()
        .flatten()
        {
            assert!(!is_unsafe_format(c), "{c:?} must be kept");
        }
    }

    #[test]
    fn the_kept_characters_still_form_their_graphemes() {
        // A family (ZWJ), a keycap (U+FE0F), the flag of Scotland (tag characters).
        for text in [
            "👨\u{200d}👩\u{200d}👧",
            "1\u{fe0f}\u{20e3}",
            "🏴\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}",
        ] {
            assert!(!text.chars().any(is_forbidden), "{text:?}");
        }
    }
}
