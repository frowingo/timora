//! Documents on their way to a table. They wait in a temporary file until the
//! names of all their fields are known.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek as _, Write},
    path::Path,
};

use tempfile::NamedTempFile;
use timora_core::{Document, RowCount, Value};

use super::{Contents, EXCEL_COLUMNS, FileKind, full, text_of};

/// The file has a length for each document and each cell, which needs nothing
/// else to find its end. Only fields that a document has are in it.
pub struct Spool {
    file: BufWriter<File>,
    folder: std::path::PathBuf,
    /// The fields in the order they were first seen.
    names: Vec<String>,
    columns: HashMap<String, usize>,
    documents: usize,
}

impl Spool {
    /// The file has no name in the folder, so nothing is left of it if the app
    /// ends.
    pub fn new(folder: &Path) -> io::Result<Self> {
        Ok(Self {
            file: BufWriter::new(tempfile::tempfile_in(folder)?),
            folder: folder.to_owned(),
            names: Vec::new(),
            columns: HashMap::new(),
            documents: 0,
        })
    }

    pub fn add(&mut self, document: &Document) -> Result<(), String> {
        write_number(&mut self.file, document.fields.len()).map_err(text_of)?;
        for (name, value) in &document.fields {
            let column = match self.columns.get(name) {
                Some(column) => *column,
                None if self.names.len() == EXCEL_COLUMNS => {
                    return Err(format!(
                        "the documents have more than {} different fields, which is too many for \
                         a table. Export to JSON instead.",
                        RowCount::Exact(EXCEL_COLUMNS as u64)
                    ));
                }
                None => {
                    let column = self.names.len();
                    self.names.push(name.clone());
                    self.columns.insert(name.clone(), column);
                    column
                }
            };
            write_number(&mut self.file, column).map_err(text_of)?;
            write_cell(&mut self.file, value).map_err(text_of)?;
        }
        self.documents += 1;
        Ok(())
    }

    /// Writes the names and then every document.
    pub(super) fn into_table(
        self,
        file: NamedTempFile,
        kind: FileKind,
    ) -> Result<Contents, String> {
        let mut table = Contents::table(&self.names, file, &self.folder, kind)?;
        let spooled = self.file.into_inner();
        let mut spooled = spooled.map_err(|error| error.error().to_string())?;
        spooled.rewind().map_err(text_of)?;
        let mut spooled = BufReader::new(spooled);
        for _ in 0..self.documents {
            // A table has nothing that says a field is missing.
            let mut row = vec![Value::Null; self.names.len()];
            for _ in 0..read_number(&mut spooled).map_err(text_of)? {
                let column = read_number(&mut spooled).map_err(text_of)?;
                let value = read_cell(&mut spooled).map_err(text_of)?;
                if let Some(cell) = row.get_mut(column) {
                    *cell = value;
                }
            }
            table.add(&self.names, &row)?;
        }
        Ok(table)
    }
}

fn write_number(file: &mut impl Write, number: usize) -> io::Result<()> {
    file.write_all(&(number as u64).to_le_bytes())
}

fn read_number(file: &mut impl Read) -> io::Result<usize> {
    let mut bytes = [0; 8];
    file.read_exact(&mut bytes)?;
    usize::try_from(u64::from_le_bytes(bytes)).map_err(io::Error::other)
}

/// Keeps the types that a spreadsheet knows. All others are the text that ends
/// up in the cell.
fn write_cell(file: &mut impl Write, value: &Value) -> io::Result<()> {
    let (kind, text) = match value {
        Value::Null => (b'n', String::new()),
        Value::Bool(value) => (b'b', value.to_string()),
        Value::Int(value) => (b'i', value.to_string()),
        Value::Float(value) => (b'f', value.to_string()),
        Value::Decimal(digits) => (b'd', digits.clone()),
        Value::DateTime(text) => (b't', text.clone()),
        value => (b's', full(value)),
    };
    file.write_all(&[kind])?;
    write_number(file, text.len())?;
    file.write_all(text.as_bytes())
}

fn read_cell(file: &mut impl Read) -> io::Result<Value> {
    let mut kind = [0];
    file.read_exact(&mut kind)?;
    let mut text = vec![0; read_number(file)?];
    file.read_exact(&mut text)?;
    let text = String::from_utf8(text).map_err(io::Error::other)?;
    Ok(match kind[0] {
        b'n' => Value::Null,
        b'b' => Value::Bool(text == "true"),
        b'i' => Value::Int(text.parse().map_err(io::Error::other)?),
        b'f' => Value::Float(text.parse().map_err(io::Error::other)?),
        b'd' => Value::Decimal(text),
        b't' => Value::DateTime(text),
        _ => Value::Text(text),
    })
}
