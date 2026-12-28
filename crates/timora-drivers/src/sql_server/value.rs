//! Turns what `tiberius` returns into Timora's own values.

use tiberius::{
    ColumnData, ColumnType,
    numeric::Numeric,
    time::{Date, DateTime2, Time},
};
use timora_core::{Column, Row, Value};

/// Days from 0001-01-01 to 1900-01-01, where the older date types begin.
const DAYS_TO_1900: i64 = 693_595;

pub(super) fn columns(columns: &[tiberius::Column]) -> Vec<Column> {
    columns
        .iter()
        .map(|column| Column {
            name: column.name().into(),
            type_name: type_name(column.column_type()).into(),
        })
        .collect()
}

pub(super) fn row(row: tiberius::Row) -> Row {
    let types: Vec<_> = row.columns().iter().map(|c| c.column_type()).collect();
    let cut = row.cut_values().to_vec();
    let mut values: Row = row
        .into_iter()
        .zip(types)
        .map(|(data, column)| value(data, column))
        .collect();
    for (index, size) in cut {
        if let Some(value) = values.get_mut(index) {
            let start = Box::new(std::mem::replace(value, Value::Null));
            *value = Value::Cut { start, size };
        }
    }
    values
}

fn value(data: ColumnData<'static>, column: ColumnType) -> Value {
    let value = match data {
        ColumnData::U8(value) => value.map(|value| Value::Int(value.into())),
        ColumnData::I16(value) => value.map(|value| Value::Int(value.into())),
        ColumnData::I32(value) => value.map(|value| Value::Int(value.into())),
        ColumnData::I64(value) => value.map(Value::Int),
        ColumnData::F32(value) => value.map(|value| Value::Float(widened(value))),
        // tiberius returns money as a float. It has four decimal places.
        ColumnData::F64(value) if matches!(column, ColumnType::Money | ColumnType::Money4) => {
            value.map(|value| Value::Decimal(format!("{value:.4}")))
        }
        ColumnData::F64(value) => value.map(Value::Float),
        ColumnData::Bit(value) => value.map(Value::Bool),
        ColumnData::String(value) => value.map(|value| Value::Text(value.into_owned())),
        ColumnData::Guid(value) => value.map(|value| Value::Id(value.to_string().to_uppercase())),
        ColumnData::Binary(value) => value.map(|value| Value::Bytes(value.into_owned())),
        ColumnData::Numeric(value) => value.map(|value| Value::Decimal(decimal(value))),
        ColumnData::Xml(value) => value.map(|value| Value::Text(value.to_string())),
        ColumnData::DateTime(value) => value.map(|value| {
            // The unit is 1/300 of a second, shown in rounded milliseconds.
            let milliseconds = (u64::from(value.seconds_fragments()) * 10 + 1) / 3;
            let date = date(DAYS_TO_1900 + i64::from(value.days()));
            Value::DateTime(format!("{date} {}", time(milliseconds, 3)))
        }),
        ColumnData::SmallDateTime(value) => value.map(|value| {
            // Despite its name in tiberius, the unit is a minute.
            let seconds = u64::from(value.seconds_fragments()) * 60;
            let date = date(DAYS_TO_1900 + i64::from(value.days()));
            Value::DateTime(format!("{date} {}", time(seconds, 0)))
        }),
        ColumnData::Time(value) => value.map(|value| Value::DateTime(time_of(value))),
        ColumnData::Date(value) => value.map(|value| Value::DateTime(date_of(value))),
        ColumnData::DateTime2(value) => value.map(|value| {
            Value::DateTime(format!(
                "{} {}",
                date_of(value.date()),
                time_of(value.time())
            ))
        }),
        ColumnData::DateTimeOffset(value) => {
            value.map(|value| Value::DateTime(with_offset(value.datetime2(), value.offset())))
        }
    };
    value.unwrap_or(Value::Null)
}

/// `0.1` as a 32-bit float is `0.10000000149` in 64 bits. The user wants `0.1`.
fn widened(value: f32) -> f64 {
    value.to_string().parse().unwrap_or_else(|_| value.into())
}

fn decimal(number: Numeric) -> String {
    let scale = usize::from(number.scale());
    let sign = if number.value() < 0 { "-" } else { "" };
    let digits = format!(
        "{:0>width$}",
        number.value().unsigned_abs(),
        width = scale + 1
    );
    let (whole, fraction) = digits.split_at(digits.len() - scale);
    if fraction.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction}")
    }
}

fn date_of(value: Date) -> String {
    date(value.days().into())
}

fn time_of(value: Time) -> String {
    time(value.increments(), value.scale())
}

/// The value is stored in UTC and shown in its own offset, as the server does.
fn with_offset(value: DateTime2, offset: i16) -> String {
    let scale = value.time().scale();
    let day = 86_400 * 10_i64.pow(scale.into());
    let shift = i64::from(offset) * 60 * 10_i64.pow(scale.into());
    let local = value.time().increments().cast_signed() + shift;
    let days = i64::from(value.date().days()) + local.div_euclid(day);
    format!(
        "{} {} {}{:02}:{:02}",
        date(days),
        time(local.rem_euclid(day).unsigned_abs(), scale),
        if offset < 0 { '-' } else { '+' },
        offset.unsigned_abs() / 60,
        offset.unsigned_abs() % 60,
    )
}

/// Formats days since 0001-01-01 in the Gregorian calendar.
fn date(days: i64) -> String {
    // Count from 0000-03-01, so that a leap day ends its year. 400 years always
    // have 146,097 days.
    let days = days + 306;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = (month_from_march + 2) % 12 + 1;
    let year = era * 400 + year_of_era + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Formats a time of day, counted in units of 10^-`scale` seconds.
fn time(units: u64, scale: u8) -> String {
    let per_second = 10_u64.pow(scale.into());
    let seconds = units / per_second;
    let (hour, minute, second) = (seconds / 3_600, seconds / 60 % 60, seconds % 60);
    let mut text = format!("{hour:02}:{minute:02}:{second:02}");
    if scale > 0 {
        let fraction = units % per_second;
        text.push_str(&format!(".{fraction:0width$}", width = scale.into()));
    }
    text
}

fn type_name(column: ColumnType) -> &'static str {
    match column {
        ColumnType::Null => "null",
        ColumnType::Bit | ColumnType::Bitn => "bit",
        ColumnType::Int1 => "tinyint",
        ColumnType::Int2 => "smallint",
        ColumnType::Int4 | ColumnType::Intn => "int",
        ColumnType::Int8 => "bigint",
        ColumnType::Float4 => "real",
        ColumnType::Float8 | ColumnType::Floatn => "float",
        ColumnType::Money => "money",
        ColumnType::Money4 => "smallmoney",
        ColumnType::Decimaln | ColumnType::Numericn => "decimal",
        ColumnType::Datetime4 => "smalldatetime",
        ColumnType::Datetime | ColumnType::Datetimen => "datetime",
        ColumnType::Daten => "date",
        ColumnType::Timen => "time",
        ColumnType::Datetime2 => "datetime2",
        ColumnType::DatetimeOffsetn => "datetimeoffset",
        ColumnType::Guid => "uniqueidentifier",
        ColumnType::BigVarBin => "varbinary",
        ColumnType::BigBinary => "binary",
        ColumnType::BigVarChar => "varchar",
        ColumnType::BigChar => "char",
        ColumnType::NVarchar => "nvarchar",
        ColumnType::NChar => "nchar",
        ColumnType::Text => "text",
        ColumnType::NText => "ntext",
        ColumnType::Image => "image",
        ColumnType::Xml => "xml",
        ColumnType::Udt => "udt",
        ColumnType::SSVariant => "sql_variant",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_follow_the_calendar() {
        for (days, text) in [
            (0, "0001-01-01"),
            (DAYS_TO_1900, "1900-01-01"),
            (730_178, "2000-02-29"),
            (730_179, "2000-03-01"),
            (3_652_058, "9999-12-31"),
        ] {
            assert_eq!(date(days), text);
        }
    }

    #[test]
    fn decimals_keep_their_sign_and_every_digit() {
        for (value, scale, text) in [
            (-5, 1, "-0.5"),
            (7, 0, "7"),
            (1_230, 3, "1.230"),
            (
                99_999_999_999_999_999_999_999_999_999_999_999_999,
                2,
                "999999999999999999999999999999999999.99",
            ),
        ] {
            assert_eq!(decimal(Numeric::new_with_scale(value, scale)), text);
        }
    }

    #[test]
    fn an_offset_can_change_the_day() {
        let utc = DateTime2::new(Date::new(730_178), Time::new(23 * 3_600, 0));
        assert_eq!(with_offset(utc, 90), "2000-03-01 00:30:00 +01:30");
        assert_eq!(with_offset(utc, -90), "2000-02-29 21:30:00 -01:30");
    }
}
