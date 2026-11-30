//! Ready-made sets of symbols for the `symbols` list of a [`LineWidget`](crate::LineWidget),
//! named after their shape.
//!
//! Each set is an array of `&str`: index 0 is the initial state, the last index the final
//! one (for a pair: index 0 is "no", index 1 "yes", so `ok as usize` picks the entry). A
//! *spinner* is a cycle instead: index 0 is its first frame, and the frames are shown in
//! order, back to 0 after the last one. Every symbol of a set is a single grapheme, and all
//! the symbols of a set have the same width, so a column does not move when the state
//! changes. No set has more than [`MAX_ENTRIES`](crate::MAX_ENTRIES) symbols, the size of a
//! `symbols` list.
//!
//! ```
//! use tilefab_widget::{Entry, LineWidget, symbols};
//!
//! let widget = LineWidget::builder("S L")
//!     .symbols(symbols::CIRCLES_4.map(Entry::new))
//!     .build()?;
//! # let _ = widget;
//! # Ok::<(), tilefab_widget::BuildError>(())
//! ```
//!
//! The emoji sets are 2 columns wide, the others 1. Some sets have an *ambiguous width* in
//! Unicode, which their documentation says: tilefab counts them as 1 column, as most
//! terminals do, but some fonts (and terminals set up for East Asian text) draw them 2
//! columns wide, over the next cell.

/// `🔴 🟠 🟡 🟢`: four colored circles, from red to green.
pub const CIRCLES_4: [&str; 4] = ["🔴", "🟠", "🟡", "🟢"];

/// `🟥 🟧 🟨 🟩`: four colored squares, from red to green.
pub const SQUARES_4: [&str; 4] = ["🟥", "🟧", "🟨", "🟩"];

/// `🔴 🟡 🟢`: three colored circles, from red to green through yellow.
pub const CIRCLES_3: [&str; 3] = ["🔴", "🟡", "🟢"];

/// `🟥 🟨 🟩`: three colored squares, from red to green through yellow.
pub const SQUARES_3: [&str; 3] = ["🟥", "🟨", "🟩"];

/// `🔴 🟠 🟢`: three colored circles, from red to green through orange.
pub const CIRCLES_3_ORANGE: [&str; 3] = ["🔴", "🟠", "🟢"];

/// `🟥 🟧 🟩`: three colored squares, from red to green through orange.
pub const SQUARES_3_ORANGE: [&str; 3] = ["🟥", "🟧", "🟩"];

/// `🌑 🌒 🌓 🌔 🌕`: the moon phases, from new moon to full moon.
pub const MOON_5: [&str; 5] = ["🌑", "🌒", "🌓", "🌔", "🌕"];

/// `❌ ⭕️`: an emoji cross, then an emoji circle (with the emoji variation selector, U+FE0F).
pub const CROSS_CIRCLE: [&str; 2] = ["❌", "\u{2B55}\u{FE0F}"];

/// `❌ ✅`: an emoji cross, then an emoji check mark.
pub const CROSS_CHECK_EMOJI: [&str; 2] = ["❌", "✅"];

/// `⬜ ✅`: an empty emoji box, then an emoji check mark.
pub const BOX_CHECK: [&str; 2] = ["⬜", "✅"];

/// `ℹ️ ⚠️ ⛔`: information, warning, error, from the least to the most severe (with the
/// emoji variation selector, U+FE0F, on the first two: without it, terminals disagree on
/// their width).
pub const SEVERITY: [&str; 3] = ["\u{2139}\u{FE0F}", "\u{26A0}\u{FE0F}", "⛔"];

/// `✘ ✔︎`: a heavy text cross, then a heavy text check mark (with the text variation
/// selector, U+FE0E, so that terminals do not draw it as a 2-column emoji).
pub const CROSS_CHECK: [&str; 2] = ["✘", "\u{2714}\u{FE0E}"];

/// `✗ ✓`: a light text cross, then a light text check mark.
pub const TEXT_CROSS_CHECK: [&str; 2] = ["✗", "✓"];

/// `⁰ ¹ ² ³ ⁴ ⁵ ⁶ ⁷ ⁸ ⁹`: the superscript digits, index `n` for the digit `n`.
///
/// Ambiguous width: `¹ ² ³ ⁴`.
pub const SUPERSCRIPT_DIGITS: [&str; 10] = ["⁰", "¹", "²", "³", "⁴", "⁵", "⁶", "⁷", "⁸", "⁹"];

/// `₀ ₁ ₂ ₃ ₄ ₅ ₆ ₇ ₈ ₉`: the subscript digits, index `n` for the digit `n`.
///
/// Ambiguous width: `₁ ₂ ₃ ₄`.
pub const SUBSCRIPT_DIGITS: [&str; 10] = ["₀", "₁", "₂", "₃", "₄", "₅", "₆", "₇", "₈", "₉"];

/// `⓪ ① ② ③ ④ ⑤ ⑥ ⑦ ⑧ ⑨`: the circled digits, index `n` for the digit `n`.
///
/// Ambiguous width.
pub const CIRCLED_DIGITS: [&str; 10] = ["⓪", "①", "②", "③", "④", "⑤", "⑥", "⑦", "⑧", "⑨"];

/// `⓿ ❶ ❷ ❸ ❹ ❺ ❻ ❼ ❽ ❾`: the negative (filled) circled digits, index `n` for the digit `n`.
///
/// Ambiguous width.
pub const NEGATIVE_CIRCLED_DIGITS: [&str; 10] = ["⓿", "❶", "❷", "❸", "❹", "❺", "❻", "❼", "❽", "❾"];

/// `⓵ ⓶ ⓷ ⓸ ⓹ ⓺ ⓻ ⓼ ⓽`: the double circled digits from 1 to 9. Unicode has no double
/// circled zero, so index `n` is the digit `n + 1`.
///
/// Ambiguous width.
pub const DOUBLE_CIRCLED_DIGITS: [&str; 9] = ["⓵", "⓶", "⓷", "⓸", "⓹", "⓺", "⓻", "⓼", "⓽"];

/// `○ ◔ ◑ ◕ ●`: a circle filling by quarters, for 0, 25, 50, 75 and 100 %.
///
/// Ambiguous width: `○ ◑ ●`.
pub const PIE_5: [&str; 5] = ["○", "◔", "◑", "◕", "●"];

/// `▁ ▂ ▃ ▄ ▅ ▆ ▇ █`: a vertical bar rising by eighths, for a level in one column.
///
/// Ambiguous width.
pub const VERTICAL_BARS_8: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

/// `⠋ ⠙ ⠹ ⠸ ⠼ ⠴ ⠦ ⠧ ⠇ ⠏`: a spinner of braille dots turning clockwise, to step with
/// `set_symbol` at each tick (`(frame + 1) % BRAILLE_SPINNER.len()`).
pub const BRAILLE_SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// `🕛 🕒 🕕 🕘`: four clock faces, every 3 hours from 12 o'clock.
pub const CLOCK_4: [&str; 4] = ["🕛", "🕒", "🕕", "🕘"];

/// `🕛 🕑 🕓 🕕 🕗 🕙`: six clock faces, every 2 hours from 12 o'clock.
pub const CLOCK_6: [&str; 6] = ["🕛", "🕑", "🕓", "🕕", "🕗", "🕙"];

/// `⏳ ⌛`: an hourglass with sand flowing, then with the sand run out: running, then done.
pub const HOURGLASS: [&str; 2] = ["⏳", "⌛"];

/// `⏹️ ▶️ ⏸️`: stopped, playing, paused (with the emoji variation selector, U+FE0F: without
/// it, terminals disagree on their width).
pub const MEDIA: [&str; 3] = ["\u{23F9}\u{FE0F}", "\u{25B6}\u{FE0F}", "\u{23F8}\u{FE0F}"];

/// `⚪ ⚫ 🔵 🟣 🟤`: circles of neutral colors, to tell categories apart: not a progression.
pub const NEUTRAL_CIRCLES: [&str; 5] = ["⚪", "⚫", "🔵", "🟣", "🟤"];

/// `０ １ ２ ３ ４ ５ ６ ７ ８ ９`: the fullwidth digits, index `n` for the digit `n`: 2 columns
/// wide, like the emoji sets they can stand next to.
pub const FULLWIDTH_DIGITS: [&str; 10] =
    ["０", "１", "２", "３", "４", "５", "６", "７", "８", "９"];

/// `⚀ ⚁ ⚂ ⚃ ⚄ ⚅`: the faces of a die, from 1 to 6, so index `n` is the face `n + 1`.
pub const DICE: [&str; 6] = ["⚀", "⚁", "⚂", "⚃", "⚄", "⚅"];

/// `▏ ▎ ▍ ▌ ▋ ▊ ▉ █`: a horizontal bar growing by eighths, for a level in one column.
///
/// Ambiguous width.
pub const HORIZONTAL_BARS_8: [&str; 8] = ["▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];

/// `↓ ↘ → ↗ ↑`: arrows turning from down to up, for a trend from falling to rising.
///
/// Ambiguous width.
pub const ARROWS_5: [&str; 5] = ["↓", "↘", "→", "↗", "↑"];

/// `▼ ▶︎ ▲`: triangles pointing down, right and up, for a falling, steady or rising trend
/// (with the text variation selector, U+FE0E, on `▶︎`, so that terminals do not draw it as
/// an emoji).
///
/// Ambiguous width.
pub const TRIANGLES: [&str; 3] = ["▼", "\u{25B6}\u{FE0E}", "▲"];

/// `☆ ★`: an empty star, then a filled one.
///
/// Ambiguous width.
pub const STARS: [&str; 2] = ["☆", "★"];

/// `♡ ♥︎`: an empty heart, then a filled one (with the text variation selector, U+FE0E, on
/// `♥︎`, so that terminals do not draw it as a red emoji).
///
/// Ambiguous width.
pub const HEARTS: [&str; 2] = ["♡", "\u{2665}\u{FE0E}"];

/// `◴ ◷ ◶ ◵`: a spinner of a quarter circle turning clockwise, to step with `set_symbol` at
/// each tick.
pub const QUARTER_SPINNER: [&str; 4] = ["◴", "◷", "◶", "◵"];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Entry;
    use unicode_width::UnicodeWidthStr;

    /// One set, as its documentation describes it.
    struct Set {
        name: &'static str,
        symbols: &'static [&'static str],
        /// The width of every symbol.
        width: usize,
        /// The symbols whose width is ambiguous, as documented: none, some, or all (`ALL`).
        ambiguous: &'static [&'static str],
    }

    /// Marks a set whose symbols are all of ambiguous width.
    const ALL: &[&str] = &["*"];

    const fn set(
        name: &'static str,
        symbols: &'static [&'static str],
        width: usize,
        ambiguous: &'static [&'static str],
    ) -> Set {
        Set {
            name,
            symbols,
            width,
            ambiguous,
        }
    }

    const SETS: [Set; 34] = [
        set("CIRCLES_4", &CIRCLES_4, 2, &[]),
        set("SQUARES_4", &SQUARES_4, 2, &[]),
        set("CIRCLES_3", &CIRCLES_3, 2, &[]),
        set("SQUARES_3", &SQUARES_3, 2, &[]),
        set("CIRCLES_3_ORANGE", &CIRCLES_3_ORANGE, 2, &[]),
        set("SQUARES_3_ORANGE", &SQUARES_3_ORANGE, 2, &[]),
        set("MOON_5", &MOON_5, 2, &[]),
        set("CROSS_CIRCLE", &CROSS_CIRCLE, 2, &[]),
        set("CROSS_CHECK_EMOJI", &CROSS_CHECK_EMOJI, 2, &[]),
        set("BOX_CHECK", &BOX_CHECK, 2, &[]),
        set("SEVERITY", &SEVERITY, 2, &[]),
        set("CROSS_CHECK", &CROSS_CHECK, 1, &[]),
        set("TEXT_CROSS_CHECK", &TEXT_CROSS_CHECK, 1, &[]),
        set(
            "SUPERSCRIPT_DIGITS",
            &SUPERSCRIPT_DIGITS,
            1,
            &["¹", "²", "³", "⁴"],
        ),
        set(
            "SUBSCRIPT_DIGITS",
            &SUBSCRIPT_DIGITS,
            1,
            &["₁", "₂", "₃", "₄"],
        ),
        set("CIRCLED_DIGITS", &CIRCLED_DIGITS, 1, ALL),
        set("NEGATIVE_CIRCLED_DIGITS", &NEGATIVE_CIRCLED_DIGITS, 1, ALL),
        set("DOUBLE_CIRCLED_DIGITS", &DOUBLE_CIRCLED_DIGITS, 1, ALL),
        set("PIE_5", &PIE_5, 1, &["○", "◑", "●"]),
        set("VERTICAL_BARS_8", &VERTICAL_BARS_8, 1, ALL),
        set("BRAILLE_SPINNER", &BRAILLE_SPINNER, 1, &[]),
        set("CLOCK_4", &CLOCK_4, 2, &[]),
        set("CLOCK_6", &CLOCK_6, 2, &[]),
        set("HOURGLASS", &HOURGLASS, 2, &[]),
        set("MEDIA", &MEDIA, 2, &[]),
        set("NEUTRAL_CIRCLES", &NEUTRAL_CIRCLES, 2, &[]),
        set("FULLWIDTH_DIGITS", &FULLWIDTH_DIGITS, 2, &[]),
        set("DICE", &DICE, 1, &[]),
        set("HORIZONTAL_BARS_8", &HORIZONTAL_BARS_8, 1, ALL),
        set("ARROWS_5", &ARROWS_5, 1, ALL),
        set("TRIANGLES", &TRIANGLES, 1, ALL),
        set("STARS", &STARS, 1, ALL),
        set("HEARTS", &HEARTS, 1, ALL),
        set("QUARTER_SPINNER", &QUARTER_SPINNER, 1, &[]),
    ];

    #[test]
    fn every_symbol_is_valid_and_a_set_has_one_width() {
        for Set {
            name,
            symbols,
            width,
            ..
        } in SETS
        {
            for symbol in symbols {
                assert_eq!(
                    Entry::new(*symbol).check_symbol(),
                    Ok(width),
                    "{name}: {symbol:?} is not a valid symbol {width} column(s) wide"
                );
            }
        }
    }

    #[test]
    fn the_documented_ambiguous_widths_are_the_real_ones() {
        // A symbol has an ambiguous width when East Asian rules give it another width.
        for Set {
            name,
            symbols,
            ambiguous,
            ..
        } in SETS
        {
            for symbol in symbols {
                let is_ambiguous = symbol.width() != symbol.width_cjk();
                let documented = ambiguous == ALL || ambiguous.contains(symbol);
                assert_eq!(
                    is_ambiguous, documented,
                    "{name}: {symbol:?} ambiguous: {is_ambiguous}, documented: {documented}"
                );
            }
        }
    }

    #[test]
    fn symbols_of_a_set_are_distinct() {
        for Set { name, symbols, .. } in SETS {
            for (i, symbol) in symbols.iter().enumerate() {
                assert!(
                    !symbols[..i].contains(symbol),
                    "{name}: {symbol:?} appears twice"
                );
            }
        }
    }

    #[test]
    fn the_sets_build_a_widget() {
        for Set { name, symbols, .. } in SETS {
            let built = crate::LineWidget::builder("S")
                .symbols(symbols.iter().map(|symbol| Entry::new(*symbol)))
                .build();
            assert!(built.is_ok(), "{name}: {:?}", built.err());
        }
    }
}
