use chrono::{Datelike, Days, Duration, NaiveDate, NaiveDateTime, Timelike};
use jiff::{
    ZonedDateTime,
    civil::DateTime,
    tz::{Offset, TimeZone},
};
use regex::{Captures, Regex};
use std::sync::LazyLock;

const MONTH: &str = r"jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|jun(?:e)?|jul(?:y)?|aug(?:ust)?|sep(?:t(?:ember)?)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?";

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("valid PHP date pattern")
}

fn capture<'a>(parts: &Captures<'a>, name: &str) -> Option<&'a str> {
    Some(parts.name(name)?.as_str())
}

fn number<T: std::str::FromStr>(parts: &Captures<'_>, name: &str) -> Option<T> {
    capture(parts, name)?.parse().ok()
}

fn calendar(parts: &Captures<'_>, short_year: bool) -> Option<NaiveDate> {
    let mut year: i32 = number(parts, "y")?;
    if short_year && capture(parts, "y")?.len() < 4 {
        year += match year {
            0..=69 => 2000,
            70..=99 => 1900,
            _ => 0,
        };
    }
    if !(1..=32767).contains(&year) {
        return None;
    }
    if let Some(week) = number::<u64>(parts, "w") {
        let day = number::<u64>(parts, "wd").unwrap_or(1);
        if !(1..=53).contains(&week) || day > 7 {
            return None;
        }
        let jan4 = NaiveDate::from_ymd_opt(year, 1, 4)?;
        return jan4
            .checked_sub_days(Days::new(jan4.weekday().num_days_from_monday().into()))?
            .checked_add_days(Days::new((week - 1) * 7 + day))?
            .pred_opt();
    }
    let month = if let Some(word) = capture(parts, "month") {
        [
            "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
        ]
        .into_iter()
        .position(|name| word[..3].eq_ignore_ascii_case(name))? as u32
            + 1
    } else {
        number(parts, "m").unwrap_or(1)
    };
    NaiveDate::from_ymd_opt(year, month, number(parts, "d").unwrap_or(1))
}

fn absolute(input: &str) -> Option<(NaiveDate, &str)> {
    static FORMATS: LazyLock<Vec<(Regex, bool)>> = LazyLock::new(|| {
        [
            (r"(?i)^(?P<y>[0-9]{4})-?w(?P<w>[0-9]{2})(?:-?(?P<wd>[0-9]))?".into(), false),
            (r"^(?P<y>[0-9]{4})(?P<m>[0-9]{2})(?P<d>[0-9]{2})".into(), false),
            (r"^(?P<y>[0-9]{4})-?(?P<d>[0-9]{3})".into(), false),
            (r"^(?P<y>[+-][0-9]{4,}|[0-9]{1,4})-(?P<m>[0-9]{1,2})-(?P<d>[0-9]{1,2})".into(), true),
            (r"^(?P<y>[0-9]{4})/(?P<m>[0-9]{1,2})/(?P<d>[0-9]{1,2})".into(), false),
            (r"^(?P<m>[0-9]{1,2})/(?P<d>[0-9]{1,2})/(?P<y>[0-9]{1,4})".into(), true),
            (r"^(?P<d>[0-9]{1,2})[.-](?P<m>[0-9]{1,2})[.-](?P<y>[0-9]{4})".into(), false),
            (r"^(?P<y>[0-9]{4})-(?P<m>[0-9]{1,2})".into(), false),
            (format!(r"(?i)^(?P<d>[0-9]{{1,2}})(?:st|nd|rd|th)?[ .-]+(?P<month>{MONTH})[ .,-]+(?P<y>[0-9]{{1,4}})"), true),
            (format!(r"(?i)^(?P<month>{MONTH})\.?[ -]+(?P<d>[0-9]{{1,2}})(?:st|nd|rd|th)?[ .,-]+(?P<y>[0-9]{{1,4}})"), true),
            (format!(r"(?i)^(?P<month>{MONTH})\.?[ -]+(?P<y>[0-9]{{4}})"), false),
        ]
        .into_iter()
        .map(|(format, short_year)| (pattern(&format), short_year))
        .collect()
    });
    FORMATS.iter().find_map(|(format, short_year)| {
        let parts = format.captures(input)?;
        let rest = &input[parts.get(0)?.end()..];
        if rest.starts_with(|c: char| c.is_ascii_digit())
            || (capture(&parts, "d").is_none()
                && capture(&parts, "m").is_some()
                && rest
                    .strip_prefix('-')
                    .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit())))
        {
            return None;
        }
        Some((calendar(&parts, *short_year)?, rest))
    })
}

fn clock(input: &str) -> Option<(Duration, &str)> {
    static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?ix) ^t? (?P<h>[0-9]{1,2}) (?:
            :(?P<m>[0-9]{1,2})(?::(?P<s>[0-9]{1,2})(?:\.(?P<f>[0-9]+))?)?
            | (?P<compact>[0-9]{4}|[0-9]{2})
        )? (?:\s*(?P<ampm>[ap]\.?m\.?))?",
        )
    });
    let parts = CLOCK.captures(input)?;
    let mut hour: i64 = number(&parts, "h")?;
    let mut minute: i64 = number(&parts, "m").unwrap_or(0);
    let mut second: i64 = number(&parts, "s").unwrap_or(0);
    if let Some(digits) = capture(&parts, "compact") {
        minute = digits[..2].parse().ok()?;
        if digits.len() == 4 {
            second = digits[2..].parse().ok()?;
        }
    } else if capture(&parts, "m").is_none()
        && capture(&parts, "ampm").is_none()
        && !input.starts_with(['t', 'T'])
    {
        return None;
    }
    if let Some(ampm) = capture(&parts, "ampm") {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = hour % 12 + if ampm.starts_with(['p', 'P']) { 12 } else { 0 };
    }
    let rest = &input[parts.get(0)?.end()..];
    if hour > 24 || minute > 59 || second > 60 || rest.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let mut micros = 0;
    if let Some(fraction) = capture(&parts, "f") {
        for (index, digit) in fraction.bytes().take(6).enumerate() {
            micros += i64::from(digit - b'0') * 10i64.pow(5 - index as u32);
        }
    }
    Some((
        Duration::seconds(hour * 3600 + minute * 60 + second) + Duration::microseconds(micros),
        rest,
    ))
}

fn zone(input: &str) -> Option<(TimeZone, &str)> {
    static NUMERIC: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r"(?i)^(?:gmt)?(?P<sign>[+-])(?P<n>[0-9]{1,4})(?::(?P<m>[0-9]{2}))?")
    });
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"^[A-Za-z][A-Za-z0-9_+-]*(?:/[A-Za-z0-9_+-]+)*"));
    if let Some(parts) = NUMERIC.captures(input) {
        let digits = capture(&parts, "n")?;
        let (hours, minutes): (i32, i32) = if let Some(minutes) = number(&parts, "m") {
            (digits.parse().ok()?, minutes)
        } else if digits.len() > 2 {
            let (hours, minutes) = digits.split_at(digits.len() - 2);
            (hours.parse().ok()?, minutes.parse().ok()?)
        } else {
            (digits.parse().ok()?, 0)
        };
        if hours > 24 || minutes > 59 {
            return None;
        }
        let sign = if capture(&parts, "sign")? == "-" {
            -1
        } else {
            1
        };
        let offset = Offset::from_seconds(sign * (hours * 3600 + minutes * 60)).ok()?;
        return Some((offset.to_time_zone(), &input[parts.get(0)?.end()..]));
    }
    let name = NAME.find(input)?;
    let lower = name.as_str().to_ascii_lowercase();
    let hours = match lower.as_str() {
        "utc" | "gmt" | "z" => 0,
        "est" | "cdt" => -5,
        "edt" => -4,
        "cst" | "mdt" => -6,
        "mst" | "pdt" => -7,
        "pst" => -8,
        "cet" | "west" => 1,
        "cest" | "eet" => 2,
        "eest" => 3,
        "wib" => 7,
        "jst" | "kst" => 9,
        "aest" => 10,
        "aedt" => 11,
        "t" => -7,
        _ => return Some((TimeZone::get(name.as_str()).ok()?, &input[name.end()..])),
    };
    Some((
        Offset::from_seconds(hours * 3600).ok()?.to_time_zone(),
        &input[name.end()..],
    ))
}

fn weekday(word: &str) -> Option<i64> {
    [
        ("mon", "monday"),
        ("tue", "tuesday"),
        ("wed", "wednesday"),
        ("thu", "thursday"),
        ("fri", "friday"),
        ("sat", "saturday"),
        ("sun", "sunday"),
    ]
    .iter()
    .position(|(short, full)| word.eq_ignore_ascii_case(short) || word.eq_ignore_ascii_case(full))
    .map(|day| day as i64)
}

#[derive(Default)]
struct Relative {
    months: i64,
    seconds: i64,
    weekday: Option<(i64, i64)>,
    month_edge: Option<bool>,
    ago: bool,
}

impl Relative {
    fn read<'a>(&mut self, input: &'a str, time: &mut Option<Duration>) -> Option<&'a str> {
        static WORD: LazyLock<Regex> = LazyLock::new(|| {
            pattern(
                r"(?i)^(now|today|tomorrow|yesterday|noon|midnight|ago|first day of|last day of)\b",
            )
        });
        static WEEKDAY: LazyLock<Regex> = LazyLock::new(|| {
            pattern(r"(?i)^(?:(?P<direction>next|last|this)\s+)?(?P<day>[a-z]+)\b")
        });
        static INTERVAL: LazyLock<Regex> = LazyLock::new(|| {
            pattern(
                r"(?i)^(?P<n>[+-]?\s*[0-9]+|next|last|this)\s*(?P<unit>years?|months?|fortnights?|weeks?|days?|hours?|minutes?|mins?|seconds?|secs?)\b",
            )
        });
        if let Some(word) = WORD.find(input) {
            match word.as_str().to_ascii_lowercase().as_str() {
                "now" => {}
                "ago" => self.ago = true,
                "first day of" => self.month_edge = Some(false),
                "last day of" => self.month_edge = Some(true),
                "noon" => *time = Some(Duration::hours(12)),
                "midnight" | "today" => *time = Some(Duration::zero()),
                day => {
                    *time = Some(Duration::zero());
                    self.seconds =
                        self.seconds
                            .checked_add(if day == "tomorrow" { 86400 } else { -86400 })?;
                }
            }
            return Some(&input[word.end()..]);
        }
        if let Some(parts) = WEEKDAY.captures(input)
            && let Some(day) = weekday(capture(&parts, "day")?)
        {
            let direction = match capture(&parts, "direction")
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("next") => 1,
                Some("last") => -1,
                Some("this") => 2,
                _ => 0,
            };
            self.weekday = Some((day, direction));
            return Some(&input[parts.get(0)?.end()..]);
        }
        let parts = INTERVAL.captures(input)?;
        let amount = match capture(&parts, "n")?.to_ascii_lowercase().as_str() {
            "next" => 1i64,
            "last" => -1,
            "this" => 0,
            n => n.replace(char::is_whitespace, "").parse().ok()?,
        };
        let (target, factor) = match capture(&parts, "unit")?
            .to_ascii_lowercase()
            .trim_end_matches('s')
        {
            "year" => (&mut self.months, 12),
            "month" => (&mut self.months, 1),
            "fortnight" => (&mut self.seconds, 14 * 86400),
            "week" => (&mut self.seconds, 7 * 86400),
            "day" => (&mut self.seconds, 86400),
            "hour" => (&mut self.seconds, 3600),
            "minute" | "min" => (&mut self.seconds, 60),
            _ => (&mut self.seconds, 1),
        };
        *target = target.checked_add(amount.checked_mul(factor)?)?;
        Some(&input[parts.get(0)?.end()..])
    }

    fn apply(self, mut date: NaiveDate, time: Duration) -> Option<NaiveDateTime> {
        let sign = if self.ago { -1 } else { 1 };
        if let Some((weekday, direction)) = self.weekday {
            let current = i64::from(date.weekday().num_days_from_monday());
            let diff = (weekday - current).rem_euclid(7);
            let days = match direction {
                -1 => (weekday - current - 1).rem_euclid(7) - 6,
                1 if diff == 0 => 7,
                2 => weekday - current,
                _ => diff,
            };
            date = date.checked_add_signed(Duration::days(days))?;
        }
        let month = (i64::from(date.year()) * 12 + i64::from(date.month0()))
            .checked_add(self.months.checked_mul(sign)?)?;
        let (year, month) = (
            month.div_euclid(12).try_into().ok()?,
            month.rem_euclid(12) as u32 + 1,
        );
        let first = NaiveDate::from_ymd_opt(year, month, 1)?;
        let date = match self.month_edge {
            Some(false) => first,
            Some(true) => {
                NaiveDate::from_ymd_opt(year + i32::from(month == 12), month % 12 + 1, 1)?
                    .pred_opt()?
            }
            None => first.checked_add_days(Days::new(date.day0().into()))?,
        };
        date.and_hms_opt(0, 0, 0)?
            .checked_add_signed(time)?
            .checked_add_signed(Duration::try_seconds(self.seconds.checked_mul(sign)?)?)
    }
}

fn parse(mut input: &str) -> Option<(NaiveDateTime, Option<TimeZone>)> {
    let (mut date, mut time, mut timezone) = (None, None, None);
    let mut relative = Relative::default();
    loop {
        input = input.trim_start_matches([' ', '\t', '\n', '\r', ',']);
        if input.is_empty() {
            break;
        }
        if let Some(comment) = input.strip_prefix('(') {
            input = &comment[comment.find(')')? + 1..];
        } else if date.is_none()
            && let Some((value, rest)) = absolute(input)
        {
            date = Some(value);
            input = rest;
        } else if time.is_none()
            && let Some((value, rest)) = clock(input)
        {
            time = Some(value);
            input = rest;
        } else if let Some(rest) = relative.read(input, &mut time) {
            input = rest;
        } else if timezone.is_none()
            && let Some((value, rest)) = zone(input)
        {
            timezone = Some(value);
            input = rest;
        } else {
            return None;
        }
    }
    Some((relative.apply(date?, time.unwrap_or_default())?, timezone))
}

pub(super) fn valid(input: &str) -> bool {
    parse(input).is_some()
}

pub(super) fn deadline(input: Option<&str>, default_zone: &TimeZone) -> Option<ZonedDateTime> {
    let (datetime, zone) = parse(input?)?;
    let datetime = DateTime::new(
        datetime.year().try_into().ok()?,
        datetime.month() as i8,
        datetime.day() as i8,
        datetime.hour() as i8,
        datetime.minute() as i8,
        datetime.second() as i8,
        datetime.nanosecond() as i32,
    )
    .ok()?;
    datetime
        .to_zoned_datetime(zone.unwrap_or_else(|| default_zone.clone()))
        .ok()
}
