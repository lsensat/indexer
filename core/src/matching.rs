#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Rank(u8, usize, usize);

pub fn score(query: &str, name: &str, fuzzy: bool) -> Option<Rank> {
    let name = fold(name);
    let query = fold(query);
    let query = query.trim();
    let extra = name.chars().count().saturating_sub(query.chars().count());
    if query.contains('*') {
        return query
            .split_whitespace()
            .all(|term| {
                if term.contains('*') {
                    glob(term, &name)
                } else {
                    name.contains(term)
                }
            })
            .then_some(Rank(1, 0, extra));
    }
    if name == query {
        return Some(Rank(0, 0, 0));
    }
    if name.starts_with(query) {
        return Some(Rank(1, 0, extra));
    }
    if let Some(index) = name.find(query) {
        let at_word_start = name[..index]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_alphanumeric());
        return Some(Rank(if at_word_start { 2 } else { 3 }, index, extra));
    }
    if query.split_whitespace().count() > 1
        && let Some(offset) = query
            .split_whitespace()
            .try_fold(0, |sum, word| name.find(word).map(|offset| sum + offset))
    {
        return Some(Rank(4, offset, extra));
    }
    if fuzzy && query.chars().count() >= 2 && !query.chars().any(char::is_whitespace) {
        let mut characters = name.char_indices();
        let mut start = None;
        let mut end = 0;
        for token in query.chars() {
            let (position, _) = characters.find(|&(_, character)| character == token)?;
            start.get_or_insert(position);
            end = position;
        }
        return Some(Rank(5, end - start.unwrap_or(end), extra));
    }
    None
}

pub fn glob(pattern: &str, name: &str) -> bool {
    let Some((head, rest)) = pattern.split_once('*') else {
        return pattern == name;
    };
    let Some(name) = name.strip_prefix(head) else {
        return false;
    };
    let (middle, tail) = rest.rsplit_once('*').unwrap_or(("", rest));
    let Some(mut name) = name.strip_suffix(tail) else {
        return false;
    };
    for part in middle.split('*') {
        let Some(index) = name.find(part) else {
            return false;
        };
        name = &name[index + part.len()..];
    }
    true
}
/// Lowercases and removes accents, so that "Resume" finds "Résumé".
#[cfg(windows)]
pub fn fold(text: &str) -> String {
    use windows::Win32::Globalization::{
        C3_DIACRITIC, C3_NONSPACING, CT_CTYPE3, GetStringTypeW, NormalizationD, NormalizeString,
    };
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let source: Vec<_> = text.encode_utf16().collect();
    let size = unsafe { NormalizeString(NormalizationD, &source, None) };
    if size <= 0 {
        return text.to_lowercase();
    }
    let mut decomposed = vec![0; size as usize];
    let count = unsafe { NormalizeString(NormalizationD, &source, Some(&mut decomposed)) };
    if count <= 0 {
        return text.to_lowercase();
    }
    decomposed.truncate(count as usize);
    let mut types = vec![0; decomposed.len()];
    if unsafe { GetStringTypeW(CT_CTYPE3, &decomposed, types.as_mut_ptr()) }.is_err() {
        return text.to_lowercase();
    }
    let stripped: Vec<_> = decomposed
        .into_iter()
        .zip(types)
        .filter_map(|(unit, kind)| {
            let accent = C3_DIACRITIC | C3_NONSPACING;
            // Windows classifies some base letters as diacritics too.
            let base_letter = char::from_u32(u32::from(unit)).is_some_and(|ch| {
                ch.is_alphabetic() && !(0x0300..=0x036f).contains(&u32::from(ch))
            });
            (u32::from(kind) & accent != accent || base_letter).then_some(unit)
        })
        .collect();
    String::from_utf16_lossy(&stripped).to_lowercase()
}

/// Lowercases and removes accents, so that "Resume" finds "Résumé".
#[cfg(not(windows))]
pub fn fold(text: &str) -> String {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.nfd()
        .filter(|&character| !is_combining_mark(character))
        .collect::<String>()
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accent_folding_handles_combining_marks_and_different_letters() {
        assert_eq!(fold("Í i\u{301} Ä ä Ñ Ç Ø"), "i i a a n c ø");
        assert_eq!(
            score("Résumé", "Resume.pdf", false),
            score("resume", "Re\u{301}sume\u{301}.pdf", false)
        );
        assert!(score("*nunez*.pdf", "Envío-Núñez.pdf", false).is_some());
    }
    #[test]
    fn wildcard_matches_extensions_and_keeps_literal_segments_ordered() {
        assert!(score("*.pdf", "Informe.PDF", false).is_some());
        assert!(score("**.exe", "Indexer.exe", false).is_some());
        assert!(score("*", "README", false).is_some());
        assert!(score("draft *final*.pdf", "draft-2026-final-v2.pdf", false).is_some());
        assert!(score("*.pdf", "foo.pdf.exe", false).is_none());
        assert!(!glob("a*b*c", "acb"));
    }
}
