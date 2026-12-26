use windows::Win32::{
    Foundation::SYSTEMTIME,
    System::{
        SystemInformation::GetLocalTime,
        Variant::{SystemTimeToVariantTime, VariantTimeToSystemTime},
    },
};

pub const MAIL_ALIAS: &str = "@m";
pub const MAIL_LONG_ALIAS: &str = "@mail";

pub fn scoped_text(input: &str) -> Option<&str> {
    let end = input.find(char::is_whitespace).unwrap_or(input.len());
    let (token, rest) = input.split_at(end);
    [MAIL_ALIAS, MAIL_LONG_ALIAS, "@o", "@outlook"]
        .iter()
        .any(|alias| token.eq_ignore_ascii_case(alias))
        .then(|| rest.trim())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(i32)]
pub enum Field {
    #[default]
    Anywhere,
    Subject,
    Sender,
    Body,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Received {
    #[default]
    Anytime,
    Today,
    LastWeek,
    LastMonth,
    OnDay(CalendarDate),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarDate {
    year: u16,
    month: u16,
    day: u16,
}

impl CalendarDate {
    fn parse(text: &str) -> Option<Self> {
        let (year, rest) = text.split_once('-')?;
        let (month, day) = rest.split_once('-')?;
        if (year.len(), month.len(), day.len()) != (4, 2, 2)
            || !year
                .bytes()
                .chain(month.bytes())
                .chain(day.bytes())
                .all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        let date = Self {
            year: year.parse().ok()?,
            month: month.parse().ok()?,
            day: day.parse().ok()?,
        };
        (date.year >= 1900).then_some(date)?.serial().map(|_| date)
    }

    fn serial(self) -> Option<f64> {
        let time = SYSTEMTIME {
            wYear: self.year,
            wMonth: self.month,
            wDay: self.day,
            ..Default::default()
        };
        let mut serial = 0.0;
        let mut round_trip = SYSTEMTIME::default();
        if unsafe { SystemTimeToVariantTime(&time, &mut serial) } == 0
            || unsafe { VariantTimeToSystemTime(serial, &mut round_trip) } == 0
            || (round_trip.wYear, round_trip.wMonth, round_trip.wDay)
                != (self.year, self.month, self.day)
        {
            return None;
        }
        Some(serial)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Attachments {
    #[default]
    Either,
    With,
    Without,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Filters {
    pub field: Field,
    pub received: Received,
    pub attachments: Attachments,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchMode {
    #[default]
    AllWords,
    ExactPhrase,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub match_mode: MatchMode,
    pub text: String,
    pub filters: Filters,
    pub field_filters: Vec<FieldFilter>,
    pub invalid_date: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetadataField {
    Sender,
    Recipient,
    Cc,
    Subject,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldFilter {
    field: MetadataField,
    value: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Prefix {
    Metadata(MetadataField),
    Date,
}

#[derive(Default)]
pub struct MetadataTerms {
    pub sender: Vec<SearchTerm>,
    pub recipient: Vec<SearchTerm>,
    pub cc: Vec<SearchTerm>,
    pub subject: Vec<SearchTerm>,
}

impl MetadataTerms {
    pub fn matches(&self, subject: &str, sender: &str, recipient: &str, cc: &str) -> bool {
        metadata_matches(&self.subject, Field::Subject, subject, "")
            && metadata_matches(&self.sender, Field::Sender, "", sender)
            && metadata_matches(&self.recipient, Field::Subject, recipient, "")
            && metadata_matches(&self.cc, Field::Subject, cc, "")
    }

    pub fn has_filters(&self) -> bool {
        !self.sender.is_empty() || self.has_recipient_filters() || !self.subject.is_empty()
    }

    pub fn has_recipient_filters(&self) -> bool {
        !self.recipient.is_empty() || !self.cc.is_empty()
    }
}

pub struct SearchTerm {
    pub text: String,
    pub quoted: bool,
}

impl SearchTerm {
    fn matches(&self, field: &str) -> bool {
        if !self.quoted {
            return field.contains(&self.text);
        }
        let starts_word = self.text.starts_with(char::is_alphanumeric);
        let ends_word = self.text.ends_with(char::is_alphanumeric);
        field.match_indices(&self.text).any(|(start, phrase)| {
            (!starts_word || !field[..start].ends_with(char::is_alphanumeric))
                && (!ends_word || !field[start + phrase.len()..].starts_with(char::is_alphanumeric))
        })
    }
}

pub fn metadata_matches(terms: &[SearchTerm], field: Field, subject: &str, sender: &str) -> bool {
    match field {
        Field::Subject => matches_across_fields(terms, &[subject]),
        Field::Sender => matches_across_fields(terms, &[sender]),
        _ => matches_across_fields(terms, &[subject, sender]),
    }
}

pub fn matches_across_fields(terms: &[SearchTerm], fields: &[&str]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let folded: Vec<_> = fields
        .iter()
        .map(|value| crate::matching::fold(value))
        .collect();
    terms
        .iter()
        .all(|term| folded.iter().any(|value| term.matches(value)))
}

pub fn metadata_fragment(terms: &[SearchTerm]) -> &str {
    terms
        .iter()
        .map(|term| term.text.as_str())
        .max_by_key(|text| text.len())
        .unwrap_or_default()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Clause {
    Field(Field),
    Received(Received),
    Attachments(Attachments),
}

use Clause::{Attachments as AttachmentClause, Field as FieldClause, Received as DateClause};

const WEEK: Clause = DateClause(Received::LastWeek);
const MONTH: Clause = DateClause(Received::LastMonth);

const PHRASES: &[(&str, Clause)] = &[
    ("in body", FieldClause(Field::Body)),
    ("in the body", FieldClause(Field::Body)),
    ("in subject", FieldClause(Field::Subject)),
    ("in the subject", FieldClause(Field::Subject)),
    ("in sender", FieldClause(Field::Sender)),
    ("in the sender", FieldClause(Field::Sender)),
    ("en el cuerpo", FieldClause(Field::Body)),
    ("en cuerpo", FieldClause(Field::Body)),
    ("en el asunto", FieldClause(Field::Subject)),
    ("en asunto", FieldClause(Field::Subject)),
    ("en el remitente", FieldClause(Field::Sender)),
    ("en remitente", FieldClause(Field::Sender)),
    ("today", DateClause(Received::Today)),
    ("last week", WEEK),
    ("last 7 days", WEEK),
    ("last seven days", WEEK),
    ("in the last 7 days", WEEK),
    ("in the last seven days", WEEK),
    ("over the last 7 days", WEEK),
    ("over the last seven days", WEEK),
    ("in the past 7 days", WEEK),
    ("in the past seven days", WEEK),
    ("over the past 7 days", WEEK),
    ("over the past seven days", WEEK),
    ("past 7 days", WEEK),
    ("past seven days", WEEK),
    ("last 30 days", MONTH),
    ("last thirty days", MONTH),
    ("in the last 30 days", MONTH),
    ("in the last thirty days", MONTH),
    ("over the last 30 days", MONTH),
    ("over the last thirty days", MONTH),
    ("in the past 30 days", MONTH),
    ("in the past thirty days", MONTH),
    ("over the past 30 days", MONTH),
    ("over the past thirty days", MONTH),
    ("past 30 days", MONTH),
    ("past thirty days", MONTH),
    ("hoy", DateClause(Received::Today)),
    ("últimos 7 días", WEEK),
    ("últimos siete días", WEEK),
    ("los últimos 7 días", WEEK),
    ("los últimos siete días", WEEK),
    ("en los últimos 7 días", WEEK),
    ("en los últimos siete días", WEEK),
    ("durante los últimos 7 días", WEEK),
    ("durante los últimos siete días", WEEK),
    ("última semana", WEEK),
    ("la última semana", WEEK),
    ("en la última semana", WEEK),
    ("últimos 30 días", MONTH),
    ("últimos treinta días", MONTH),
    ("los últimos 30 días", MONTH),
    ("los últimos treinta días", MONTH),
    ("en los últimos 30 días", MONTH),
    ("en los últimos treinta días", MONTH),
    ("durante los últimos 30 días", MONTH),
    ("durante los últimos treinta días", MONTH),
    ("último mes", MONTH),
    ("el último mes", MONTH),
    ("en el último mes", MONTH),
    ("with attachments", AttachmentClause(Attachments::With)),
    ("with an attachment", AttachmentClause(Attachments::With)),
    (
        "without attachments",
        AttachmentClause(Attachments::Without),
    ),
    (
        "without an attachment",
        AttachmentClause(Attachments::Without),
    ),
    ("con adjuntos", AttachmentClause(Attachments::With)),
    ("con archivos adjuntos", AttachmentClause(Attachments::With)),
    ("con un adjunto", AttachmentClause(Attachments::With)),
    ("sin adjuntos", AttachmentClause(Attachments::Without)),
    (
        "sin archivos adjuntos",
        AttachmentClause(Attachments::Without),
    ),
    ("sin un adjunto", AttachmentClause(Attachments::Without)),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub start: usize,
    pub phrase: &'static str,
}

const PREFIXES: &[(&str, Prefix)] = &[
    ("from:", Prefix::Metadata(MetadataField::Sender)),
    ("sender:", Prefix::Metadata(MetadataField::Sender)),
    ("remitente:", Prefix::Metadata(MetadataField::Sender)),
    ("to:", Prefix::Metadata(MetadataField::Recipient)),
    ("para:", Prefix::Metadata(MetadataField::Recipient)),
    ("cc:", Prefix::Metadata(MetadataField::Cc)),
    ("subject:", Prefix::Metadata(MetadataField::Subject)),
    ("asunto:", Prefix::Metadata(MetadataField::Subject)),
    ("date:", Prefix::Date),
    ("fecha:", Prefix::Date),
];

#[derive(Clone, Copy)]
enum Completion {
    Prefix(Prefix),
    Phrase(Clause),
}

use Completion::{Phrase, Prefix as FieldPrefix};

const SUGGESTIONS: &[(&str, Completion)] = &[
    (
        "from:",
        FieldPrefix(Prefix::Metadata(MetadataField::Sender)),
    ),
    (
        "to:",
        FieldPrefix(Prefix::Metadata(MetadataField::Recipient)),
    ),
    ("cc:", FieldPrefix(Prefix::Metadata(MetadataField::Cc))),
    (
        "subject:",
        FieldPrefix(Prefix::Metadata(MetadataField::Subject)),
    ),
    ("date:", FieldPrefix(Prefix::Date)),
    ("in body", Phrase(FieldClause(Field::Body))),
    ("in subject", Phrase(FieldClause(Field::Subject))),
    ("in sender", Phrase(FieldClause(Field::Sender))),
    ("today", Phrase(DateClause(Received::Today))),
    ("past 7 days", Phrase(WEEK)),
    ("past 30 days", Phrase(MONTH)),
    (
        "with attachments",
        Phrase(AttachmentClause(Attachments::With)),
    ),
    (
        "without attachments",
        Phrase(AttachmentClause(Attachments::Without)),
    ),
];

impl Completion {
    fn available(self, query: &Query, pending: Option<Prefix>) -> bool {
        match self {
            FieldPrefix(Prefix::Metadata(field)) => {
                pending != Some(Prefix::Metadata(field))
                    && !query
                        .field_filters
                        .iter()
                        .any(|filter| filter.field == field)
            }
            FieldPrefix(Prefix::Date) | Phrase(DateClause(_)) => {
                query.filters.received == Received::Anytime && pending != Some(Prefix::Date)
            }
            Phrase(FieldClause(_)) => query.filters.field == Field::Anywhere,
            Phrase(AttachmentClause(_)) => query.filters.attachments == Attachments::Either,
        }
    }

    fn best_match(self, preferred: &'static str, fragment: &str) -> Option<(u8, &'static str)> {
        let prefixes = PREFIXES.iter().filter_map(|&(alias, prefix)| {
            matches!(self, FieldPrefix(kind) if kind == prefix).then_some(alias)
        });
        let phrases = PHRASES.iter().filter_map(|&(alias, clause)| {
            matches!(self, Phrase(kind) if kind == clause).then_some(alias)
        });
        std::iter::once(preferred)
            .chain(prefixes)
            .chain(phrases)
            .filter_map(|alias| {
                let folded = crate::matching::fold(alias);
                let rank = if folded.starts_with(fragment) {
                    0
                } else if folded
                    .match_indices(' ')
                    .any(|(word, _)| folded[word + 1..].starts_with(fragment))
                {
                    1
                } else if folded.contains(fragment) {
                    2
                } else {
                    return None;
                };
                Some((rank, alias))
            })
            .min_by_key(|&(rank, _)| rank)
    }
}

pub fn suggest(input: &str) -> Vec<Suggestion> {
    let tail = clauses(input).last().unwrap_or("").trim_start();
    if unclosed_quote(tail) {
        return Vec::new();
    }

    let query = Query::parse(input);
    let pending = field_prefixes(tail).last().map(|(_, kind, _)| kind);
    let available = || {
        SUGGESTIONS
            .iter()
            .copied()
            .filter(|&(_, kind)| kind.available(&query, pending))
    };

    // Text after a field prefix is its value. A comma starts a new filter.
    if pending.is_none() {
        let offset = input.len() - tail.len();
        let mut at_boundary = true;
        let mut quoted = false;
        for (index, ch) in tail.char_indices() {
            let starts_word = std::mem::replace(&mut at_boundary, ch.is_whitespace());
            if ch == '"' {
                quoted = !quoted;
            }
            if quoted || !starts_word || ch.is_whitespace() || ch == '"' {
                continue;
            }

            let fragment = crate::matching::fold(
                &tail[index..]
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            if index != 0 && fragment == "in" {
                continue;
            }

            // A completed filter stays in the query, even if its wording also
            // matches another suggestion.
            if PHRASES
                .iter()
                .any(|&(alias, _)| remove_suffix(&tail[index..], alias) == Some(""))
            {
                break;
            }

            let start = offset + index;
            let preceding = Query::parse(&input[..start]);
            let mut matches: Vec<_> = available()
                .filter(|&(_, kind)| kind.available(&preceding, None))
                .filter_map(|(label, kind)| kind.best_match(label, &fragment))
                .map(|(rank, phrase)| (rank, Suggestion { start, phrase }))
                .collect();
            if !matches.is_empty() {
                matches.sort_by_key(|&(rank, _)| rank);
                return matches.into_iter().map(|(_, item)| item).collect();
            }
        }
    }

    available()
        .map(|(phrase, _)| Suggestion {
            start: input.len(),
            phrase,
        })
        .collect()
}

fn clauses(input: &str) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    input.split(move |ch| {
        if ch == '"' {
            quoted = !quoted;
        }
        ch == ',' && !quoted
    })
}

fn unclosed_quote(text: &str) -> bool {
    text.bytes().filter(|&byte| byte == b'"').count() % 2 != 0
}

fn field_prefixes(segment: &str) -> impl Iterator<Item = (usize, Prefix, usize)> {
    let mut quoted = false;
    let mut boundary = true;
    segment.char_indices().filter_map(move |(index, ch)| {
        let starts_name = std::mem::replace(&mut boundary, ch.is_whitespace());
        if ch == '"' {
            quoted = !quoted;
        }
        if quoted || !starts_name || !ch.is_ascii_alphabetic() {
            return None;
        }
        let tail = &segment[index..];
        let name = tail.split(|ch: char| !ch.is_ascii_alphabetic()).next()?;
        if !tail[name.len()..].starts_with(':') {
            return None;
        }
        let end = name.len() + 1;
        PREFIXES
            .iter()
            .copied()
            .find(|&(alias, _)| alias.eq_ignore_ascii_case(&tail[..end]))
            .map(|(_, field)| (index, field, index + end))
    })
}

fn split_field_filters<'a>(segment: &'a str, query: &mut Query) -> &'a str {
    let mut prefix = segment;
    let mut pending = None;
    for (index, field, end) in field_prefixes(segment) {
        if let Some((field, start)) = pending {
            apply_prefix(query, field, &segment[start..index]);
        } else {
            prefix = segment[..index].trim_end();
        }
        pending = Some((field, end));
    }
    if let Some((field, start)) = pending {
        apply_prefix(query, field, &segment[start..]);
    }
    prefix
}

fn apply_prefix(query: &mut Query, prefix: Prefix, value: &str) {
    let value = value.trim();
    match prefix {
        Prefix::Metadata(field) => {
            let value = peel_filters(value, &mut query.filters, true);
            if !value.is_empty() {
                query.field_filters.push(FieldFilter {
                    field,
                    value: value.to_owned(),
                });
            }
        }
        Prefix::Date => {
            let value = peel_filters(value, &mut query.filters, true);
            let value = value
                .strip_prefix('"')
                .and_then(|text| text.strip_suffix('"'))
                .unwrap_or(value);
            let date = CalendarDate::parse(value).map(Received::OnDay).or_else(|| {
                PHRASES.iter().find_map(|&(phrase, clause)| {
                    if let DateClause(received) = clause
                        && remove_suffix(value, phrase) == Some("")
                    {
                        Some(received)
                    } else {
                        None
                    }
                })
            });
            if let Some(date) = date {
                query.filters.received = date;
            } else {
                query.invalid_date = true;
            }
        }
    }
}

fn peel_filters<'a>(mut text: &'a str, filters: &mut Filters, keep_value: bool) -> &'a str {
    while !unclosed_quote(text)
        && let Some((rest, clause)) = PHRASES
            .iter()
            .filter_map(|&(phrase, clause)| remove_suffix(text, phrase).map(|rest| (rest, clause)))
            .min_by_key(|(rest, _)| rest.len())
        && (!keep_value || !rest.is_empty())
    {
        match clause {
            FieldClause(field) => filters.field = field,
            DateClause(received) => filters.received = received,
            AttachmentClause(attachments) => filters.attachments = attachments,
        }
        text = rest;
    }
    text
}

fn filter_letter(ch: char) -> char {
    match ch {
        'á' | 'Á' => 'a',
        'é' | 'É' => 'e',
        'í' | 'Í' => 'i',
        'ó' | 'Ó' => 'o',
        'ú' | 'Ú' => 'u',
        _ => ch.to_ascii_lowercase(),
    }
}

impl Query {
    pub fn parse(input: &str) -> Self {
        let mut query = Self::default();
        let mut text = Vec::new();
        for segment in clauses(input) {
            let prefix = split_field_filters(segment.trim(), &mut query);
            let segment = peel_filters(prefix, &mut query.filters, false);
            if !segment.is_empty() {
                text.push(segment);
            }
        }
        query.text = text.join(", ");
        query
    }

    pub fn terms(&self) -> Vec<SearchTerm> {
        if self.text.chars().all(|ch| ch == '*') {
            return Vec::new();
        }
        if self.match_mode == MatchMode::ExactPhrase {
            let phrase = self.text.replace('"', "");
            let text = crate::matching::fold(phrase.trim());
            return (!text.is_empty())
                .then_some(SearchTerm { text, quoted: true })
                .into_iter()
                .collect();
        }
        search_terms(&self.text, true)
    }

    pub fn metadata_terms(&self) -> MetadataTerms {
        let mut terms = MetadataTerms::default();
        for filter in &self.field_filters {
            let field = match filter.field {
                MetadataField::Sender => &mut terms.sender,
                MetadataField::Recipient => &mut terms.recipient,
                MetadataField::Cc => &mut terms.cc,
                MetadataField::Subject => &mut terms.subject,
            };
            field.extend(search_terms(&filter.value, false));
        }
        terms
    }

    pub fn searches_recipients(&self) -> bool {
        self.field_filters
            .iter()
            .any(|filter| matches!(filter.field, MetadataField::Recipient | MetadataField::Cc))
    }

    pub fn format(&self, alias: &str) -> String {
        let mut subject = self.text.clone();
        let field = match self.filters.field {
            Field::Anywhere => None,
            Field::Subject => Some("in subject"),
            Field::Sender => Some("in sender"),
            Field::Body => Some("in body"),
        };
        if let Some(field) = field {
            if !subject.is_empty() {
                subject.push(' ');
            }
            subject.push_str(field);
        }
        let received = match self.filters.received {
            Received::Anytime => None,
            Received::Today => Some("today".to_owned()),
            Received::LastWeek => Some("last week".to_owned()),
            Received::LastMonth => Some("last 30 days".to_owned()),
            Received::OnDay(date) => Some(format!(
                "date: {:04}-{:02}-{:02}",
                date.year, date.month, date.day
            )),
        };
        let attachments = match self.filters.attachments {
            Attachments::Either => None,
            Attachments::With => Some("with attachments"),
            Attachments::Without => Some("without attachments"),
        };
        let mut clauses: Vec<_> = (!subject.is_empty())
            .then_some(subject)
            .into_iter()
            .chain(received)
            .chain(attachments.map(str::to_owned))
            .collect();
        clauses.extend(self.field_filters.iter().map(|filter| {
            let name = match filter.field {
                MetadataField::Sender => "from",
                MetadataField::Recipient => "to",
                MetadataField::Cc => "cc",
                MetadataField::Subject => "subject",
            };
            format!("{name}: {}", filter.value)
        }));
        if clauses.is_empty() {
            alias.to_owned()
        } else {
            format!("{alias} {}", clauses.join(", "))
        }
    }
}

pub(crate) fn search_terms(input: &str, split_words: bool) -> Vec<SearchTerm> {
    let mut terms = Vec::new();
    let has_quotes = input.contains('"');
    for (part, text) in input.split('"').enumerate() {
        let quoted = part % 2 != 0;
        if split_words && !quoted {
            terms.extend(
                text.split(|ch: char| ch.is_whitespace() || ch == ',')
                    .filter(|word| !word.is_empty())
                    .map(|word| SearchTerm {
                        text: crate::matching::fold(word),
                        quoted,
                    }),
            );
        } else {
            let text = if quoted || !has_quotes {
                text.trim()
            } else {
                text.trim_matches(|ch: char| ch.is_whitespace() || ch == ',')
            };
            if !text.is_empty() {
                terms.push(SearchTerm {
                    text: crate::matching::fold(text),
                    quoted,
                });
            }
        }
    }
    terms
}

fn remove_suffix<'a>(mut text: &'a str, phrase: &str) -> Option<&'a str> {
    for expected in phrase.rsplit(' ') {
        let (prefix, word) = text.rsplit_once(char::is_whitespace).unwrap_or(("", text));
        if !word
            .chars()
            .map(filter_letter)
            .eq(expected.chars().map(filter_letter))
        {
            return None;
        }
        text = prefix.trim_end();
    }
    Some(text)
}

impl Received {
    pub fn bounds(self) -> Option<(f64, f64)> {
        if self == Self::Anytime {
            return None;
        }
        let local = unsafe { GetLocalTime() };
        let mut now = 0.0;
        if unsafe { SystemTimeToVariantTime(&local, &mut now) } == 0 {
            return None;
        }
        self.bounds_at(now)
    }

    fn bounds_at(self, now: f64) -> Option<(f64, f64)> {
        let start = match self {
            Self::Anytime => return None,
            Self::Today => now.floor(),
            Self::LastWeek => now - 7.0,
            Self::LastMonth => now - 30.0,
            Self::OnDay(date) => {
                let start = date.serial()?;
                return Some((start, (start + 1.0).next_down()));
            }
        };
        Some((start, now))
    }
}

impl Attachments {
    pub fn required(self) -> Option<bool> {
        match self {
            Self::Either => None,
            Self::With => Some(true),
            Self::Without => Some(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_scope_accepts_current_and_legacy_aliases() {
        for alias in ["@m", "@MAIL", "@o", "@OUTLOOK"] {
            assert_eq!(scoped_text(alias), Some(""));
            let query = format!("{alias}\t cc: María");
            let text = scoped_text(&query).unwrap();
            assert_eq!(text, "cc: María");
            assert!(Query::parse(text).searches_recipients());
        }
        for query in [
            "invoice",
            "@mail.docx",
            "@mail@example.com",
            "@mailbox",
            "invoice @m",
        ] {
            assert_eq!(scoped_text(query), None);
        }
    }

    #[test]
    fn natural_clauses_and_menu_format_share_the_same_filters() {
        let query = Query::parse("ecoembes in body, last week, with attachments");
        assert_eq!(query.text, "ecoembes");
        assert_eq!(
            query.filters,
            Filters {
                field: Field::Body,
                received: Received::LastWeek,
                attachments: Attachments::With,
            }
        );
        assert_eq!(
            query.format("@o"),
            "@o ecoembes in body, last week, with attachments"
        );
        assert_eq!(
            Query::parse("ecoembes IN BODY last 7 days WITH ATTACHMENTS"),
            query
        );
        assert_eq!(
            Query::parse("ecoembes in the body over the past 7 days with attachments"),
            query
        );
        assert_eq!(
            Query::parse("ecoembes IN  THE BODY\twith an attachment in the past 7 days"),
            query
        );
        assert_eq!(
            query.filters.received.bounds_at(46_000.75),
            Some((45_993.75, 46_000.75))
        );
    }

    #[test]
    fn unknown_clauses_stay_literal_and_filters_can_stand_alone() {
        assert_eq!(
            Query::parse("investments in bodywork, finance").text,
            "investments in bodywork, finance"
        );
        assert_eq!(Query::parse("within the body").text, "within the body");
        let filtered = Query::parse("last week, without attachments");
        assert!(filtered.text.is_empty());
        assert_eq!(filtered.filters.attachments, Attachments::Without);
    }

    #[test]
    fn english_and_spanish_filters_can_be_mixed_without_commas() {
        let expected = Query::parse("ecoembes in body, last week, with attachments");
        assert_eq!(
            Query::parse("ecoembes EN EL CUERPO durante los ULTIMOS 7 DIAS with attachments"),
            expected
        );
        assert_eq!(
            Query::parse("ecoembes en el cuerpo, últimos 7 días, con adjuntos"),
            expected
        );
        assert_eq!(
            Query::parse("factura en el asunto hoy sin archivos adjuntos").filters,
            Filters {
                field: Field::Subject,
                received: Received::Today,
                attachments: Attachments::Without,
            }
        );
    }

    #[test]
    fn written_day_counts_match_numeric_filters() {
        let week = Query::parse("ecoembes last 7 days");
        for input in [
            "ecoembes last seven days",
            "ecoembes in the last seven days",
            "ecoembes over the past seven days",
            "ecoembes en los ultimos siete dias",
            "ecoembes en la última semana",
        ] {
            assert_eq!(Query::parse(input), week, "{input}");
        }
        let month = Query::parse("ecoembes last 30 days");
        for input in [
            "ecoembes last thirty days",
            "ecoembes over the last thirty days",
            "ecoembes durante los últimos treinta días",
        ] {
            assert_eq!(Query::parse(input), month, "{input}");
        }
        assert_eq!(
            Query::parse("ecoembes en el cuerpo last seven days con adjuntos"),
            Query::parse("ecoembes in body, last week, with attachments")
        );
        assert_eq!(Query::parse("last seventy days").text, "last seventy days");
    }

    #[test]
    fn mail_words_can_match_in_any_order_and_coexist_with_exact_phrases() {
        let query = Query::parse("ecoembes de ruy en el asunto last week with attachments");
        let matches = |query: &Query, subject| {
            metadata_matches(&query.terms(), query.filters.field, subject, "")
        };
        assert!(matches(&query, "Ruy envió el informe de Ecoémbes"));
        assert!(!matches(&query, "Ruy envió el informe"));
        assert_eq!(query.filters.field, Field::Subject);
        assert_eq!(query.filters.received, Received::LastWeek);
        assert_eq!(query.filters.attachments, Attachments::With);

        let exact = Query {
            match_mode: MatchMode::ExactPhrase,
            ..query
        };
        assert!(!matches(&exact, "Ruy envió el informe de Ecoémbes"));
        assert!(matches(&exact, "RE: Ecoémbes de Ruy"));
        assert_eq!(exact.filters.received, Received::LastWeek);

        let mixed = Query::parse("ruy \"ecoembes de\" en el asunto");
        assert!(matches(&mixed, "Ruy: Ecoembes de abril"));
        assert!(!matches(&mixed, "Ecoembes, informe de Ruy"));
    }

    #[test]
    fn quoted_phrases_keep_commas_and_filter_words_literal() {
        let query = Query::parse("\"ecoembes, last week\" in subject last seven days");
        assert_eq!(query.text, "\"ecoembes, last week\"");
        assert_eq!(query.filters.field, Field::Subject);
        assert_eq!(query.filters.received, Received::LastWeek);
        let terms = query.terms();
        assert!(metadata_matches(
            &terms,
            Field::Subject,
            "RE: Ecoembes, last week",
            ""
        ));
        assert!(!metadata_matches(
            &terms,
            Field::Subject,
            "Ecoembes, last weekends",
            ""
        ));
        assert!(!metadata_matches(
            &terms,
            Field::Subject,
            "Last week: Ecoembes",
            ""
        ));
        assert!(suggest("\"ecoembes, last sev").is_empty());
        assert_eq!(
            suggest("\"ecoembes, review\" last sev")[0].phrase,
            "last seven days"
        );
        assert_eq!(Query::parse("\"last week").filters, Filters::default());
    }

    #[test]
    fn outlook_field_prefixes_combine_with_text_and_date_filters() {
        let query = Query::parse(
            "ecoembes sender: luis to: María subject:\"invoice review\" last seven days",
        );
        assert_eq!(query.text, "ecoembes");
        assert_eq!(query.filters.received, Received::LastWeek);
        let fields = query.metadata_terms();
        assert!(fields.matches("Invoice review", "Luis Fernando", "María; Ana", ""));
        assert!(!fields.matches("Invoice reviewed", "Luis Fernando", "María", ""));
        assert!(!fields.matches("Invoice review", "Ana", "Luis; María", ""));
        assert!(!fields.matches("Invoice review", "Luis", "Ana", ""));
        assert_eq!(Query::parse("sender: luis"), Query::parse("FROM:luis"));
        assert_eq!(
            Query::parse("asunto: invoice, para: María"),
            Query::parse("subject: invoice to: María")
        );
        assert!(Query::parse("\"sender: luis\"").field_filters.is_empty());
        assert_eq!(
            Query::parse("last week from: luis").filters.received,
            Received::LastWeek
        );
        assert_eq!(
            Query::parse("subject: today").metadata_terms().subject[0].text,
            "today"
        );
        assert_eq!(
            Query::parse("subject: today").filters.received,
            Received::Anytime
        );
        assert_eq!(
            Query::parse(query.format("@o").strip_prefix("@o ").unwrap()),
            query
        );
    }

    #[test]
    fn cc_filters_match_only_copied_recipients() {
        let query = Query::parse("to: Ana cc: \"María López\" date: last seven days");
        let fields = query.metadata_terms();
        assert!(query.searches_recipients());
        assert!(fields.has_recipient_filters());
        assert!(fields.matches("", "", "Ana", "Luis; María López"));
        assert!(!fields.matches("", "", "Ana; María López", "Luis"));
        assert!(!fields.matches("", "", "María López", "Ana"));
        assert_eq!(
            Query::parse(query.format("@o").strip_prefix("@o ").unwrap()),
            query
        );
    }

    #[test]
    fn date_prefix_accepts_one_calendar_day_or_a_relative_window() {
        let query = Query::parse("date: 2026-12-10 from: Luis subject: ecoembes with attachments");
        let (start, end) = query.filters.received.bounds().unwrap();
        let next = Query::parse("date: 2026-12-11")
            .filters
            .received
            .bounds()
            .unwrap()
            .0;
        assert_eq!(next - start, 1.0);
        assert_eq!(end.next_up(), next);
        assert!(query.metadata_terms().matches("Ecoembes", "Luis", "", ""));
        assert_eq!(query.filters.attachments, Attachments::With);
        assert_eq!(
            Query::parse(query.format("@o").strip_prefix("@o ").unwrap()),
            query
        );
        assert_eq!(
            Query::parse("fecha: últimos siete días").filters.received,
            Received::LastWeek
        );
        assert_eq!(
            Query::parse("date:last thirty days").filters.received,
            Received::LastMonth
        );
        assert_eq!(
            Query::parse("date: today with attachments")
                .filters
                .received,
            Received::Today
        );
        assert!(Query::parse("date: 2026-02-31").invalid_date);
        assert!(Query::parse("date:").invalid_date);
        assert!(!Query::parse("\"date: 2026-02-31\"").invalid_date);
    }

    #[test]
    fn browsing_shows_thirteen_filters_and_aliases_narrow_the_list() {
        let phrases = |input| {
            suggest(input)
                .into_iter()
                .map(|item| item.phrase)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            phrases(""),
            [
                "from:",
                "to:",
                "cc:",
                "subject:",
                "date:",
                "in body",
                "in subject",
                "in sender",
                "today",
                "past 7 days",
                "past 30 days",
                "with attachments",
                "without attachments"
            ]
        );
        assert_eq!(phrases("past"), ["past 7 days", "past 30 days"]);
        assert_eq!(phrases("adj"), ["con adjuntos", "sin adjuntos"]);
        assert_eq!(phrases("remit"), ["remitente:", "en el remitente"]);
        assert_eq!(
            phrases("ecóembes, ult"),
            ["últimos 7 días", "últimos 30 días"]
        );
        assert_eq!(phrases("sender:").len(), 12);
        assert!(!phrases("sender:").contains(&"from:"));
        assert!(phrases("\"past").is_empty());
    }

    #[test]
    fn completed_filters_leave_only_unused_choices() {
        for input in [
            "today",
            "ecoembes hoy",
            "date: 2026-12-10",
            "fecha: últimos siete días",
        ] {
            let options = suggest(input);
            assert_eq!(options.len(), 9, "{input}");
            assert!(options.iter().all(|item| item.start == input.len()));
            assert!(!options.iter().any(|item| {
                ["date:", "today", "past 7 days", "past 30 days"].contains(&item.phrase)
            }));
        }
        let options: Vec<_> = suggest("ecoembes en el cuerpo, today, with attachments, from: Luis")
            .into_iter()
            .map(|item| item.phrase)
            .collect();
        assert_eq!(options, ["to:", "cc:", "subject:"]);
        let options: Vec<_> = suggest("from: p")
            .into_iter()
            .map(|item| item.phrase)
            .collect();
        assert_eq!(options.len(), 12);
        assert_eq!(options[0], "to:");
        assert_eq!(suggest("\"today\"").len(), 13);
    }

    #[test]
    fn a_suggestion_completes_only_the_unfinished_filter() {
        for (input, expected) in [
            ("ecoembes in the b", "ecoembes in the body"),
            ("José, últ", "José, últimos 7 días"),
            ("ecoembes last sev", "ecoembes last seven days"),
            (
                "ecoembes en los últimos sie",
                "ecoembes en los últimos siete días",
            ),
            ("ecoembes past thir", "ecoembes past thirty days"),
            (
                "José en el asunto, en los ultim",
                "José en el asunto, en los últimos 7 días",
            ),
            (
                "José last week con arch",
                "José last week con archivos adjuntos",
            ),
        ] {
            let suggestion = suggest(input)[0];
            let completed = format!("{}{}", &input[..suggestion.start], suggestion.phrase);
            assert_eq!(completed, expected);
            assert_ne!(Query::parse(&completed).filters, Filters::default());
        }
        for input in [
            "invoice",
            "invoice in",
            "investments in bodywork",
            "José sin adjuntos",
        ] {
            let options = suggest(input);
            assert!(!options.is_empty(), "{input}");
            assert!(
                options.iter().all(|item| item.start == input.len()),
                "{input}"
            );
        }
    }
}
