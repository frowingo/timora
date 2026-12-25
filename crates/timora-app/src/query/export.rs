//! Writes a result to an Excel, CSV or JSON file.

mod spool;

use std::{
    collections::HashSet,
    ffi::OsStr,
    fmt::Display,
    fs,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use rust_xlsxwriter::{ExcelDateTime, Format, Workbook, Worksheet, XlsxError};
use tempfile::NamedTempFile;
use timora_core::{Document, RowCount, Value};

use super::result::{Items, Part, full, quoted};
use spool::Spool;

/// What fits in one sheet, with the row of names.
const EXCEL_ROWS: usize = 1_048_576;
const EXCEL_COLUMNS: usize = 16_384;
/// The longest text of a cell, in UTF-16 units.
const EXCEL_TEXT: usize = 32_767;
/// The digits of a number that Excel keeps.
const EXCEL_DIGITS: usize = 15;
/// The rows that decide how wide a column starts, and the limits in characters.
const MEASURED_ROWS: usize = 200;
const MIN_WIDTH: usize = 6;
const MAX_WIDTH: usize = 55;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Excel,
    Csv,
    /// Only for documents.
    Json,
}

impl FileKind {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Excel => "xlsx",
            Self::Csv => "csv",
            Self::Json => "json",
        }
    }
}

#[derive(Debug)]
pub struct Saved {
    pub path: PathBuf,
    pub items: Items,
    pub rows: usize,
    /// More than one if they did not fit in one Excel sheet.
    pub sheets: usize,
    /// Values that were longer than Excel allows.
    pub cut: usize,
}

/// The files that are being written. An app that ends does not wait for them,
/// so they have to be removed then.
#[derive(Clone, Default)]
pub struct Unfinished(Arc<Mutex<HashSet<PathBuf>>>);

impl gpui_kit::Global for Unfinished {}

impl Unfinished {
    fn paths(&self) -> MutexGuard<'_, HashSet<PathBuf>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, path: &Path) -> Listed {
        self.paths().insert(path.to_owned());
        Listed(self.clone(), path.to_owned())
    }

    /// Whatever is still writing fails and leaves nothing behind.
    pub fn remove(&self) {
        for path in self.paths().drain() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Takes the file off the list when it is in its place or was given up.
struct Listed(Unfinished, PathBuf);

impl Drop for Listed {
    fn drop(&mut self) {
        self.0.paths().remove(&self.1);
    }
}

/// Writes all rows of `part`. See [`Writer`].
pub fn save(
    part: &Part,
    chosen: &Path,
    kind: FileKind,
    unfinished: &Unfinished,
) -> Result<Saved, String> {
    let names = (part.items == Items::Rows).then_some(part.names.as_slice());
    let mut writer = Writer::new(names, chosen, kind, unfinished)?;
    match part.items {
        Items::Rows => writer.add(part.rows())?,
        Items::Documents => writer.add_documents(part.documents())?,
    }
    writer.complete()?.put_in_place()
}

/// Writes a file next to its place first. Only [`Complete::put_in_place`] moves
/// it there, so an existing file stays as it was if anything fails before, and
/// dropping this leaves nothing behind.
///
/// The memory it needs does not grow with the number of rows. All methods wait
/// for the disk, so they must not run on the UI thread. Errors are meant for
/// the user.
pub struct Writer {
    path: PathBuf,
    place: Place,
    items: Items,
    names: Vec<String>,
    rows: usize,
    contents: Contents,
    listed: Listed,
}

struct Place {
    path: PathBuf,
    /// The user was not asked about replacing a file here.
    must_be_free: bool,
}

enum Contents {
    Csv(BufWriter<NamedTempFile>),
    Excel(Box<Book>, NamedTempFile),
    Json(BufWriter<NamedTempFile>),
    /// A table of documents. It begins with the names of all fields, which are
    /// known only after the last document.
    Spool(Box<Spool>, NamedTempFile, FileKind),
}

/// A file with all of its contents, not in its place yet.
pub struct Complete {
    file: NamedTempFile,
    place: Place,
    saved: Saved,
    _listed: Listed,
}

impl Writer {
    /// Without names it is for documents.
    pub fn new(
        names: Option<&[String]>,
        chosen: &Path,
        kind: FileKind,
        unfinished: &Unfinished,
    ) -> Result<Self, String> {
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

        // The dialog asked about replacing the file that was chosen, not this one.
        if !complete && path.exists() {
            return Err(failed(&path, "it already exists."));
        }
        // Moving a file to its place would ignore that it is protected.
        if fs::metadata(&path).is_ok_and(|found| found.permissions().readonly()) {
            return Err(failed(&path, "it is read-only."));
        }
        let place = Place {
            // Keeps a link and changes the file it leads to.
            path: fs::canonicalize(&path).unwrap_or_else(|_| path.clone()),
            must_be_free: !complete,
        };
        let contents = Contents::new(names, &place.path, kind);
        let contents = contents.map_err(|error| failed(&path, &error))?;
        let file = match &contents {
            Contents::Csv(file) | Contents::Json(file) => file.get_ref(),
            Contents::Excel(_, file) | Contents::Spool(_, file, _) => file,
        };
        Ok(Self {
            listed: unfinished.add(file.path()),
            contents,
            path,
            place,
            items: match names {
                Some(_) => Items::Rows,
                None => Items::Documents,
            },
            names: names.unwrap_or_default().to_vec(),
            rows: 0,
        })
    }

    pub fn add<'a>(&mut self, rows: impl Iterator<Item = &'a [Value]>) -> Result<(), String> {
        for row in rows {
            let written = self.contents.add(&self.names, row);
            written.map_err(|error| failed(&self.path, &error))?;
            self.rows += 1;
        }
        Ok(())
    }

    pub fn add_documents<'a>(
        &mut self,
        documents: impl Iterator<Item = &'a Document>,
    ) -> Result<(), String> {
        for document in documents {
            let written = match &mut self.contents {
                Contents::Json(file) => {
                    let start = if self.rows > 0 { ",\n" } else { "\n" };
                    write!(file, "{start}{}", document.to_json()).map_err(text_of)
                }
                Contents::Spool(spool, ..) => spool.add(document),
                // Made for rows with known names.
                Contents::Csv(_) | Contents::Excel(..) => Err("it is not for documents.".into()),
            };
            written.map_err(|error| failed(&self.path, &error))?;
            self.rows += 1;
        }
        Ok(())
    }

    pub fn complete(mut self) -> Result<Complete, String> {
        if let Contents::Spool(spool, file, kind) = self.contents {
            let table = spool.into_table(file, kind);
            self.contents = table.map_err(|error| failed(&self.path, &error))?;
        }
        let (sheets, cut) = match &self.contents {
            Contents::Excel(book, _) => (book.sheets, book.cut),
            _ => (1, 0),
        };
        let file = self.contents.complete();
        Ok(Complete {
            file: file.map_err(|error| failed(&self.path, &error))?,
            place: self.place,
            _listed: self.listed,
            saved: Saved {
                path: self.path,
                items: self.items,
                rows: self.rows,
                sheets,
                cut,
            },
        })
    }
}

impl Complete {
    pub fn put_in_place(self) -> Result<Saved, String> {
        let moved = match self.place.must_be_free {
            true => self.file.persist_noclobber(&self.place.path),
            false => self.file.persist(&self.place.path),
        };
        match moved {
            Ok(_) => Ok(self.saved),
            Err(error) => Err(failed(&self.saved.path, &error.error.to_string())),
        }
    }
}

impl Contents {
    fn new(names: Option<&[String]>, place: &Path, kind: FileKind) -> Result<Self, String> {
        let folder = place.parent().unwrap_or(Path::new("."));
        let file = temporary_file(folder).map_err(text_of)?;
        match (names, kind) {
            (Some(names), _) => Self::table(names, file, folder, kind),
            (None, FileKind::Json) => {
                let mut file = BufWriter::new(file);
                file.write_all(b"[").map_err(text_of)?;
                Ok(Self::Json(file))
            }
            (None, _) => Ok(Self::Spool(
                Box::new(Spool::new(folder).map_err(text_of)?),
                file,
                kind,
            )),
        }
    }

    /// `folder` is for what Excel needs until the file is complete.
    fn table(
        names: &[String],
        file: NamedTempFile,
        folder: &Path,
        kind: FileKind,
    ) -> Result<Self, String> {
        match kind {
            FileKind::Json => Err("only documents can be exported to JSON.".into()),
            FileKind::Csv => {
                let mut file = BufWriter::new(file);
                // Without this mark Excel does not read the file as UTF-8.
                file.write_all("\u{feff}".as_bytes()).map_err(text_of)?;
                let names = names.iter().map(|name| csv_text(name));
                write_csv_line(&mut file, names).map_err(text_of)?;
                Ok(Self::Csv(file))
            }
            FileKind::Excel if names.len() > EXCEL_COLUMNS => Err(format!(
                "an Excel sheet has room for {} columns. Export to CSV instead.",
                RowCount::Exact(EXCEL_COLUMNS as u64),
            )),
            FileKind::Excel => {
                let book = Book::new(names, folder).map_err(text_of)?;
                Ok(Self::Excel(Box::new(book), file))
            }
        }
    }

    fn add(&mut self, names: &[String], row: &[Value]) -> Result<(), String> {
        match self {
            Self::Csv(file) => write_csv_line(file, row.iter().map(csv_cell)).map_err(text_of),
            Self::Excel(book, _) => book.add(names, row).map_err(text_of),
            Self::Json(_) | Self::Spool(..) => Err("it is not for rows.".into()),
        }
    }

    fn complete(self) -> Result<NamedTempFile, String> {
        let file = match self {
            Self::Json(mut file) => {
                file.write_all(b"\n]\n").map_err(text_of)?;
                file.into_inner()
                    .map_err(|error| error.error().to_string())?
            }
            Self::Spool(_, file, _) => file,
            Self::Csv(file) => file
                .into_inner()
                .map_err(|error| error.error().to_string())?,
            Self::Excel(mut book, mut file) => {
                book.set_widths().map_err(text_of)?;
                book.workbook.save_to_writer(&mut file).map_err(text_of)?;
                file
            }
        };
        file.as_file().sync_all().map_err(text_of)?;
        Ok(file)
    }
}

fn failed(path: &Path, error: &str) -> String {
    format!("Couldn’t write {}: {error}", path.display())
}

fn text_of(error: impl Display) -> String {
    error.to_string()
}

/// A file that takes the place of another one when it is complete.
pub(super) fn temporary_file(folder: &Path) -> io::Result<NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".timora-");
    // As for any new file, instead of only for this user.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    builder.tempfile_in(folder)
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

/// An Excel file that continues on another sheet when one is full. Its rows are
/// in a temporary file until it is saved.
struct Book {
    workbook: Workbook,
    sheets: usize,
    /// Rows in the last sheet, with the names.
    rows: usize,
    /// How many rows a sheet takes, with the names.
    room: usize,
    /// The characters in the longest of the first values of each column.
    widths: Vec<usize>,
    cut: usize,
}

impl Book {
    fn new(names: &[String], folder: &Path) -> Result<Self, XlsxError> {
        let mut workbook = Workbook::new();
        // Where there has to be enough space anyway.
        workbook.set_tempdir(folder)?;
        let mut book = Self {
            workbook,
            sheets: 0,
            rows: 0,
            room: EXCEL_ROWS,
            widths: names.iter().map(|name| name.chars().count()).collect(),
            cut: 0,
        };
        book.start_sheet(names)?;
        Ok(book)
    }

    fn start_sheet(&mut self, names: &[String]) -> Result<(), XlsxError> {
        let sheet = self.workbook.add_worksheet_with_constant_memory()?;
        let bold = Format::new().set_bold();
        for (name, column) in names.iter().zip(0..) {
            let (name, is_cut) = excel_text(name);
            self.cut += usize::from(is_cut && self.sheets == 0);
            sheet.write_string_with_format(0, column, name, &bold)?;
        }
        sheet.set_freeze_panes(1, 0)?;
        self.sheets += 1;
        self.rows = 1;
        Ok(())
    }

    fn add(&mut self, names: &[String], row: &[Value]) -> Result<(), XlsxError> {
        if self.rows == self.room {
            self.start_sheet(names)?;
        }
        if self.sheets == 1 && self.rows <= MEASURED_ROWS {
            for (width, value) in self.widths.iter_mut().zip(row) {
                *width = (*width).max(full(value).chars().take(MAX_WIDTH).count());
            }
        }
        let sheet = self.workbook.worksheet_from_index(self.sheets - 1)?;
        let number = u32::try_from(self.rows).map_err(|_| XlsxError::RowColumnLimitError)?;
        for (value, column) in row.iter().zip(0..) {
            self.cut += usize::from(write_cell(sheet, number, column, value)?);
        }
        self.rows += 1;
        Ok(())
    }

    fn set_widths(&mut self) -> Result<(), XlsxError> {
        for sheet in self.workbook.worksheets_mut() {
            for (width, column) in self.widths.iter().zip(0..) {
                let width = (*width).clamp(MIN_WIDTH, MAX_WIDTH) + 2;
                sheet.set_column_width(column, u32::try_from(width).unwrap_or(u32::MAX))?;
            }
        }
        Ok(())
    }
}

/// Returns whether the value was too long and had to be cut.
fn write_cell(
    sheet: &mut Worksheet,
    row: u32,
    column: u16,
    value: &Value,
) -> Result<bool, XlsxError> {
    match excel_cell(value) {
        Cell::Empty => {}
        Cell::Bool(value) => {
            sheet.write_boolean(row, column, value)?;
        }
        Cell::Number(value, None) => {
            sheet.write_number(row, column, value)?;
        }
        Cell::Number(value, Some(format)) => {
            let format = Format::new().set_num_format(format);
            sheet.write_number_with_format(row, column, value, &format)?;
        }
        Cell::Date(value, format) => {
            let format = Format::new().set_num_format(format);
            sheet.write_datetime_with_format(row, column, &value, &format)?;
        }
        Cell::Text(text) => {
            let (text, is_cut) = excel_text(&text);
            // Always text, also when it looks like a formula or a link.
            sheet.write_string(row, column, text)?;
            return Ok(is_cut);
        }
    }
    Ok(false)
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
        let saved = save(
            &part,
            &folder.path().join("a.xlsx"),
            FileKind::Excel,
            &Unfinished::default(),
        )
        .unwrap();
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
        let saved = save(
            &part,
            &folder.path().join("a.csv"),
            FileKind::Csv,
            &Unfinished::default(),
        )
        .unwrap();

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

    fn documents() -> Part {
        let document = |fields: Vec<(&str, Value)>| Document {
            fields: fields
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
        };
        let id = Value::Other {
            text: "65f0c1a2b3c4d5e6f7a8b9c0".into(),
            json: "{\"$oid\": \"65f0c1a2b3c4d5e6f7a8b9c0\"}".into(),
        };
        let mut table = ResultTable::documents();
        table.add_documents(vec![
            document(vec![("_id", id), ("big", Value::Int(i64::MAX))]),
            document(vec![
                ("later", Value::Array(vec![date("2024-02-29 12:00:00.000")])),
                ("big", Value::Null),
                ("price", Value::Decimal("0.10".into())),
            ]),
            document(vec![("_id", text("")), ("price", Value::Float(1.5))]),
        ]);
        table.part(None, None)
    }

    #[test]
    fn documents_with_different_fields_make_one_table() {
        let folder = tempfile::tempdir().unwrap();
        let save = |name: &str, kind| {
            let path = folder.path().join(name);
            save(&documents(), &path, kind, &Unfinished::default()).unwrap()
        };

        let saved = save("a.csv", FileKind::Csv);
        assert_eq!((saved.items, saved.rows), (Items::Documents, 3));
        assert_eq!(
            fs::read_to_string(&saved.path).unwrap(),
            "\u{feff}_id,big,later,price\r\n\
             65f0c1a2b3c4d5e6f7a8b9c0,9223372036854775807,,\r\n\
             ,,\"[{\"\"$date\"\": \"\"2024-02-29T12:00:00.000Z\"\"}]\",0.10\r\n\
             \"\",,,1.5\r\n"
        );

        let saved = save("a.xlsx", FileKind::Excel);
        let mut book: Xlsx<_> = open_workbook(&saved.path).unwrap();
        let sheet = book.worksheet_range("Sheet1").unwrap();
        let row = sheet.rows().nth(1).unwrap();
        assert_eq!(row[1], Data::String("9223372036854775807".into()));
        assert_eq!(sheet.rows().nth(3).unwrap()[3], Data::Float(1.5));

        let saved = save("a.json", FileKind::Json);
        assert_eq!(
            fs::read_to_string(&saved.path).unwrap(),
            "[\n{\"_id\": {\"$oid\": \"65f0c1a2b3c4d5e6f7a8b9c0\"}, \
             \"big\": {\"$numberLong\": \"9223372036854775807\"}},\n\
             {\"later\": [{\"$date\": \"2024-02-29T12:00:00.000Z\"}], \"big\": null, \
             \"price\": {\"$numberDecimal\": \"0.10\"}},\n\
             {\"_id\": \"\", \"price\": 1.5}\n]\n"
        );
        // Neither the spool nor anything else is left.
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 3);
    }

    #[test]
    fn too_many_fields_for_a_table_are_refused_but_not_for_json() {
        let folder = tempfile::tempdir().unwrap();
        let fields = (0..=EXCEL_COLUMNS).map(|number| (number.to_string(), Value::Null));
        let mut table = ResultTable::documents();
        table.add_documents(vec![Document {
            fields: fields.collect(),
        }]);
        assert!(table.leaves_out_fields());
        let part = table.part(None, None);
        let save = |kind| {
            save(
                &part,
                &folder.path().join("a"),
                kind,
                &Unfinished::default(),
            )
        };

        for kind in [FileKind::Csv, FileKind::Excel] {
            assert!(save(kind).unwrap_err().contains("Export to JSON"));
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
        assert_eq!(save(FileKind::Json).unwrap().rows, 1);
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
        let error = save(
            &wide,
            &folder.path().join("a.xlsx"),
            FileKind::Excel,
            &Unfinished::default(),
        )
        .unwrap_err();
        assert!(error.contains("16,384 columns. Export to CSV"), "{error}");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    #[test]
    fn more_rows_than_fit_continue_on_another_sheet() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.xlsx");
        let mut writer = Writer::new(
            Some(&["id".into()]),
            &path,
            FileKind::Excel,
            &Unfinished::default(),
        )
        .unwrap();
        let Contents::Excel(book, _) = &mut writer.contents else {
            panic!("not an Excel file")
        };
        assert_eq!(book.room, 1_048_576);
        book.room = 3;
        let rows: Vec<_> = (1..=5).map(|id| [Value::Int(id)]).collect();
        writer.add(rows.iter().map(|row| &row[..])).unwrap();
        // Nothing is there before it is complete.
        assert!(!path.exists());
        let saved = writer.complete().unwrap().put_in_place().unwrap();

        assert_eq!((saved.rows, saved.sheets), (5, 3));
        let mut book: Xlsx<_> = open_workbook(&path).unwrap();
        let sheets = book.worksheets().into_iter().map(|(_, sheet)| {
            let rows = sheet.rows().map(|row| row[0].to_string());
            rows.collect::<Vec<_>>()
        });
        let sheets: Vec<_> = sheets.collect();
        assert_eq!(
            sheets,
            [vec!["id", "1", "2"], vec!["id", "3", "4"], vec!["id", "5"]]
        );
    }

    #[test]
    fn an_unfinished_file_leaves_nothing_behind() {
        for kind in [FileKind::Csv, FileKind::Excel] {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join(format!("a.{}", kind.extension()));
            fs::write(&path, "old").unwrap();
            let start = || {
                let mut writer =
                    Writer::new(Some(&["id".into()]), &path, kind, &Unfinished::default()).unwrap();
                writer.add([&[Value::Int(1)][..]].into_iter()).unwrap();
                writer
            };
            drop(start());
            drop(start().complete().unwrap());
            assert_eq!(fs::read_to_string(&path).unwrap(), "old");
            assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn files_are_replaced_whole_or_not_at_all() {
        let folder = tempfile::tempdir().unwrap();
        let part = part(&["a"], vec![vec![Value::Int(1)]]);
        let save = |name: &str| {
            save(
                &part,
                &folder.path().join(name),
                FileKind::Csv,
                &Unfinished::default(),
            )
        };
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

    #[test]
    fn ending_the_app_leaves_no_part_of_a_file() {
        let folder = tempfile::tempdir().unwrap();
        for kind in [FileKind::Csv, FileKind::Excel] {
            let (path, unfinished) = (folder.path().join("a.any"), Unfinished::default());
            let path = path.with_extension(kind.extension());
            let count = || fs::read_dir(folder.path()).unwrap().count();
            let writer = Writer::new(Some(&["id".into()]), &path, kind, &unfinished).unwrap();
            assert_eq!(count(), 1);
            unfinished.remove();
            assert_eq!(count(), 0);
            let ended = writer.complete().and_then(Complete::put_in_place);
            assert!(ended.is_err() && !path.exists());
        }
    }
}
