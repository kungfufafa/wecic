use std::sync::LazyLock;

use chrono::{Datelike, FixedOffset, NaiveDate, Utc};
use regex::Regex;

use super::common::{normalize, re};

pub(crate) fn today_wib() -> NaiveDate {
    Utc::now()
        .with_timezone(&FixedOffset::east_opt(7 * 3600).expect("valid WIB offset"))
        .date_naive()
}

const MONTHS: [&str; 12] = [
    "januari january jan",
    "februari pebruari february feb peb",
    "maret march mar",
    "april apr",
    "mei may",
    "juni june jun",
    "juli july jul",
    "agustus august agus agu agt ags aug",
    "september sept sep",
    "oktober october okt oct",
    "november nopember nov nop",
    "desember december des dec",
];
const SEPARATOR: &str = r"(?:s\.?\s?d\.?|s/d|sampai(?:\s+dengan)?|hingga|[-–—~])";
const FILLER: &str = r"(?:(?:hari|tanggal|tgl\.?|senin|selasa|rabu|kamis|jumat|jum'at|jum’at|sabtu|minggu|ahad)\s*,?\s*)*";
static MONTH_PATTERN: LazyLock<String> = LazyLock::new(|| {
    let mut names: Vec<_> = MONTHS.iter().flat_map(|month| month.split(' ')).collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    names.join("|")
});
static COMPLETE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)(?:(?<td>[0-9]{{1,2}})(?:\s+|\s*[-/]\s*)(?<tm>{})\.?(?:,?\s+|\s*[-/]\s*)(?<ty>[0-9]{{4}})|(?<nd>[0-9]{{1,2}})(?<s1>[-/.])(?<nm>[0-9]{{1,2}})(?<s2>[-/.])(?<ny>[0-9]{{4}})|(?<iy>[0-9]{{4}})-(?<im>[0-9]{{1,2}})-(?<id>[0-9]{{1,2}}))",
        *MONTH_PATTERN
    )).expect("valid complete date regex")
});
static PARTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)(?:^|[^\p{{L}}0-9.:,/])(?<day>[0-9]{{1,2}})(?:\s*(?<month>{})\.?)?\s*{SEPARATOR}\s*{FILLER}$",
        *MONTH_PATTERN
    )).expect("valid partial date regex")
});
static GAP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?i)^\s*{SEPARATOR}\s*{FILLER}$")).expect("valid date gap regex")
});

fn month_number(name: &str) -> Option<u32> {
    MONTHS
        .iter()
        .position(|month| {
            month
                .split(' ')
                .any(|alias| name.eq_ignore_ascii_case(alias))
        })
        .map(|index| (index + 1) as u32)
}

fn make_date(year: i32, month: u32, day: u32) -> Option<NaiveDate> {
    (year >= 1900)
        .then(|| NaiveDate::from_ymd_opt(year, month, day))
        .flatten()
}

fn partial_start(prefix: &str, end: NaiveDate) -> Option<NaiveDate> {
    let parts = PARTIAL.captures(prefix)?;
    let day_match = parts.name("day")?;
    let day = day_match.as_str().parse().ok()?;
    let mut year = end.year();
    let mut month = end.month();
    if let Some(name) = parts.name("month") {
        month = month_number(name.as_str())?;
        if (month, day) > (end.month(), end.day()) {
            year -= 1;
        }
    } else {
        if re!(r"(?i)(?:^|[^\p{L}])(?:ke|tahap|no\.?|nomor|poin|langkah|pertemuan|semester|sesi|gelombang|bab|pasal|sks)\s*$")
            .is_match(&prefix[..day_match.start()])
        {
            return None;
        }
        if day > end.day() {
            if month == 1 {
                year -= 1;
                month = 12;
            } else {
                month -= 1;
            }
        }
    }
    make_date(year, month, day)
}

pub(crate) fn date_matches(text: &str) -> Vec<(NaiveDate, Option<NaiveDate>)> {
    let text = normalize(text);
    date_matches_with_offsets(&text)
        .into_iter()
        .map(|(start, end, _)| (start, end))
        .collect()
}

pub(crate) fn date_matches_with_offsets(text: &str) -> Vec<(NaiveDate, Option<NaiveDate>, usize)> {
    let mut tokens = COMPLETE
        .captures_iter(text)
        .filter_map(|parts| {
            let matched = parts.get(0)?;
            if text[..matched.start()].ends_with(|ch: char| ch.is_ascii_digit())
                || text[matched.end()..].starts_with(|ch: char| ch.is_ascii_digit())
            {
                return None;
            }
            let date = if let Some(month) = parts.name("tm") {
                make_date(
                    parts["ty"].parse().ok()?,
                    month_number(month.as_str())?,
                    parts["td"].parse().ok()?,
                )
            } else if parts.name("nd").is_some() && parts["s1"] == parts["s2"] {
                make_date(
                    parts["ny"].parse().ok()?,
                    parts["nm"].parse().ok()?,
                    parts["nd"].parse().ok()?,
                )
            } else if parts.name("iy").is_some() {
                make_date(
                    parts["iy"].parse().ok()?,
                    parts["im"].parse().ok()?,
                    parts["id"].parse().ok()?,
                )
            } else {
                None
            }?;
            Some((matched, date))
        })
        .peekable();
    let mut matches = Vec::new();
    let mut consumed = 0;
    while let Some((token, date)) = tokens.next() {
        if let Some((next, end)) = tokens.peek()
            && GAP.is_match(&text[token.end()..next.start()])
        {
            consumed = next.end();
            matches.push((date, Some(*end), consumed));
            tokens.next();
        } else {
            let start = partial_start(&text[consumed..token.start()], date);
            consumed = token.end();
            matches.push(start.map_or((date, None, consumed), |start| {
                (start, Some(date), consumed)
            }));
        }
    }
    matches
}

pub(crate) fn iso_date(text: &str) -> Option<String> {
    date_matches(text)
        .first()
        .map(|(start, _)| start.to_string())
}
