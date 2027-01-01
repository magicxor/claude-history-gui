use crate::case_fold::{drops_following_dot_above, push_folded};
use icu_normalizer::ComposingNormalizerBorrowed;
use std::borrow::Cow;
use std::collections::HashMap;

fn is_cjk_punctuation(c: char) -> bool {
    matches!(
        c,
        '\u{3000}'
            | '\u{3001}'
            | '\u{3002}'
            | '\u{3008}'
            | '\u{3009}'
            | '\u{300A}'
            | '\u{300B}'
            | '\u{300C}'
            | '\u{300D}'
            | '\u{300E}'
            | '\u{300F}'
            | '\u{3010}'
            | '\u{3011}'
            | '\u{3014}'
            | '\u{3015}'
            | '\u{3016}'
            | '\u{3017}'
            | '\u{FF01}'
            | '\u{FF08}'
            | '\u{FF09}'
            | '\u{FF0C}'
            | '\u{FF1A}'
            | '\u{FF1B}'
            | '\u{FF1F}'
            | '\u{201C}'
            | '\u{201D}'
            | '\u{2018}'
            | '\u{2019}'
            | '\u{2014}'
            | '\u{2026}'
            | '\u{00B7}'
    )
}

/// `text` in Unicode Normalization Form C, so composed and decomposed
/// accents compare equal.
pub fn nfc(text: &str) -> Cow<'_, str> {
    ComposingNormalizerBorrowed::new_nfc().normalize(text)
}

/// The form search terms and texts compare in: NFC, separators as spaces,
/// and full case folding (see `case_fold`).
pub fn normalize_for_search(text: &str) -> String {
    let text = nfc(text);
    let mut out = String::with_capacity(text.len());
    text.chars().for_each(|ch| push_normalized(&mut out, ch));
    out
}

#[inline]
fn normalize_ascii(byte: u8) -> char {
    if is_word_separator(byte.into()) {
        ' '
    } else {
        char::from(byte.to_ascii_lowercase())
    }
}

#[inline]
fn push_normalized(out: &mut String, ch: char) {
    if ch.is_ascii() {
        out.push(normalize_ascii(ch as u8));
    } else if is_word_separator(ch) {
        out.push(' ');
    } else {
        push_folded(out, ch);
    }
}

/// Byte ranges of the occurrences of `word` in `text`, both search-normalized,
/// that keyword search counts: those at a word start, or all of them when
/// `anywhere` (the substring fallback of queries with CJK text). Occurrences
/// do not overlap.
pub fn word_match_ranges(text: &str, word: &str, anywhere: bool) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    if word.is_empty() {
        return ranges;
    }
    let mut start = 0;
    while let Some(pos) = text[start..].find(word) {
        let at = start + pos;
        if anywhere || is_word_start(text, at) {
            ranges.push((at, at + word.len()));
            start = at + word.len();
        } else {
            start = at + text[at..].chars().next().map_or(1, char::len_utf8);
        }
    }
    ranges
}

/// A text in NFC with its search-normalized form, for finding query words
/// the way keyword search does and mapping the matches back to the text.
pub struct NormalizedText<'a> {
    raw: &'a str,
    form: NormalizedForm,
}

impl<'a> NormalizedText<'a> {
    /// `raw` should be in NFC, as loaded conversation texts are; the
    /// normalized form is then `normalize_for_search(raw)`.
    pub fn new(raw: &'a str) -> Self {
        Self {
            raw,
            form: NormalizedForm::new(raw),
        }
    }

    pub fn raw(&self) -> &'a str {
        self.raw
    }

    pub fn normalized(&self) -> &str {
        self.form.normalized()
    }

    /// Byte ranges in the raw text, sorted, of the matches of the words of
    /// `query` (search-normalized, words separated by spaces). Words match
    /// at word starts, or anywhere when the query has CJK text, as in
    /// keyword search.
    pub fn query_ranges(&self, query: &str) -> Vec<(usize, usize)> {
        self.form.query_ranges(self.raw, query)
    }

    /// Byte ranges in the raw text of the chars that `ranges`, byte ranges in
    /// the normalized form, came from.
    pub fn raw_ranges(&self, ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
        self.form.raw_ranges(self.raw, ranges)
    }
}

#[inline]
pub fn is_word_separator(c: char) -> bool {
    c.is_whitespace() || c == '_' || c == '-' || c == '/' || is_cjk_punctuation(c)
}

/// Whether a word starts at `next` (`None` at the end of the text) when it
/// follows `prev`: `prev` is not alphanumeric, or one of the two is a letter
/// and the other a digit, so `1` starts a word in `v1` and `v` in `2v`.
/// Letters are alphanumeric chars that are not numeric. Case changes are not
/// word starts.
#[inline]
pub fn starts_word(prev: char, next: Option<char>) -> bool {
    if prev.is_ascii() && next.is_none_or(|c| c.is_ascii()) {
        let next = next.map_or(b' ', |c| c as u8);
        let prev = prev as u8;
        return !prev.is_ascii_alphanumeric()
            || (next.is_ascii_alphanumeric() && prev.is_ascii_digit() != next.is_ascii_digit());
    }
    !prev.is_alphanumeric()
        || next.is_some_and(|next| next.is_alphanumeric() && prev.is_numeric() != next.is_numeric())
}

/// Whether `pos` starts a word: it follows nothing, or `starts_word` holds
/// for the chars around it. A combining dot above that folding drops (see
/// `case_fold`) belongs to the char before it, so raw and normalized text
/// agree on word starts.
pub fn is_word_start(text: &str, pos: usize) -> bool {
    let mut before = text[..pos].chars().rev();
    let prev = match before.next() {
        None => return true,
        Some('\u{307}') => match before.next() {
            Some(c) if drops_following_dot_above(c) => c,
            _ => return true,
        },
        Some(c) => c,
    };
    starts_word(prev, text[pos..].chars().next())
}

/// ASCII chars that a non-ASCII char lowercases to, with that char's first
/// UTF-8 byte: `İ` (U+0130) and the Kelvin sign (U+212A).
const ASCII_FROM_NON_ASCII: [(char, u8); 2] = [('i', 0xC4), ('k', 0xE2)];

/// Byte offset of the first char at or after `from` whose lowercase form
/// may start with `first`, a lowercase char. Every char whose
/// `to_lowercase()` starts with `first` is found; some others are too, so
/// callers check each one. Offsets are char boundaries.
pub fn next_lowercase_candidate(text: &str, from: usize, first: char) -> Option<usize> {
    let haystack = &text.as_bytes()[from..];
    let found = if first.is_ascii() {
        let lower = first as u8;
        let upper = first.to_ascii_uppercase() as u8;
        match ASCII_FROM_NON_ASCII
            .iter()
            .find(|(ascii, _)| *ascii == first)
        {
            Some(&(_, lead)) => memchr::memchr3(lower, upper, lead, haystack),
            None => memchr::memchr2(lower, upper, haystack),
        }
    } else {
        // Only non-ASCII chars lowercase to non-ASCII ones.
        haystack.iter().position(|&byte| byte >= 0xC0)
    };
    found.map(|offset| from + offset)
}

pub fn contains_prefix_match(text: &str, word: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = text[start..].find(word) {
        let actual_pos = start + pos;
        if is_word_start(text, actual_pos) {
            return true;
        }
        start = actual_pos + text[actual_pos..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Returns `s` cut to at most `max` bytes on a char boundary.
pub fn truncate_on_char_boundary(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

// ---------------------------------------------------------------------------
// Fork addition: an owned normalized form
// ---------------------------------------------------------------------------

/// The search-normalized form of a text, held without the text: what
/// [`NormalizedText`] computes, owned so that a caller can keep it beside a
/// text it already stores and match many queries against it without
/// normalizing again (the GUI viewer's find runs every keystroke over the
/// same segment texts). Not in upstream.
///
/// Offsets map back to the text through a sparse list of the chars whose
/// normalized form is not one char of the same length. [`NormalizedText`]
/// wraps this form (upstream 408cdd8 has its own copy of the mapping).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NormalizedForm {
    normalized: String,
    raw_len: usize,
    shifts: Vec<FormShift>,
}

/// A raw char and the bytes it normalized to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FormShift {
    normalized: usize,
    normalized_len: usize,
    raw: usize,
    raw_len: usize,
}

impl NormalizedForm {
    /// The form of `raw`, which should be in NFC as for
    /// [`NormalizedText::new`]; `normalized()` then equals
    /// `normalize_for_search(raw)`.
    pub fn new(raw: &str) -> Self {
        let mut normalized = String::with_capacity(raw.len());
        let mut shifts = Vec::new();
        let mut rest = raw;
        while !rest.is_empty() {
            // ASCII runs normalize byte for byte, one char each.
            let ascii = rest
                .bytes()
                .position(|byte| !byte.is_ascii())
                .unwrap_or(rest.len());
            normalized.extend(rest[..ascii].bytes().map(normalize_ascii));
            rest = &rest[ascii..];
            let Some(ch) = rest.chars().next() else {
                break;
            };
            let raw_at = raw.len() - rest.len();
            let at = normalized.len();
            push_normalized(&mut normalized, ch);
            let added = &normalized[at..];
            let same_shape = added.len() == ch.len_utf8()
                && added.chars().next().map(char::len_utf8) == Some(added.len());
            if !same_shape {
                shifts.push(FormShift {
                    normalized: at,
                    normalized_len: added.len(),
                    raw: raw_at,
                    raw_len: ch.len_utf8(),
                });
            }
            rest = &rest[ch.len_utf8()..];
        }
        Self {
            normalized,
            raw_len: raw.len(),
            shifts,
        }
    }

    pub fn normalized(&self) -> &str {
        &self.normalized
    }

    /// Heap bytes held: the normalized text and the offset map.
    pub fn heap_bytes(&self) -> usize {
        self.normalized.capacity() + self.shifts.capacity() * std::mem::size_of::<FormShift>()
    }

    /// [`NormalizedText::query_ranges`] for `raw`, the text this form was
    /// built from.
    pub fn query_ranges(&self, raw: &str, query: &str) -> Vec<(usize, usize)> {
        let anywhere = contains_cjk(query);
        let mut ranges: Vec<(usize, usize)> = query
            .split_whitespace()
            .flat_map(|word| word_match_ranges(&self.normalized, word, anywhere))
            .collect();
        ranges.sort_unstable();
        self.raw_ranges(raw, &ranges)
    }

    /// [`NormalizedText::raw_ranges`] for `raw`, the text this form was built
    /// from.
    pub fn raw_ranges(&self, raw: &str, ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
        debug_assert_eq!(raw.len(), self.raw_len, "a form of another text");
        ranges
            .iter()
            .map(|&(start, end)| {
                (
                    self.raw_char_at(raw, start).0,
                    self.raw_char_at(raw, end.max(start + 1) - 1).1,
                )
            })
            .collect()
    }

    /// The byte range of the raw char that normalized byte `at` came from,
    /// or an empty range at the end past the normalized text.
    fn raw_char_at(&self, raw: &str, at: usize) -> (usize, usize) {
        let len = raw.len();
        let shift = self.shifts.partition_point(|shift| shift.normalized <= at);
        let (normalized_end, raw_end) = match shift.checked_sub(1).map(|i| &self.shifts[i]) {
            Some(shift) if at < shift.normalized + shift.normalized_len => {
                return (shift.raw, shift.raw + shift.raw_len);
            }
            Some(shift) => (
                shift.normalized + shift.normalized_len,
                shift.raw + shift.raw_len,
            ),
            None => (0, 0),
        };
        let mut raw_at = raw_end + (at - normalized_end);
        if raw_at >= len {
            return (len, len);
        }
        while !raw.is_char_boundary(raw_at) {
            raw_at -= 1;
        }
        let char_len = raw[raw_at..].chars().next().map_or(0, char::len_utf8);
        (raw_at, raw_at + char_len)
    }
}

// ---------------------------------------------------------------------------
// Fork addition: phrases found whatever their letter case
// ---------------------------------------------------------------------------

/// A phrase to find in texts whatever the letter case, by the full case
/// folding of keyword search (see `case_fold`), so a phrase and the same
/// words typed without quotes agree: `straße` finds `STRASSE`, `istanbul`
/// finds `İstanbul`, `λόγος` finds `ΛΌΓΟΣ`. Unlike [`NormalizedForm`] it
/// keeps separators apart and folds only where the phrase may start, so a
/// text is searched without a copy of it. Not in upstream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldedPhrase {
    folded: String,
    starts: StartBytes,
}

/// The last UTF-8 bytes of the chars a match can start with.
#[derive(Clone, Debug, PartialEq, Eq)]
enum StartBytes {
    One(u8),
    Two(u8, u8),
    Three(u8, u8, u8),
    /// `START` and `LETTER` per byte.
    Many(Box<[u8; 256]>),
}

const START: u8 = 1;
const LETTER: u8 = 2;

impl StartBytes {
    /// For the chars whose folding starts with `first`, a folded char.
    fn new(first: char) -> Self {
        let last_byte = |ch: char| {
            let mut utf8 = [0; 4];
            *ch.encode_utf8(&mut utf8).as_bytes().last().unwrap_or(&0)
        };
        let mut bytes: Vec<u8> = chars_folding_to(first)
            .iter()
            .copied()
            .chain([first])
            .map(last_byte)
            .collect();
        bytes.sort_unstable();
        bytes.dedup();
        match bytes[..] {
            [a] => Self::One(a),
            [a, b] => Self::Two(a, b),
            [a, b, c] => Self::Three(a, b, c),
            _ => {
                let mut table = Box::new([0; 256]);
                (b'a'..=b'z')
                    .chain(b'A'..=b'Z')
                    .for_each(|byte| table[byte as usize] = LETTER);
                bytes.iter().for_each(|&byte| table[byte as usize] |= START);
                Self::Many(table)
            }
        }
    }

    /// The first of the bytes in `text` at or after `from`. May leave out
    /// letters inside ASCII words, where no word starts.
    fn find(&self, text: &[u8], from: usize) -> Option<usize> {
        let rest = &text[from..];
        let found = match self {
            Self::One(a) => memchr::memchr(*a, rest),
            Self::Two(a, b) => memchr::memchr2(*a, *b, rest),
            Self::Three(a, b, c) => memchr::memchr3(*a, *b, *c, rest),
            Self::Many(table) => {
                let mut before = from.checked_sub(1).map_or(0, |at| table[text[at] as usize]);
                rest.iter().position(|&byte| {
                    let class = table[byte as usize];
                    let inside = class & before & LETTER != 0;
                    before = class;
                    class & START != 0 && !inside
                })
            }
        };
        found.map(|at| from + at)
    }
}

/// The chars, other than `first` itself, whose folding starts with `first`.
fn chars_folding_to(first: char) -> &'static [char] {
    static VARIANTS: std::sync::OnceLock<HashMap<char, Vec<char>>> = std::sync::OnceLock::new();
    VARIANTS
        .get_or_init(|| {
            let mut variants: HashMap<char, Vec<char>> = HashMap::new();
            let mut folded = String::new();
            for ch in cased_ranges().flatten() {
                folded.clear();
                push_folded(&mut folded, ch);
                if let Some(first) = folded.chars().next().filter(|&first| first != ch) {
                    variants.entry(first).or_default().push(ch);
                }
            }
            variants
        })
        .get(&first)
        .map_or(&[], Vec::as_slice)
}

/// Ranges that hold every char folding changes (a test checks all others).
/// Kept small: the first phrase of the process walks them, on the UI thread.
fn cased_ranges() -> impl Iterator<Item = std::ops::RangeInclusive<char>> {
    [
        '\0'..='\u{2FFF}',
        '\u{A000}'..='\u{ABFF}',
        '\u{FB00}'..='\u{FFFF}',
        '\u{10400}'..='\u{10DFF}',
        '\u{11800}'..='\u{118FF}',
        '\u{16E00}'..='\u{16EFF}',
        '\u{1DF00}'..='\u{1DFFF}',
        '\u{1E900}'..='\u{1E9FF}',
    ]
    .into_iter()
}

impl FoldedPhrase {
    /// `phrase` should be in NFC, as the texts are.
    pub fn new(phrase: &str) -> Self {
        let mut folded = String::with_capacity(phrase.len());
        phrase.chars().for_each(|ch| push_folded(&mut folded, ch));
        let starts = StartBytes::new(folded.chars().next().unwrap_or('\0'));
        Self { folded, starts }
    }

    /// Byte ranges of the non-overlapping occurrences in `text` that start at
    /// a word start; only the first one with `first_only`. A char that folds
    /// to several belongs to the match as a whole.
    pub fn match_ranges(&self, text: &str, first_only: bool) -> Vec<(usize, usize)> {
        let mut ranges = Vec::new();
        if self.folded.is_empty() {
            return ranges;
        }
        let bytes = text.as_bytes();
        let mut scratch = String::new();
        let mut from = 0;
        while let Some(found) = self.starts.find(bytes, from) {
            let next = found + 1;
            from = next;
            // Most candidates are letters inside ASCII words.
            if next >= 2
                && bytes[next - 1].is_ascii_alphabetic()
                && bytes[next - 2].is_ascii_alphabetic()
            {
                continue;
            }
            // The byte can also be inside a char.
            if !text.is_char_boundary(next) {
                continue;
            }
            let mut start = next - 1;
            while !text.is_char_boundary(start) {
                start -= 1;
            }
            if !is_word_start(text, start) {
                continue;
            }
            if let Some(len) = self.prefix_len(&text[start..], &mut scratch) {
                ranges.push((start, start + len));
                if first_only {
                    break;
                }
                from = start + len;
            }
        }
        ranges
    }

    /// Byte length of the shortest prefix of `text` whose folding starts with
    /// the phrase's, if any. `scratch` is reused.
    fn prefix_len(&self, text: &str, scratch: &mut String) -> Option<usize> {
        let mut matched = 0;
        for (at, ch) in text.char_indices() {
            if ch.is_ascii() {
                if self.folded.as_bytes()[matched] != ch.to_ascii_lowercase() as u8 {
                    return None;
                }
                matched += 1;
                if matched == self.folded.len() {
                    return Some(at + 1);
                }
                continue;
            }
            // Folding drops the dot after an `i` or `j`.
            if ch == '\u{307}' && self.folded[..matched].ends_with(['i', 'j']) {
                continue;
            }
            scratch.clear();
            push_folded(scratch, ch);
            for folded in scratch.chars() {
                if !self.folded[matched..].starts_with(folded) {
                    return None;
                }
                matched += folded.len_utf8();
                if matched == self.folded.len() {
                    return Some(at + ch.len_utf8());
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_on_char_boundary_cuts_on_a_boundary() {
        assert_eq!(truncate_on_char_boundary("abcdef", 3), "abc");
        assert_eq!(truncate_on_char_boundary("ab", 3), "ab");
        assert_eq!(truncate_on_char_boundary("aéé", 3), "aé");
        assert_eq!(truncate_on_char_boundary("é", 1), "");
    }

    #[test]
    fn only_listed_non_ascii_chars_lowercase_to_ascii() {
        for c in (0x80..=0x10FFFF).filter_map(char::from_u32) {
            let Some(lower) = c.to_lowercase().next().filter(char::is_ascii) else {
                continue;
            };
            let mut utf8 = [0; 4];
            c.encode_utf8(&mut utf8);
            assert!(
                ASCII_FROM_NON_ASCII.contains(&(lower, utf8[0])),
                "{c:?} lowercases to {lower:?}"
            );
        }
    }

    #[test]
    fn lowercase_candidates_include_every_char_folding_to_first() {
        let text = "aİbKcIkéÉ_x测\u{212A}i";
        for first in ['i', 'k', 'é', 'x', '测', '_'] {
            let mut from = 0;
            let mut found = Vec::new();
            while let Some(at) = next_lowercase_candidate(text, from, first) {
                found.push(at);
                from = at + text[at..].chars().next().unwrap().len_utf8();
            }
            for (at, c) in text.char_indices() {
                if c.to_lowercase().next() == Some(first) {
                    assert!(found.contains(&at), "{first:?} misses {c:?}");
                }
            }
        }
    }

    /// The phrase by folding the whole text: what `FoldedPhrase` must find.
    fn reference_phrase_ranges(text: &str, phrase: &str) -> Vec<(usize, usize)> {
        let fold = |text: &str| {
            let mut out = String::new();
            text.chars().for_each(|ch| push_folded(&mut out, ch));
            out
        };
        let phrase = fold(phrase);
        let mut ranges = Vec::new();
        let mut resume = 0;
        for (start, _) in text.char_indices() {
            if start < resume || !is_word_start(text, start) {
                continue;
            }
            let ends = text[start..]
                .char_indices()
                .map(|(at, ch)| start + at + ch.len_utf8());
            let end = ends
                .take(phrase.chars().count() * 3 + 3)
                .find(|&end| fold(&text[start..end]).starts_with(&phrase));
            if let Some(end) = end {
                ranges.push((start, end));
                resume = end;
            }
        }
        ranges
    }

    #[test]
    fn folded_phrases_match_folding_the_whole_text() {
        const PIECES: &[&str] = &[
            "a", "A", "s", "S", "ss", "SS", "ß", "ẞ", "ſ", "ﬆ", "t", "T", "İ", "i", "I", "\u{307}",
            "j", "ǰ", "K", "k", "é", "É", "п", "П", "в", "В", "ᲀ", "σ", "ς", "Σ", "θ", "ϴ", "ϑ",
            "ΐ", "_", "-", " ", " ", ".", "测", "测试", "ǅ", "ǆ", "1", "Ꮳ", "ꮳ", "𐐀", "𐐨", "🎉",
        ];
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let mut found = 0;
        for _ in 0..20_000 {
            let pieces: String = (0..30).map(|_| PIECES[next(PIECES.len())]).collect();
            let text = nfc(&pieces).into_owned();
            // One to four chars of the text in some case, or another piece.
            let phrase: String = text.chars().skip(next(30)).take(1 + next(4)).collect();
            let phrase = match next(4) {
                0 => phrase.to_uppercase(),
                1 => phrase.to_lowercase(),
                2 => phrase + PIECES[next(PIECES.len())],
                _ => phrase,
            };
            let phrase = nfc(&phrase).into_owned();
            if phrase.is_empty() {
                continue;
            }
            let ranges = FoldedPhrase::new(&phrase).match_ranges(&text, false);
            assert_eq!(
                ranges,
                reference_phrase_ranges(&text, &phrase),
                "{text:?} {phrase:?}"
            );
            assert_eq!(
                FoldedPhrase::new(&phrase).match_ranges(&text, true),
                ranges[..ranges.len().min(1)]
            );
            found += ranges.len();
        }
        assert!(found > 3_000, "{found}");
    }

    #[test]
    fn a_phrase_can_start_with_any_char_that_folds_to_its_first() {
        for ch in ('\0'..='\u{10FFFF}').filter(|&ch| ch != '\u{307}') {
            let mut folded = String::new();
            push_folded(&mut folded, ch);
            let first = folded.chars().next().unwrap();
            assert!(
                first == ch || chars_folding_to(first).contains(&ch),
                "{ch:?} folds to {folded:?}"
            );
        }
    }

    #[test]
    fn normalizes_search_separators_and_case() {
        assert_eq!(
            normalize_for_search("HARDENED_RUNTIME/main-worktree"),
            "hardened runtime main worktree"
        );
    }

    #[test]
    fn normalizes_composition_and_case_folding() {
        assert_eq!(
            normalize_for_search("Cafe\u{301} İstanbul STRAẞE ΛΟΓΟΣ"),
            normalize_for_search("café istanbul strasse λογος")
        );
    }

    #[test]
    fn normalized_text_maps_matches_back_to_raw_chars() {
        let raw = "İstanbul ﬁle STRAẞE i\u{307}stanbul ok";
        let text = NormalizedText::new(raw);
        assert_eq!(text.normalized(), normalize_for_search(raw));
        let found = |query: &str| {
            text.query_ranges(query)
                .into_iter()
                .map(|(start, end)| &raw[start..end])
                .collect::<Vec<_>>()
        };
        assert_eq!(found("istanbul"), ["İstanbul", "i\u{307}stanbul"]);
        assert_eq!(found("stanbul"), Vec::<&str>::new());
        assert_eq!(found("fi"), ["ﬁ"]);
        assert_eq!(found("strasse ok"), ["STRAẞE", "ok"]);
        assert_eq!(found("ss"), Vec::<&str>::new());

        let ascii = NormalizedText::new("Foo_bar-BAZ/qux");
        assert_eq!(
            ascii.query_ranges("bar baz qux"),
            [(4, 7), (8, 11), (12, 15)]
        );
    }

    #[test]
    fn raw_ranges_map_every_normalized_range_to_its_raw_chars() {
        let texts = [
            "İstanbul ﬁle STRAẞE i\u{307}stanbul ok",
            "Café_ΛΟΓΟΣ-测试会话/Москва ǰ\u{301} \u{307}x Ꮳherokee",
            "emoji🚀rocket 한국어 naïve—dash “quotes” ǅemal \u{212A}elvin",
        ];
        for raw in texts {
            let text = NormalizedText::new(raw);
            // Each raw char's byte ranges in the normalized and raw text.
            let mut spans = Vec::new();
            let mut normalized = String::new();
            for (raw_at, ch) in raw.char_indices() {
                let at = normalized.len();
                push_normalized(&mut normalized, ch);
                spans.push((at, normalized.len(), raw_at, raw_at + ch.len_utf8()));
            }
            assert_eq!(text.normalized(), normalized);
            let containing = |at: usize| {
                let &(_, _, start, end) = spans
                    .iter()
                    .find(|&&(from, to, _, _)| from <= at && at < to)
                    .unwrap();
                (start, end)
            };
            let boundaries: Vec<usize> = normalized.char_indices().map(|(at, _)| at).collect();
            for (i, &start) in boundaries.iter().enumerate() {
                for &end in boundaries[i + 1..].iter().chain([&normalized.len()]) {
                    let expected = (containing(start).0, containing(end - 1).1);
                    assert_eq!(
                        text.raw_ranges(&[(start, end)]),
                        [expected],
                        "{raw:?} {start}..{end}"
                    );
                }
            }
        }
    }

    #[test]
    fn normalized_form_maps_every_range_like_normalized_text() {
        let texts = [
            "",
            "plain ASCII_text-with/separators",
            "İstanbul ﬁle STRAẞE i\u{307}stanbul ok",
            "Café_ΛΟΓΟΣ-测试会话/Москва ǰ\u{301} \u{307}x Ꮳherokee",
            "emoji🚀rocket 한국어 naïve—dash “quotes” ǅemal \u{212A}elvin",
            "ß\u{307}İ\u{307}\u{307}ﬃ",
        ];
        for raw in texts {
            let text = NormalizedText::new(raw);
            let form = NormalizedForm::new(raw);
            assert_eq!(form.normalized(), text.normalized(), "{raw:?}");
            let normalized = form.normalized();
            let boundaries: Vec<usize> = normalized.char_indices().map(|(at, _)| at).collect();
            for (i, &start) in boundaries.iter().enumerate() {
                for &end in boundaries[i + 1..].iter().chain([&normalized.len()]) {
                    assert_eq!(
                        form.raw_ranges(raw, &[(start, end)]),
                        text.raw_ranges(&[(start, end)]),
                        "{raw:?} {start}..{end}"
                    );
                }
            }
            for query in ["istanbul", "strasse ok", "fi", "москва", "测试", "x", "ss"] {
                assert_eq!(
                    form.query_ranges(raw, query),
                    text.query_ranges(query),
                    "{raw:?} {query}"
                );
            }
        }
        assert!(NormalizedForm::new("plain ascii").shifts.is_empty());
    }

    #[test]
    fn word_matches_follow_word_starts_unless_anywhere() {
        assert_eq!(word_match_ranges("v1.1.1 x", "1.1", false), [(1, 4)]);
        assert_eq!(word_match_ranges("1.1.1 x", "1.1", false), [(0, 3)]);
        assert_eq!(word_match_ranges("aab ab", "ab", false), [(4, 6)]);
        assert_eq!(word_match_ranges("aab ab", "ab", true), [(1, 3), (4, 6)]);
    }

    #[test]
    fn normalizes_cjk_punctuation() {
        assert_eq!(
            normalize_for_search("SIGTERM\u{FF0C}\u{5C5E}\u{4E8E}"),
            "sigterm \u{5C5E}\u{4E8E}"
        );
    }

    #[test]
    fn prefix_match_respects_word_start() {
        assert!(contains_prefix_match("redaction plan", "red"));
        assert!(!contains_prefix_match("fired plan", "red"));
        assert!(contains_prefix_match("bump to v1.1.1", "1.1"));
        assert!(!is_word_start("i\u{307}stanbul", 3));
        assert!(!is_word_start("\u{FB01}\u{307}x", 5));
        assert!(is_word_start("x\u{307}stanbul", 3));
        assert!(is_word_start("i\u{307}2", 3));
    }

    #[test]
    fn letter_digit_transitions_start_words() {
        for (text, word) in [
            ("v1.2.3", "1.2.3"),
            ("h264", "264"),
            ("utf8", "8"),
            ("2v", "v"),
            ("x²", "²"),
            ("测试2", "2"),
            ("Ⅻa", "a"),
            ("ü1", "1"),
        ] {
            assert!(contains_prefix_match(text, word), "{word:?} in {text:?}");
        }
        for (text, word) in [
            ("AppConfig", "Config"),
            ("appconfig", "onfig"),
            ("h264", "64"),
            ("utf8", "tf8"),
            ("1080p", "80p"),
            ("ab_c", "b_c"),
        ] {
            assert!(!contains_prefix_match(text, word), "{word:?} in {text:?}");
        }
        assert!(starts_word('a', Some('1')));
        assert!(starts_word('1', Some('a')));
        assert!(!starts_word('a', Some('b')));
        assert!(!starts_word('1', Some('2')));
        assert!(!starts_word('a', Some('.')));
        assert!(!starts_word('1', None));
        assert!(starts_word('.', Some('a')));
        assert!(starts_word('.', None));
    }

    #[test]
    fn starts_word_ascii_path_matches_the_unicode_rule() {
        let unicode = |prev: char, next: Option<char>| {
            !prev.is_alphanumeric()
                || next.is_some_and(|n| n.is_alphanumeric() && prev.is_numeric() != n.is_numeric())
        };
        for prev in (0..128u8).map(char::from) {
            for next in (0..128u8).map(|b| Some(char::from(b))).chain([None]) {
                assert_eq!(
                    starts_word(prev, next),
                    unicode(prev, next),
                    "{prev:?} {next:?}"
                );
            }
        }
    }
}
