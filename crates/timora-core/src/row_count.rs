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
            Self::Estimated(rows) => write!(f, "~{}", grouped(rows)),
            Self::Exact(rows) => f.write_str(&grouped(rows)),
        }
    }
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
    fn estimates_are_marked() {
        assert_eq!(RowCount::Estimated(999).to_string(), "~999");
        assert_eq!(RowCount::Estimated(1_234_567).to_string(), "~1,234,567");
    }
}
