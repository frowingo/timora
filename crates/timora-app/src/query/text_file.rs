//! Reads and writes text files that the user chooses.
//!
//! All functions wait for the disk, so they must not run on the UI thread.
//! Errors are meant for the user.

use std::{
    fs,
    io::{self, Read as _, Write as _},
    path::Path,
    time::UNIX_EPOCH,
};

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::Encoding;
use gpui_kit::component::Rope;
use serde::{Deserialize, Serialize};

/// The editor handles more, but not without pauses.
pub const MAX_SIZE: u64 = 10 * 1024 * 1024;
const BYTE_ORDER_MARK: &str = "\u{feff}";

/// Tells whether another program has changed a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    size: u64,
    /// Nanoseconds since 1970, if the file system knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modified: Option<u64>,
}

impl Stamp {
    pub fn of(file: &fs::Metadata) -> Self {
        let modified = file.modified().ok();
        let since = modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Self {
            size: file.len(),
            modified: since.and_then(|time| u64::try_from(time.as_nanos()).ok()),
        }
    }
}

#[derive(Debug)]
pub struct Contents {
    pub text: String,
    pub stamp: Stamp,
    /// It began with a mark that some programs need to read it correctly.
    pub marked: bool,
    /// Its encoding, if that is not UTF-8.
    pub encoding: Option<&'static str>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outside {
    Unchanged,
    Changed,
    Missing,
}

/// Why a file cannot be edited here.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// It could not be read at all.
    Unreadable(String),
    TooLarge,
    /// Something else, or damaged, or in an unknown encoding.
    NotText,
}

/// The first bytes of a file, up to the limit, and its size.
pub fn start(path: &Path) -> Result<(Vec<u8>, u64), String> {
    let (bytes, about) = read_up_to(path, MAX_SIZE)?;
    Ok((bytes, about.len()))
}

fn read_up_to(path: &Path, limit: u64) -> Result<(Vec<u8>, fs::Metadata), String> {
    // Opening something else, such as a pipe, could wait for ever.
    let about = fs::metadata(path).map_err(text_of)?;
    if !about.is_file() {
        return Err(match about.is_dir() {
            true => "It is a folder.".into(),
            false => "It is not a file.".into(),
        });
    }
    let file = fs::File::open(path).map_err(text_of)?;
    let about = file.metadata().map_err(text_of)?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).map_err(text_of)?;
    Ok((bytes, about))
}

pub fn read(path: &Path) -> Result<Contents, Refused> {
    let (bytes, about) = read_up_to(path, MAX_SIZE + 1).map_err(Refused::Unreadable)?;
    if bytes.len() as u64 > MAX_SIZE {
        return Err(Refused::TooLarge);
    }
    let (text, marked, encoding) = decode(bytes).ok_or(Refused::NotText)?;
    Ok(Contents {
        text,
        stamp: Stamp::of(&about),
        marked,
        encoding,
    })
}

/// The text at the start of a file, which can end within a character.
pub fn text_of_start(mut bytes: Vec<u8>) -> Option<String> {
    let wide = match Encoding::for_bom(&bytes) {
        Some((encoding, _)) if encoding == encoding_rs::UTF_16LE => Some(1),
        Some((encoding, _)) if encoding == encoding_rs::UTF_16BE => Some(0),
        _ => None,
    };
    if let Some(high) = wide {
        bytes.truncate(bytes.len() / 2 * 2);
        // The first half of a character of four bytes.
        let last = bytes.len().checked_sub(2).map(|last| bytes[last + high]);
        if last.is_some_and(|byte| (0xd8..0xdc).contains(&byte)) {
            bytes.truncate(bytes.len() - 2);
        }
    } else if let Err(error) = std::str::from_utf8(&bytes)
        && error.error_len().is_none()
    {
        bytes.truncate(error.valid_up_to());
    }
    decode(bytes).map(|(text, ..)| text)
}

/// The text, whether it was marked, and its encoding if that is not UTF-8.
fn decode(bytes: Vec<u8>) -> Option<(String, bool, Option<&'static str>)> {
    if let Some((encoding, length)) = Encoding::for_bom(&bytes) {
        let text = encoding.decode_without_bom_handling_and_without_replacement(&bytes[length..]);
        let text = text?.into_owned();
        if text.contains('\0') {
            return None;
        }
        let other = (encoding != encoding_rs::UTF_8).then(|| encoding.name());
        return Some((text, true, other));
    }
    if bytes.contains(&0) {
        return None;
    }
    let bytes = match String::from_utf8(bytes) {
        Ok(text) => return Some((text, false, None)),
        Err(error) => error.into_bytes(),
    };
    let control = |byte: &u8| *byte < 0x20 && !b"\t\n\r\x0c\x1b".contains(byte);
    if bytes.iter().any(control) {
        return None;
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(&bytes, true);
    // Prefers a Turkish encoding when the text alone does not decide it.
    let encoding = detector.guess(Some(b"tr"), Utf8Detection::Deny);
    let text = encoding.decode_without_bom_handling_and_without_replacement(&bytes);
    Some((text?.into_owned(), false, Some(encoding.name())))
}

pub fn compare(path: &Path, stamp: &Stamp) -> Outside {
    match fs::metadata(path) {
        Ok(found) if Stamp::of(&found) == *stamp => Outside::Unchanged,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Outside::Missing,
        // If it cannot be read, writing it says why.
        _ => Outside::Changed,
    }
}

/// Replaces the file in one step, so a failure leaves it as it was. Always
/// UTF-8, with the text exactly as it is.
pub fn write(path: &Path, text: &Rope, marked: bool) -> Result<Stamp, String> {
    let existing = fs::metadata(path).ok();
    let permissions = existing.map(|found| found.permissions());
    // Moving a file to its place would ignore that it is protected.
    if permissions.as_ref().is_some_and(fs::Permissions::readonly) {
        return Err("The file is read-only.".into());
    }
    // Keeps a link and changes the file it leads to.
    let place = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let folder = place.parent().unwrap_or(Path::new("."));
    let write = || -> io::Result<Stamp> {
        let mut file = io::BufWriter::new(super::export::temporary_file(folder)?);
        if marked {
            file.write_all(BYTE_ORDER_MARK.as_bytes())?;
        }
        for chunk in text.chunks() {
            file.write_all(chunk.as_bytes())?;
        }
        let file = file.into_inner().map_err(io::IntoInnerError::into_error)?;
        if let Some(permissions) = permissions {
            file.as_file().set_permissions(permissions)?;
        }
        file.as_file().sync_all()?;
        let file = file.persist(&place).map_err(|error| error.error)?;
        Ok(Stamp::of(&file.metadata()?))
    };
    write().map_err(text_of)
}

fn text_of(error: io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "It does not exist.".into(),
        io::ErrorKind::PermissionDenied => "Access was denied.".into(),
        _ => format!("{error}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_bytes(bytes: &[u8]) -> Result<Contents, Refused> {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.txt");
        fs::write(&path, bytes).unwrap();
        read(&path)
    }

    #[test]
    fn reads_common_encodings() {
        let text = "Müşteri şikâyeti: ığdır, İstanbul, ÇÖĞÜŞ\r\nikinci satır\n";
        let plain = read_bytes(text.as_bytes()).unwrap();
        assert_eq!((plain.text.as_str(), plain.marked), (text, false));
        assert_eq!(plain.encoding, None);

        let marked = read_bytes(format!("\u{feff}{text}").as_bytes()).unwrap();
        assert_eq!((marked.text.as_str(), marked.marked), (text, true));
        assert_eq!(marked.encoding, None);

        let (turkish, _, lost) = encoding_rs::WINDOWS_1254.encode(text);
        assert!(!lost);
        let turkish = read_bytes(&turkish).unwrap();
        assert_eq!(turkish.text, text);
        assert_eq!(turkish.encoding, Some("windows-1254"));

        // What SQL Server Management Studio calls Unicode.
        let wide = std::iter::once(0xfeff).chain(text.encode_utf16());
        let wide: Vec<u8> = wide.flat_map(u16::to_le_bytes).collect();
        let wide = read_bytes(&wide).unwrap();
        assert_eq!((wide.text.as_str(), wide.marked), (text, true));
        assert_eq!(wide.encoding, Some("UTF-16LE"));
    }

    #[test]
    fn refuses_what_is_not_text() {
        let error = |bytes: &[u8]| read_bytes(bytes).unwrap_err();
        assert_eq!(error(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"), Refused::NotText);
        assert_eq!(error(b"abc\0def"), Refused::NotText);
        assert_eq!(error(b"\xff\xfea\0\0\0"), Refused::NotText);
        assert_eq!(error(b"\xff\x01\x02\x03"), Refused::NotText);
        assert_eq!(error(&vec![b'a'; MAX_SIZE as usize + 1]), Refused::TooLarge);
        assert!(read_bytes(&vec![b'a'; MAX_SIZE as usize]).is_ok());

        let folder = tempfile::tempdir().unwrap();
        let unreadable = |text: &str| Refused::Unreadable(text.into());
        assert_eq!(
            read(folder.path()).unwrap_err(),
            unreadable("It is a folder.")
        );
        let missing = folder.path().join("missing");
        assert_eq!(
            read(&missing).unwrap_err(),
            unreadable("It does not exist.")
        );
    }

    #[test]
    fn the_start_of_a_text_can_end_anywhere() {
        let text = "aş😀";
        for end in 0..=text.len() {
            let start = text_of_start(text.as_bytes()[..end].to_vec()).unwrap();
            assert!(text.starts_with(&start), "{end}: {start}");
        }
        let wide = std::iter::once(0xfeff).chain(text.encode_utf16());
        let wide: Vec<u16> = wide.collect();
        for bytes in [u16::to_le_bytes, u16::to_be_bytes] {
            let wide: Vec<u8> = wide.iter().flat_map(|unit| bytes(*unit)).collect();
            for end in 2..=wide.len() {
                let start = text_of_start(wide[..end].to_vec()).unwrap();
                assert!(text.starts_with(&start), "{end}: {start}");
            }
        }
    }

    #[test]
    fn writing_gives_back_the_same_bytes() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.sql");
        for bytes in ["a\r\nb\nş\r", "\u{feff}a\r\n", "", "no end"] {
            fs::write(&path, bytes).unwrap();
            let read = read(&path).unwrap();
            let stamp = write(&path, &Rope::from(read.text), read.marked).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
            assert_eq!(compare(&path, &stamp), Outside::Unchanged);
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn notices_changes_by_others() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.sql");
        let stamp = write(&path, &Rope::from("one"), false).unwrap();
        fs::write(&path, "other").unwrap();
        assert_eq!(compare(&path, &stamp), Outside::Changed);
        fs::remove_file(&path).unwrap();
        assert_eq!(compare(&path, &stamp), Outside::Missing);
    }

    #[cfg(unix)]
    #[test]
    fn writing_keeps_links_and_permissions() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let folder = tempfile::tempdir().unwrap();
        let (path, link) = (folder.path().join("a.sql"), folder.path().join("link.sql"));
        fs::write(&path, "one").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        symlink(&path, &link).unwrap();

        write(&link, &Rope::from("two"), false).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&path).unwrap(), "two");
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o440)).unwrap();
        let error = write(&path, &Rope::from("three"), false).unwrap_err();
        assert!(error.contains("read-only"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "two");
    }
}
