use std::fmt;

/// How many rows or documents a table or collection holds.
///
/// Counting a large table exactly can take minutes and load the server, so the
/// explorer shows the server's own estimate and counts exactly only on request.
/// The two must stay distinguishable: an estimate is always shown with `~`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowCount {
    Estimated(u64),
    Exact(u64),
}

impl fmt::Display for RowCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Estimated(rows) => write!(f, "~{}", abbreviated(rows)),
            Self::Exact(rows) => f.write_str(&grouped(rows)),
        }
    }
}

/// `1234567` becomes `1.2M`.
fn abbreviated(rows: u64) -> String {
    const UNITS: [(u64, &str); 4] = [
        (1_000, "K"),
        (1_000_000, "M"),
        (1_000_000_000, "B"),
        (1_000_000_000_000, "T"),
    ];

    if rows < 1_000 {
        return rows.to_string();
    }
    for (index, (size, suffix)) in UNITS.into_iter().enumerate() {
        let tenths = (u128::from(rows) * 10 + u128::from(size) / 2) / u128::from(size);
        // 999,960 rounds to 1000.0K, which belongs to the next unit as 1.0M.
        if tenths < 10_000 || index == UNITS.len() - 1 {
            return format!("{}.{}{suffix}", tenths / 10, tenths % 10);
        }
    }
    unreachable!("the last unit always returns")
}

/// `1234567` becomes `1,234,567`.
fn grouped(rows: u64) -> String {
    let digits = rows.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_counts_show_every_digit() {
        for (rows, text) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1,000"),
            (1_234_567, "1,234,567"),
        ] {
            assert_eq!(RowCount::Exact(rows).to_string(), text);
        }
    }

    #[test]
    fn estimates_are_marked_and_abbreviated() {
        for (rows, text) in [
            (0, "~0"),
            (999, "~999"),
            (1_000, "~1.0K"),
            (1_234_567, "~1.2M"),
            (2_500_000_000, "~2.5B"),
        ] {
            assert_eq!(RowCount::Estimated(rows).to_string(), text);
        }
    }

    #[test]
    fn estimates_that_round_up_move_to_the_next_unit() {
        assert_eq!(RowCount::Estimated(999_949).to_string(), "~999.9K");
        assert_eq!(RowCount::Estimated(999_950).to_string(), "~1.0M");
    }

    #[test]
    fn the_largest_count_does_not_overflow() {
        assert_eq!(RowCount::Estimated(u64::MAX).to_string(), "~18446744.1T");
    }
}
