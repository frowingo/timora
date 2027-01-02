//! The order of the rows of a result after a click on the name of a column.
//!
//! Every pair of keys has the same order in all comparisons. A sort may panic otherwise.

use std::{cmp::Ordering, sync::Arc};

use timora_core::{Row, Value};
use unicode_normalization::UnicodeNormalization as _;

use super::result::{cell, document};

/// How the rows of a result are sorted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sorting {
    pub column: usize,
    pub descending: bool,
}

/// What a value is compared by. Different kinds of values stay apart.
#[derive(Debug, PartialEq, PartialOrd, Eq, Ord)]
enum Key<'a> {
    Bool(bool),
    Number(Number),
    /// Nanoseconds, from a fixed day or from midnight.
    Moment(i128),
    /// Without its accents, and then as it is. Otherwise `ç` would come after `z`.
    Text(Folded<'a>),
    Bytes(&'a [u8]),
    /// Documents and types that only one database has, by what their cells show.
    Shown(String),
}

/// Exact also where a float is not.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Number {
    rough: Rough,
    exact: Digits,
}

#[derive(Debug)]
struct Rough(f64);

impl Ord for Rough {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl PartialOrd for Rough {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Rough {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Rough {}

/// A decimal number as text.
#[derive(Debug, PartialEq, Eq)]
struct Digits {
    negative: bool,
    whole: String,
    fraction: String,
}

impl Digits {
    fn of(text: &str) -> Self {
        let digits = text.trim_start_matches(['+', '-']);
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        Self {
            negative: text.starts_with('-'),
            whole: whole.trim_start_matches('0').to_owned(),
            fraction: fraction.trim_end_matches('0').to_owned(),
        }
    }
}

impl Ord for Digits {
    fn cmp(&self, other: &Self) -> Ordering {
        let length = self.whole.len().cmp(&other.whole.len());
        let larger = length
            .then_with(|| self.whole.cmp(&other.whole))
            .then_with(|| self.fraction.cmp(&other.fraction));
        match (self.negative, other.negative) {
            (false, false) => larger,
            (true, true) => larger.reverse(),
            (negative, _) if negative => Ordering::Less,
            _ => Ordering::Greater,
        }
    }
}

impl PartialOrd for Digits {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Folded<'a>(&'a str);

impl Ord for Folded<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        folded(self.0)
            .cmp(folded(other.0))
            .then_with(|| self.0.cmp(other.0))
    }
}

impl PartialOrd for Folded<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The letters without their case and accents. `ı` has none to take away.
fn folded(text: &str) -> impl Iterator<Item = char> + '_ {
    let letters = text.nfd().flat_map(char::to_lowercase);
    let letters = letters.filter(|c| !unicode_normalization::char::is_combining_mark(*c));
    letters.map(|c| if c == 'ı' { 'i' } else { c })
}

fn number(text: &str) -> Number {
    // Without a sign for zero. What is no number at all comes last.
    let rough = text.parse::<f64>().unwrap_or(f64::NAN);
    Number {
        rough: Rough(rough + 0.),
        exact: Digits::of(text),
    }
}

/// `None` for what has no value, which always comes last.
fn key(value: &Value) -> Option<Key<'_>> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(value) => Key::Bool(*value),
        Value::Int(value) => Key::Number(number(&value.to_string())),
        Value::Float(value) => Key::Number(number(&value.to_string())),
        Value::Decimal(text) => Key::Number(number(text)),
        Value::DateTime(text) => match moment(text) {
            Some(moment) => Key::Moment(moment),
            None => Key::Text(Folded(text)),
        },
        Value::Text(text) | Value::Id(text) => Key::Text(Folded(text)),
        Value::Bytes(bytes) => Key::Bytes(bytes),
        // Only the start is known.
        Value::Cut { start, .. } => return key(start),
        Value::Other { .. } | Value::Array(_) | Value::Document(_) => Key::Shown(cell(value)),
    })
}

/// When a date, a time or both are, such as `2024-12-05 10:11:12.5 -05:30`. Times with
/// different offsets are compared as moments.
fn moment(text: &str) -> Option<i128> {
    const MINUTE: i128 = 60_000_000_000;
    match text {
        "-infinity" => return Some(i128::MIN),
        "infinity" => return Some(i128::MAX),
        _ => {}
    }
    let (text, before_christ) = match text.strip_suffix(" BC") {
        Some(text) => (text, true),
        None => (text, false),
    };
    let has_date = text
        .get(1..)
        .and_then(|rest| rest.find('-'))
        .is_some_and(|dash| text[..=dash].bytes().all(|byte| byte.is_ascii_digit()));
    let (days, rest) = match has_date {
        true => {
            let (date, rest) = text.split_at(text.find([' ', 'T']).unwrap_or(text.len()));
            let mut parts = date.splitn(3, '-').map(|part| part.parse::<i64>().ok());
            let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
            let year = if before_christ { 1 - year } else { year };
            (days(year, month, day)?, rest.trim_start_matches([' ', 'T']))
        }
        false => (0, text),
    };
    let midnight = i128::from(days) * 24 * 60 * MINUTE;
    if rest.is_empty() {
        return has_date.then_some(midnight);
    }
    let (sign, rest) = match rest.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, rest),
    };
    let end = rest.find([' ', '+', '-', 'Z']).unwrap_or(rest.len());
    let (time, offset) = rest.split_at(end);
    let offset = match offset.trim() {
        "" | "Z" => 0,
        offset => {
            let sign = if offset.starts_with('-') { -1 } else { 1 };
            let offset = offset.strip_prefix(['+', '-'])?;
            let mut parts = offset.split(':').map(|part| part.parse::<i128>().ok());
            let (hours, minutes) = (parts.next()??, parts.next().unwrap_or(Some(0))?);
            sign * (hours.checked_mul(60)?.checked_add(minutes)?)
        }
    };
    let (time, fraction) = time.split_once('.').unwrap_or((time, ""));
    let mut parts = time.split(':').map(|part| part.parse::<u32>().ok());
    let (hours, minutes) = (parts.next()??, parts.next()??);
    let seconds = parts.next().unwrap_or(Some(0))?;
    let fraction = match fraction.len() {
        0 => 0,
        digits @ 1..=9 => {
            let digits = u32::try_from(9 - digits).ok()?;
            i128::from(fraction.parse::<u32>().ok()?) * 10_i128.pow(digits)
        }
        _ => return None,
    };
    let minutes = i128::from(hours) * 60 + i128::from(minutes);
    let time = minutes * MINUTE + i128::from(seconds) * (MINUTE / 60) + fraction;
    let offset = offset.checked_mul(MINUTE)?;
    (midnight + sign * time).checked_sub(offset)
}

/// Days since 1970 in the Gregorian calendar.
fn days(year: i64, month: i64, day: i64) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || year.abs() > 1_000_000 {
        return None;
    }
    // A year that begins in March has its leap day at the end.
    let year = if month <= 2 { year - 1 } else { year };
    let (century, rest) = (year.div_euclid(400), year.rem_euclid(400));
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    Some(century * 146_097 + rest * 365 + rest / 4 - rest / 100 + of_year - 719_468)
}

/// Which row comes at each place. Rows with the same value stay as the query had them.
///
/// `places` says where each document has the field, for a result of documents.
pub fn order(rows: &[Arc<Row>], places: Option<&[Option<usize>]>, sorting: Sorting) -> Vec<usize> {
    let keys = rows.iter().enumerate().map(|(index, row)| {
        let value = match places {
            None => row.get(sorting.column),
            Some(places) => {
                let place = places.get(index).copied().flatten();
                place.and_then(|place| Some(&document(row)?.fields.get(place)?.1))
            }
        };
        (index, value.and_then(key))
    });
    let mut keys: Vec<_> = keys.collect();
    keys.sort_by(|(_, one), (_, other)| match (one, other) {
        (Some(one), Some(other)) if sorting.descending => other.cmp(one),
        (Some(one), Some(other)) => one.cmp(other),
        (one, other) => one.is_none().cmp(&other.is_none()),
    });
    keys.into_iter().map(|(index, _)| index).collect()
}

#[cfg(test)]
mod tests {
    use super::{super::result::full, *};

    fn sorted(values: &[Value], descending: bool) -> Vec<String> {
        let rows: Vec<_> = values
            .iter()
            .map(|value| Arc::new(vec![value.clone()]))
            .collect();
        let sorting = Sorting {
            column: 0,
            descending,
        };
        let order = order(&rows, None, sorting);
        order
            .into_iter()
            .map(|index| full(&values[index]))
            .collect()
    }

    fn check(ascending: &[Value]) {
        let texts: Vec<_> = ascending.iter().map(full).collect();
        let mut mixed = ascending.to_vec();
        mixed.reverse();
        mixed.rotate_left(ascending.len() / 2);
        assert_eq!(sorted(&mixed, false), texts);
        let mut reversed = texts;
        reversed.reverse();
        assert_eq!(sorted(&mixed, true), reversed);
    }

    #[test]
    fn numbers_are_sorted_by_value() {
        let decimal = |text: &str| Value::Decimal(text.into());
        check(&[
            decimal("-20.5"),
            Value::Int(-3),
            decimal("-0.25"),
            Value::Float(0.1),
            Value::Int(2),
            decimal("10.0"),
            decimal("9007199254740992.1"),
            Value::Int(9_007_199_254_740_993),
            decimal("123456789012345678901234567890.1"),
            decimal("123456789012345678901234567890.25"),
            decimal("NaN"),
        ]);
    }

    #[test]
    fn letters_with_accents_are_next_to_those_without() {
        let text = |text: &str| Value::Text(text.into());
        check(
            &[
                "", "10", "9", "Ali", "çam", "Çamur", "deniz", "ışık", "İzmir", "zar",
            ]
            .map(text),
        );
    }

    #[test]
    fn dates_are_sorted_by_when_they_are() {
        let date = |text: &str| Value::DateTime(text.into());
        check(
            &[
                "-infinity",
                "0044-03-15 BC",
                "1969-12-31",
                "2024-02-29 23:59:59.9",
                "2024-03-01",
                "2024-12-05 10:11:12 +03:00",
                "2024-12-05 08:00:00+00",
                "2024-12-05 03:00:00 -05:30",
                "10000-01-01",
                "infinity",
            ]
            .map(date),
        );
        check(&["-12:30:00", "00:00:01", "09:00", "838:59:59"].map(date));
        assert_eq!(days(1970, 1, 1), Some(0));
        assert_eq!(days(2000, 3, 1), Some(11_017));
        assert_eq!(moment("soon"), None);
        assert_eq!(moment("ş2024-01-01"), None);
    }

    #[test]
    fn rows_without_a_value_come_last_and_equal_ones_stay() {
        let values = [Value::Null, Value::Int(1), Value::Null, Value::Int(2)];
        assert_eq!(sorted(&values, false), ["1", "2", "", ""]);
        assert_eq!(sorted(&values, true), ["2", "1", "", ""]);
        let rows = [3, 1, 3, 1].map(|value| Arc::new(vec![Value::Int(value)]));
        let sorting = |descending| Sorting {
            column: 0,
            descending,
        };
        assert_eq!(order(&rows, None, sorting(false)), [1, 3, 0, 2]);
        assert_eq!(order(&rows, None, sorting(true)), [0, 2, 1, 3]);
    }
}
