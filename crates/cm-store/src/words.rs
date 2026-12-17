//! Words: what the full-text index sees, the list of whole words for typo correction, and edit distance.

use std::borrow::Cow;
use std::collections::HashSet;

/// Shortest word that is corrected. Every three-letter word is close to some other word.
const CORRECT_MIN: usize = 4;
/// Longer runs of letters are data and not words.
const WORD_MAX: usize = 40;

/// Scripts that are written without spaces (or, for Hangul, with particles attached to words).
pub fn is_cjk(c: char) -> bool {
    matches!(u32::from(c),
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
        | 0xF900..=0xFAFF | 0xFF66..=0xFF9F | 0x20000..=0x3_134F)
}

/// The text as it is given to the word index (SE-11).
///
/// The tokenizer takes a run of CJK characters for one word. A run is therefore written as its overlapping pairs,
/// followed by its last character alone, so that every single character starts some token.
pub fn indexable(text: &str) -> Cow<'_, str> {
    if text.is_ascii() || !text.chars().any(is_cjk) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len().saturating_mul(2));
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !is_cjk(c) {
            out.push(c);
            continue;
        }
        out.push(' ');
        out.push(c);
        match chars.peek() {
            Some(next) if is_cjk(*next) => out.push(*next),
            _ => out.push(' '),
        }
    }
    Cow::Owned(out)
}

/// Overlapping pairs of a CJK run. A single character gives nothing.
pub fn pairs(run: &str) -> Vec<String> {
    let next = run.chars().skip(1);
    run.chars()
        .zip(next)
        .map(|(a, b)| String::from_iter([a, b]))
        .collect()
}

/// Runs of letters and digits, as the tokenizer splits them, with their byte offsets.
pub fn tokens(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut chars = Classes { text, at: 0 };
    std::iter::from_fn(move || {
        let start = loop {
            let at = chars.at;
            if chars.next()? {
                break at;
            }
        };
        let end = loop {
            let at = chars.at;
            if chars.next() != Some(true) {
                break at;
            }
        };
        Some((start, text.get(start..end)?))
    })
}

/// For each character, whether it is a letter or digit. Most text is ASCII and needs no decoding.
struct Classes<'a> {
    text: &'a str,
    at: usize,
}

impl Iterator for Classes<'_> {
    type Item = bool;

    fn next(&mut self) -> Option<bool> {
        let byte = self.text.as_bytes().get(self.at)?;
        if byte.is_ascii() {
            self.at += 1;
            return Some(byte.is_ascii_alphanumeric());
        }
        let c = self.text.get(self.at..)?.chars().next()?;
        self.at += c.len_utf8();
        Some(c.is_alphanumeric())
    }
}

/// Distinct whole words of `text` in lower case, one per line. Only words that a typo can be corrected to.
pub fn lexicon(text: &str) -> String {
    let mut seen: HashSet<Cow<'_, str>> = HashSet::new();
    let mut out = String::new();
    for (_, token) in tokens(text) {
        if token.len() < CORRECT_MIN - 1 || token.len() > WORD_MAX * 4 || !is_word(token) {
            continue;
        }
        let word = lower(token);
        if !seen.contains(&word) {
            out.push_str(&word);
            out.push('\n');
            seen.insert(word);
        }
    }
    out
}

fn is_word(token: &str) -> bool {
    if token.is_ascii() {
        return token.len() <= WORD_MAX && token.bytes().all(|b| b.is_ascii_alphabetic());
    }
    token.chars().count() <= WORD_MAX && token.chars().all(|c| c.is_alphabetic() && !is_cjk(c))
}

pub fn lower(word: &str) -> Cow<'_, str> {
    let is_lower = |b: u8| b.is_ascii() && !b.is_ascii_uppercase();
    if word.bytes().all(is_lower) {
        Cow::Borrowed(word)
    } else {
        Cow::Owned(word.to_lowercase())
    }
}

/// Finds whole words close to a typed one (SE-3).
pub struct Corrector {
    typed: Vec<char>,
    max: usize,
    /// Words by distance, from one up.
    found: [Vec<String>; 2],
    distance: Distance,
}

impl Corrector {
    /// `None` when `typed` is not a word that can be corrected.
    pub fn new(typed: &str) -> Option<Self> {
        let typed: Vec<char> = typed.to_lowercase().chars().collect();
        let word = typed.len() >= CORRECT_MIN && typed.iter().all(|c| c.is_alphabetic() && !is_cjk(*c));
        word.then(|| Self {
            max: if typed.len() >= 8 { 2 } else { 1 },
            typed,
            found: <[_; 2]>::default(),
            distance: Distance::default(),
        })
    }

    /// Shortest and longest word that can be close enough, in characters.
    pub fn lengths(&self) -> [usize; 2] {
        [self.typed.len() - self.max, self.typed.len() + self.max]
    }

    pub fn offer(&mut self, word: &str) {
        let distance = self.distance.within(&self.typed, word, self.max);
        if let Some(list) = distance.and_then(|d| self.found.get_mut(d.checked_sub(1)?)) {
            list.push(word.to_owned());
        }
    }

    /// Groups of equally close words, the closest first.
    pub fn groups(self) -> impl Iterator<Item = Vec<String>> {
        self.found.into_iter()
    }
}

/// Edit distance where swapping two neighbours is one edit. Keeps its buffers between words.
#[derive(Default)]
struct Distance {
    word: Vec<char>,
    rows: [Vec<usize>; 3],
}

impl Distance {
    fn within(&mut self, typed: &[char], word: &str, max: usize) -> Option<usize> {
        self.word.clear();
        self.word.extend(word.chars());
        if self.word.len().abs_diff(typed.len()) > max {
            return None;
        }
        let [before, above, row] = &mut self.rows;
        above.clear();
        above.extend(0..=typed.len());
        before.clone_from(above);
        let mut last = None;
        for (i, &w) in self.word.iter().enumerate() {
            row.clear();
            row.push(i + 1);
            let mut left = i + 1;
            let mut best = left;
            let mut last_typed = None;
            let diagonal = above.iter().zip(above.iter().skip(1));
            let swapped = std::iter::once(&usize::MAX).chain(before.iter());
            for ((&t, (&diag, &up)), &swap) in typed.iter().zip(diagonal).zip(swapped) {
                let mut cost = (diag + usize::from(t != w)).min(up + 1).min(left + 1);
                if last == Some(t) && last_typed == Some(w) {
                    cost = cost.min(swap.saturating_add(1));
                }
                row.push(cost);
                best = best.min(cost);
                left = cost;
                last_typed = Some(t);
            }
            if best > max {
                return None;
            }
            last = Some(w);
            std::mem::swap(before, above);
            std::mem::swap(above, row);
        }
        above.last().copied().filter(|d| *d <= max)
    }
}

/// Lower case without the accents that the index also drops. Enough to find a match again in a snippet.
pub fn fold(word: &str, out: &mut String) {
    out.clear();
    for c in word.chars().flat_map(char::to_lowercase) {
        out.push(match c {
            '\u{e0}'..='\u{e5}' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
            'ď' => 'd',
            '\u{e8}'..='\u{eb}' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
            '\u{ec}'..='\u{ef}' | 'ĩ' | 'ī' | 'ĭ' | 'į' => 'i',
            'ĺ' | 'ļ' | 'ľ' => 'l',
            'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
            '\u{f2}'..='\u{f6}' | 'ō' | 'ŏ' | 'ő' => 'o',
            'ŕ' | 'ŗ' | 'ř' => 'r',
            'ś' | 'ŝ' | 'ş' | 'š' => 's',
            'ţ' | 'ť' => 't',
            '\u{f9}'..='\u{fc}' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
            'ý' | 'ÿ' => 'y',
            'ź' | 'ż' | 'ž' => 'z',
            c => c,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn distance(a: &str, b: &str) -> usize {
        let typed: Vec<char> = a.chars().collect();
        Distance::default().within(&typed, b, 99).unwrap()
    }

    #[test]
    fn edit_distance_counts_a_swap_as_one() {
        for (a, b, want) in [
            ("test", "test", 0),
            ("tets", "test", 1),
            ("tst", "test", 1),
            ("authentiction", "authentication", 1),
            ("kitten", "sitting", 3),
            ("ab", "", 2),
            ("größe", "grösse", 2),
        ] {
            assert_eq!(distance(a, b), want, "{a} {b}");
            assert_eq!(distance(b, a), want, "{b} {a}");
        }
    }

    #[test]
    fn tokens_are_runs_of_letters_and_digits() {
        let found: Vec<_> = tokens("  a1_größe, 用户\u{2014}x").collect();
        assert_eq!(found, [(2, "a1"), (5, "größe"), (14, "用户"), (23, "x")]);
        assert_eq!(tokens("\u{2026} !").count(), 0);
    }

    #[test]
    fn cjk_runs_become_pairs() {
        assert_eq!(indexable("plain é"), "plain é");
        let words: Vec<_> = indexable("a用户认证b 字")
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        assert_eq!(words, ["a", "用户", "户认", "认证", "证", "b", "字"]);
        assert_eq!(pairs("认证库"), ["认证", "证库"]);
    }

    #[test]
    fn the_word_list_has_each_word_once_and_no_data() {
        assert_eq!(
            lexicon("Auth_token auth 0xdeadbeef a1b2 Größe 用户"),
            "auth\ntoken\ngröße\n"
        );
    }
}
