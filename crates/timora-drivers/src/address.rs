//! What addresses such as `mongodb://…` and `mysql://…` have in common.
//!
//! No error repeats any of the text, because it can contain a password.

use percent_encoding::percent_decode_str;

/// Reads `host:port`. An IPv6 address comes back in brackets.
pub(crate) fn host_and_port(text: &str) -> Result<(String, Option<u16>), &'static str> {
    // An IPv6 address has colons of its own, so it needs brackets for a port.
    let (host, port) = match text.rfind(':') {
        Some(_) if !text.starts_with('[') && text.matches(':').count() > 1 => {
            return Ok((format!("[{text}]"), None));
        }
        Some(colon) if !text.ends_with(']') => (&text[..colon], Some(&text[colon + 1..])),
        _ => (text, None),
    };
    if host.is_empty() {
        return Err("Enter a server.");
    }
    let port = match port.map(str::parse::<u16>) {
        Some(Ok(port)) if port > 0 => Some(port),
        Some(_) => return Err("The part after the colon is not a port from 1 to 65535."),
        None => None,
    };
    Ok((host.to_owned(), port))
}

/// What Atlas writes in the place of a password, such as `<db_password>`.
pub(crate) fn is_placeholder(text: &str) -> bool {
    let stars = !text.is_empty() && text.chars().all(|character| character == '*');
    text.is_empty() || stars || text.starts_with('<') && text.ends_with('>')
}

pub(crate) fn decoded(text: &str) -> Result<String, String> {
    let error = "The address has a % that is not part of a code. Write it as %25.";
    // The decoder leaves a wrong code as it is.
    let valid = text.split('%').skip(1).all(|code| {
        let code = code.as_bytes().get(..2);
        code.is_some_and(|code| code.iter().all(u8::is_ascii_hexdigit))
    });
    match percent_decode_str(text).decode_utf8() {
        Ok(text) if valid => Ok(text.into_owned()),
        _ => Err(error.into()),
    }
}

/// The options after the question mark.
pub(crate) fn pairs(options: &str) -> impl Iterator<Item = (&str, &str)> {
    let options = options.split('&').map(str::trim);
    options
        .filter(|option| !option.is_empty())
        .map(|option| option.split_once('=').unwrap_or((option, "")))
}
