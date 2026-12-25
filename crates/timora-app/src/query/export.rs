//! Writes a result to an Excel or CSV file.

use std::{
    ffi::OsStr,
    fs,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};

use rust_xlsxwriter::{ExcelDateTime, Format, Workbook, Worksheet, XlsxError};
use timora_core::{RowCount, Value};

use super::result::{Part, full, quoted};

/// What fits in one sheet, without the row of names.
const EXCEL_ROWS: usize = 1_048_575;
const EXCEL_COLUMNS: usize = 16_384;
/// The longest text of a cell, in UTF-16 units.
const EXCEL_TEXT: usize = 32_767;
/// The digits of a number that Excel keeps.
const EXCEL_DIGITS: usize = 15;
/// The widest a column starts, in pixels.
const EXCEL_WIDTH: u32 = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Excel,
    Csv,
}

impl FileKind {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Excel => "xlsx",
            Self::Csv => "csv",
        }
    }
}

#[derive(Debug)]
pub struct Saved {
    pub path: PathBuf,
    /// Values that were longer than Excel allows.
    pub cut: usize,
}

/// Writes the file next to its place first and then moves it there, so that a
/// failure leaves an existing file as it was. Waits for the disk, so it must
/// not run on the UI thread. Errors are meant for the user.
pub fn save(part: &Part, chosen: &Path, kind: FileKind) -> Result<Saved, String> {
    let extension = OsStr::new(kind.extension());
    let complete = chosen
        .extension()
        .is_some_and(|found| found.eq_ignore_ascii_case(extension));
    let mut path = chosen.to_owned();
    if !complete {
        // Not `with_extension`, which would replace the end of `sales.2024`.
        path.as_mut_os_string().push(".");
        path.as_mut_os_string().push(extension);
    }
    let failed = |error: String| format!("Couldn’t write {}: {error}", path.display());

    // The dialog asked about replacing the file that was chosen, not this one.
    if !complete && path.exists() {
        return Err(failed("it already exists.".into()));
    }
    // Moving a file to its place would ignore that it is protected.
    if fs::metadata(&path).is_ok_and(|found| found.permissions().readonly()) {
        return Err(failed("it is read-only.".into()));
    }
    // Keeps a link and changes the file it leads to.
    let place = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());

    let mut file = temporary_file(&place).map_err(|error| failed(error.to_string()))?;
    let cut = match kind {
        FileKind::Csv => write_csv(part, &mut file).map(|()| 0).map_err(text_of),
        FileKind::Excel => write_excel(part, &mut file),
    }
    .map_err(failed)?;
    file.as_file()
        .sync_all()
        .map_err(|error| failed(error.to_string()))?;
    file.persist(&place)
        .map_err(|error| failed(error.error.to_string()))?;
    Ok(Saved { path, cut })
}

fn text_of(error: io::Error) -> String {
    error.to_string()
}

fn temporary_file(place: &Path) -> io::Result<tempfile::NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".timora-");
    // As for any new file, instead of only for this user.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    builder.tempfile_in(place.parent().unwrap_or(Path::new(".")))
}

fn write_csv(part: &Part, file: impl Write) -> io::Result<()> {
    let mut file = BufWriter::new(file);
    // Without this mark Excel does not read the file as UTF-8.
    file.write_all("\u{feff}".as_bytes())?;
    write_csv_line(&mut file, part.names.iter().map(|name| csv_text(name)))?;
    for row in part.rows() {
        write_csv_line(&mut file, row.iter().map(csv_cell))?;
    }
    file.flush()
}

fn write_csv_line(file: &mut impl Write, cells: impl Iterator<Item = String>) -> io::Result<()> {
    for (index, cell) in cells.enumerate() {
        if index > 0 {
            file.write_all(b",")?;
        }
        file.write_all(cell.as_bytes())?;
    }
    file.write_all(b"\r\n")
}

fn csv_cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        value => csv_text(&full(value)),
    }
}

/// Empty text has quotes, which is how it differs from NULL.
fn csv_text(text: &str) -> String {
    match text.is_empty() || text.contains([',', '"', '\n', '\r']) {
        true => quoted(text),
        false => text.to_owned(),
    }
}

/// Returns how many values were too long for a cell.
fn write_excel(part: &Part, file: impl Write + Send) -> Result<usize, String> {
    if part.len() > EXCEL_ROWS || part.names.len() > EXCEL_COLUMNS {
        return Err(format!(
            "an Excel sheet has room for {} rows and {} columns. Export to CSV instead.",
            RowCount::Exact(EXCEL_ROWS as u64),
            RowCount::Exact(EXCEL_COLUMNS as u64),
        ));
    }
    let mut workbook = Workbook::new();
    let cut = fill_sheet(workbook.add_worksheet(), part).map_err(|error| error.to_string())?;
    workbook
        .save_to_writer(file)
        .map_err(|error| error.to_string())?;
    Ok(cut)
}

fn fill_sheet(sheet: &mut Worksheet, part: &Part) -> Result<usize, XlsxError> {
    let mut cut = 0;
    let bold = Format::new().set_bold();
    for (name, column) in part.names.iter().zip(0..) {
        let (name, is_cut) = excel_text(name);
        cut += usize::from(is_cut);
        sheet.write_string_with_format(0, column, name, &bold)?;
    }
    for (row, number) in part.rows().zip(1..) {
        for (value, column) in row.iter().zip(0..) {
            match excel_cell(value) {
                Cell::Empty => {}
                Cell::Bool(value) => {
                    sheet.write_boolean(number, column, value)?;
                }
                Cell::Number(value, None) => {
                    sheet.write_number(number, column, value)?;
                }
                Cell::Number(value, Some(format)) => {
                    let format = Format::new().set_num_format(format);
                    sheet.write_number_with_format(number, column, value, &format)?;
                }
                Cell::Date(value, format) => {
                    let format = Format::new().set_num_format(format);
                    sheet.write_datetime_with_format(number, column, &value, &format)?;
                }
                Cell::Text(text) => {
                    let (text, is_cut) = excel_text(&text);
                    cut += usize::from(is_cut);
                    // Always text, also when it looks like a formula or a link.
                    sheet.write_string(number, column, text)?;
                }
            }
        }
    }
    sheet.set_freeze_panes(1, 0)?;
    sheet.set_autofit_max_width(EXCEL_WIDTH);
    sheet.autofit();
    Ok(cut)
}

/// Cuts text that is too long and returns whether it did.
fn excel_text(text: &str) -> (&str, bool) {
    // UTF-16 never needs more units than UTF-8 needs bytes.
    if text.len() <= EXCEL_TEXT {
        return (text, false);
    }
    let mut units = 0;
    for (index, character) in text.char_indices() {
        units += character.len_utf16();
        if units > EXCEL_TEXT {
            return (&text[..index], true);
        }
    }
    (text, false)
}

/// A value as Excel can hold it without changing it.
enum Cell {
    Empty,
    Bool(bool),
    /// With the format to show it in.
    Number(f64, Option<String>),
    Date(ExcelDateTime, String),
    Text(String),
}

fn excel_cell(value: &Value) -> Cell {
    let native = match value {
        Value::Null => Some(Cell::Empty),
        Value::Bool(value) => Some(Cell::Bool(*value)),
        Value::Int(value) => excel_number(&value.to_string()),
        Value::Decimal(digits) => excel_number(digits),
        Value::Float(value) => excel_float(*value),
        Value::DateTime(text) => excel_date(text),
        _ => None,
    };
    native.unwrap_or_else(|| Cell::Text(full(value)))
}

/// An exact number, unless it has more digits than Excel keeps.
fn excel_number(digits: &str) -> Option<Cell> {
    let number = digits.parse().ok()?;
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let significant = format!("{whole}{}", fraction.trim_end_matches('0'));
    let significant = significant.trim_start_matches(['-', '0']);
    // The longest fraction a format can show.
    if significant.len() > EXCEL_DIGITS || fraction.len() > 30 {
        return None;
    }
    let format = match fraction.len() {
        0 => "0".into(),
        scale => format!("0.{}", "0".repeat(scale)),
    };
    Some(Cell::Number(number, Some(format)))
}

/// Excel has no infinity, and fewer very large and very small numbers.
fn excel_float(value: f64) -> Option<Cell> {
    let fits = value == 0. || (1e-307..1e307).contains(&value.abs());
    fits.then_some(Cell::Number(value, None))
}

/// A date, a time or both. Text is left for what Excel cannot hold: an offset,
/// a year before 1900 and more than three decimal places.
fn excel_date(text: &str) -> Option<Cell> {
    let mut parts = text.split(' ');
    let (first, second, None) = (parts.next()?, parts.next(), parts.next()) else {
        return None;
    };
    let (date, time) = match second {
        Some(time) => (Some(first), Some(time)),
        None if first.contains(':') => (None, Some(first)),
        None => (Some(first), None),
    };

    let mut value = ExcelDateTime::default();
    let mut format = String::new();
    if let Some(date) = date {
        let mut numbers = date.splitn(3, '-');
        let year = numbers.next()?.parse().ok()?;
        let month = numbers.next()?.parse().ok()?;
        let day = numbers.next()?.parse().ok()?;
        if year < 1900 {
            return None;
        }
        value = ExcelDateTime::from_ymd(year, month, day).ok()?;
        format.push_str("yyyy-mm-dd");
    }
    if let Some(time) = time {
        let (time, fraction) = time.split_once('.').unwrap_or((time, ""));
        let mut numbers = time.splitn(3, ':');
        let hour = numbers.next()?.parse().ok()?;
        let minute = numbers.next()?.parse().ok()?;
        let second = numbers.next()?.parse().ok()?;
        let exact = fraction.trim_end_matches('0');
        if exact.len() > 3 {
            return None;
        }
        let milliseconds = format!("{exact:0<3}").parse().ok()?;
        value = match date {
            Some(_) => value.and_hms_milli(hour, minute, second, milliseconds),
            None => ExcelDateTime::from_hms_milli(hour, minute, second, milliseconds),
        }
        .ok()?;
        if date.is_some() {
            format.push(' ');
        }
        format.push_str("hh:mm:ss");
        if !fraction.is_empty() {
            format.push('.');
            format.push_str(&"0".repeat(fraction.len().min(3)));
        }
    }
    Some(Cell::Date(value, format))
}

#[cfg(test)]
mod tests {
    use calamine::{Data, Reader as _, Xlsx, open_workbook};
    use timora_core::Column;

    use super::{super::result::ResultTable, *};

    fn part(names: &[&str], rows: Vec<Vec<Value>>) -> Part {
        let columns = names.iter().map(|name| Column {
            name: (*name).into(),
            type_name: "text".into(),
        });
        let mut table = ResultTable::new(columns.collect());
        table.add(rows);
        table.part(None, None)
    }

    fn text(text: &str) -> Value {
        Value::Text(text.into())
    }

    fn date(text: &str) -> Value {
        Value::DateTime(text.into())
    }

    /// Writes the values below each other and returns the cells Excel would
    /// see, with formulas.
    fn in_excel(values: Vec<Value>) -> (Vec<Data>, Saved) {
        let folder = tempfile::tempdir().unwrap();
        let rows = values.into_iter().map(|value| vec![value, Value::Int(0)]);
        let part = part(&["value", "end"], rows.collect());
        let saved = save(&part, &folder.path().join("a.xlsx"), FileKind::Excel).unwrap();
        let mut book: Xlsx<_> = open_workbook(&saved.path).unwrap();
        let formulas = book.worksheet_formula("Sheet1").unwrap();
        assert!(formulas.used_cells().next().is_none(), "there are formulas");
        let sheet = book.worksheet_range("Sheet1").unwrap();
        let cells = sheet.rows().skip(1).map(|row| row[0].clone());
        (cells.collect(), saved)
    }

    #[test]
    fn csv_is_read_back_as_it_was() {
        let folder = tempfile::tempdir().unwrap();
        let part = part(
            &["ad, soyad", "değer"],
            vec![
                vec![text("Şule Çığ, İzmir"), Value::Int(i64::MAX)],
                vec![text("say \"hi\"\r\nthere"), Value::Null],
                vec![text(""), Value::Decimal("0.10".into())],
                vec![text("=1+1"), Value::Bytes(vec![0, 255])],
                vec![Value::Bool(true), date("2024-02-29 12:00:00")],
            ],
        );
        let saved = save(&part, &folder.path().join("a.csv"), FileKind::Csv).unwrap();

        let bytes = fs::read(&saved.path).unwrap();
        let contents = bytes.strip_prefix(b"\xef\xbb\xbf").expect("a UTF-8 mark");
        let mut reader = csv::ReaderBuilder::new()
            .has_headers(false)
            .from_reader(contents);
        let rows: Vec<Vec<String>> = reader
            .records()
            .map(|row| row.unwrap().iter().map(str::to_owned).collect())
            .collect();
        assert_eq!(
            rows,
            [
                ["ad, soyad", "değer"],
                ["Şule Çığ, İzmir", "9223372036854775807"],
                ["say \"hi\"\r\nthere", ""],
                ["", "0.10"],
                ["=1+1", "0x00FF"],
                ["true", "2024-02-29 12:00:00"],
            ]
        );
        // NULL and empty text differ.
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("there\",\r\n\"\",0.10\r\n"), "{text}");
    }

    #[test]
    fn excel_keeps_types_only_when_nothing_is_lost() {
        let long = Value::Int(1_234_567_890_123_456);
        let precise = Value::Decimal("0.12345678901234567".into());
        for (value, expected) in [
            (text("Şule Çığ, İzmir\n2"), "Şule Çığ, İzmir\n2"),
            (text("=1+1"), "=1+1"),
            (text("https://example.com"), "https://example.com"),
            (text("007"), "007"),
            (text("_x0041_\u{1}"), "_x0041_\u{1}"),
            (long, "1234567890123456"),
            (precise, "0.12345678901234567"),
            (Value::Float(1e308), "1e308"),
            (Value::Bytes(vec![0, 255]), "0x00FF"),
            (date("1899-12-31"), "1899-12-31"),
            (
                date("2024-02-29 12:00:00.1234567"),
                "2024-02-29 12:00:00.1234567",
            ),
            (
                date("2024-02-29 12:00:00 +03:00"),
                "2024-02-29 12:00:00 +03:00",
            ),
        ] {
            let (cells, _) = in_excel(vec![value]);
            assert_eq!(cells, [Data::String(expected.into())]);
        }
        for (value, expected) in [
            (Value::Null, Data::Empty),
            (Value::Bool(false), Data::Bool(false)),
            (
                Value::Int(-123_456_789_012_345),
                Data::Float(-123_456_789_012_345.),
            ),
            (
                Value::Decimal("-1234567890.12000000".into()),
                Data::Float(-1_234_567_890.12),
            ),
            (
                Value::Decimal("0.000000000000000123".into()),
                Data::Float(1.23e-16),
            ),
            (Value::Float(0.1), Data::Float(0.1)),
        ] {
            let (cells, _) = in_excel(vec![value]);
            assert_eq!(cells, [expected]);
        }
    }

    #[test]
    fn excel_dates_are_dates() {
        for (value, serial) in [
            ("1900-01-01", 1.),
            ("2024-02-29", 45_351.),
            ("9999-12-31", 2_958_465.),
            ("2024-02-29 18:00:00.0000000", 45_351.75),
            ("06:00:00", 0.25),
            ("2024-02-29 00:00:00.500", 45_351. + 0.5 / 86_400.),
        ] {
            let (cells, _) = in_excel(vec![date(value)]);
            let [Data::DateTime(found)] = cells.as_slice() else {
                panic!("{value}: {cells:?}")
            };
            assert!((found.as_f64() - serial).abs() < 1e-9, "{value}: {found:?}");
        }
    }

    #[test]
    fn what_does_not_fit_in_excel_is_reported() {
        // Two UTF-16 units each, so the limit falls inside of one.
        let long = "🦀".repeat(20_000);
        let fits = "ç".repeat(EXCEL_TEXT);
        let (cells, saved) = in_excel(vec![text(&long), text(&fits)]);
        assert_eq!(saved.cut, 1);
        assert_eq!(cells[0], Data::String("🦀".repeat(16_383)));
        assert_eq!(cells[1], Data::String(fits));

        let folder = tempfile::tempdir().unwrap();
        let names = vec!["a"; EXCEL_COLUMNS + 1];
        let wide = part(&names, Vec::new());
        let error = save(&wide, &folder.path().join("a.xlsx"), FileKind::Excel).unwrap_err();
        assert!(error.contains("16,384 columns. Export to CSV"), "{error}");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    #[test]
    fn files_are_replaced_whole_or_not_at_all() {
        let folder = tempfile::tempdir().unwrap();
        let part = part(&["a"], vec![vec![Value::Int(1)]]);
        let save = |name: &str| save(&part, &folder.path().join(name), FileKind::Csv);
        let read = |name: &str| fs::read_to_string(folder.path().join(name)).unwrap();
        let names = || {
            let files = fs::read_dir(folder.path()).unwrap();
            let mut names: Vec<_> = files.map(|file| file.unwrap().file_name()).collect();
            names.sort();
            names
        };

        fs::write(folder.path().join("a.CSV"), "old").unwrap();
        save("a.CSV").unwrap();
        assert_eq!(read("a.CSV"), "\u{feff}a\r\n1\r\n");

        // A missing extension is added, but nothing is replaced unasked.
        assert_eq!(
            save("sales.2024").unwrap().path,
            folder.path().join("sales.2024.csv")
        );
        fs::write(folder.path().join("sales.2024.csv"), "old").unwrap();
        let error = save("sales.2024").unwrap_err();
        assert!(error.ends_with("it already exists."), "{error}");
        assert_eq!(read("sales.2024.csv"), "old");

        // Something is in the way.
        fs::create_dir(folder.path().join("folder.csv")).unwrap();
        assert!(save("folder.csv").is_err());
        assert!(save("missing/a.csv").is_err());

        let protected = folder.path().join("protected.csv");
        fs::write(&protected, "old").unwrap();
        let mut permissions = fs::metadata(&protected).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&protected, permissions).unwrap();
        assert!(save("protected.csv").is_err());
        assert_eq!(read("protected.csv"), "old");

        assert_eq!(
            names(),
            ["a.CSV", "folder.csv", "protected.csv", "sales.2024.csv"]
        );
    }
}
