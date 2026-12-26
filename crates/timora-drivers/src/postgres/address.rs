//! Server names and the ways to write a connection string: an address that starts with
//! `postgresql://`, the `host=… dbname=…` of PostgreSQL's own tools, and the
//! `Host=…;Database=…` of .NET.

use percent_encoding::percent_decode_str;
use timora_core::{ConnectionString, MongoDbSettings};

const SCHEMES: [&str; 2] = ["postgresql://", "postgres://"];

/// Reads `host:port`. No error repeats the text, because it can be a connection
/// string that got into the wrong field.
pub(super) fn server(text: &str) -> Result<(String, Option<u16>), &'static str> {
    let text = text.trim();
    if text.starts_with('/') {
        return Err("Timora can only connect through TCP.");
    }
    if text.contains(['/', '@', '?', '=', ';', ' ']) {
        return Err("This is not the name of a server.");
    }
    if text.contains(',') {
        return Err("Enter only one server.");
    }
    // An IPv6 address has colons of its own, so it needs brackets for a port.
    let (host, port) = match text.strip_prefix('[') {
        Some(rest) => {
            let (host, rest) = rest
                .split_once(']')
                .ok_or("The bracket of this address is not closed.")?;
            match rest.strip_prefix(':') {
                Some(port) => (host, Some(port)),
                None if rest.is_empty() => (host, None),
                None => return Err("This is not the name of a server."),
            }
        }
        None if text.matches(':').count() > 1 => (text, None),
        None => match text.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        },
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

/// Reads a connection string. `None` if the text is something else.
pub(super) fn connection_string(text: &str) -> Option<Result<ConnectionString, String>> {
    let text = text.trim();
    if let Some(rest) = SCHEMES.iter().find_map(|scheme| text.strip_prefix(scheme)) {
        return Some(read_address(rest));
    }
    let looks_right = text.to_ascii_lowercase().contains("host");
    if !looks_right || text.contains("://") {
        return None;
    }
    // A password can have a semicolon in either way to write it. What was read in the
    // wrong way then has the rest of the text as its host.
    let looks_read = |pairs: &Vec<(String, String)>| {
        let mut hosts = pairs
            .iter()
            .filter(|(key, _)| Setting::of(key) == Setting::Host)
            .peekable();
        hosts.peek().is_some() && hosts.all(|(_, host)| !host.contains([';', '=']))
    };
    let pairs = dotnet_pairs(text)
        .filter(looks_read)
        .or_else(|| libpq_pairs(text).filter(looks_read));
    pairs.map(read)
}

/// No error repeats any of the text.
fn read_address(text: &str) -> Result<ConnectionString, String> {
    let (address, options) = text.split_once('?').unwrap_or((text, ""));
    if options.contains('@') && !address.contains('@') {
        return Err(
            "The user name or password has a character that must be written as its code: \
                    %3F for a question mark, %40 for an at sign."
                .into(),
        );
    }
    let mut pairs = Vec::new();
    let mut add = |key: &str, value: &str| -> Result<(), String> {
        pairs.push((key.to_owned(), decoded(value)?));
        Ok(())
    };
    let address = match address.rsplit_once('@') {
        Some((credentials, address)) => {
            match credentials.split_once(':') {
                Some((user, password)) => {
                    add("user", user)?;
                    add("password", password)?;
                }
                None => add("user", credentials)?,
            }
            address
        }
        None => address,
    };
    let (host, database) = address.split_once('/').unwrap_or((address, ""));
    add("host", host)?;
    add("dbname", database)?;
    for option in options.split('&').filter(|option| !option.is_empty()) {
        let (key, value) = option.split_once('=').unwrap_or((option, ""));
        add(key, value)?;
    }
    read(pairs)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Setting {
    Host,
    Port,
    Database,
    User,
    Password,
    Encryption,
    TrustCertificate,
    /// It would change what the connection does, and Timora has no such thing.
    Unsupported(&'static str),
    /// It makes no difference to Timora.
    Harmless,
    Unknown,
}

impl Setting {
    fn of(key: &str) -> Self {
        let key: String = key
            .chars()
            .filter(|character| !matches!(character, ' ' | '_'))
            .flat_map(char::to_lowercase)
            .collect();
        match key.as_str() {
            "host" | "hostaddr" => Self::Host,
            "port" => Self::Port,
            "dbname" | "database" | "db" => Self::Database,
            "user" | "username" | "userid" | "uid" => Self::User,
            "password" | "pwd" => Self::Password,
            "sslmode" => Self::Encryption,
            "trustservercertificate" => Self::TrustCertificate,
            "options" => Self::Unsupported("Options for the session"),
            "searchpath" | "currentschema" => Self::Unsupported("A search path"),
            "passfile" | "service" | "servicefile" => {
                Self::Unsupported("A file with the password or the connection")
            }
            "sslrootcert" | "rootcertificate" => {
                Self::Unsupported("A certificate authority of your own")
            }
            "sslcert" | "sslkey" | "sslpassword" | "sslcertificate" => {
                Self::Unsupported("Signing in with a certificate")
            }
            "integratedsecurity" | "krbsrvname" | "gsslib" | "kerberosservicename" => {
                Self::Unsupported("Signing in with Kerberos or Windows")
            }
            "targetsessionattrs" => Self::Unsupported("Choosing between several servers"),
            "applicationname"
            | "channelbinding"
            | "clientencoding"
            | "commandtimeout"
            | "connecttimeout"
            | "connectionidlelifetime"
            | "connectionlifetime"
            | "fallbackapplicationname"
            | "gssencmode"
            | "includeerrordetail"
            | "keepalive"
            | "keepalives"
            | "keepalivescount"
            | "keepalivesidle"
            | "keepalivesinterval"
            | "maxautoprepare"
            | "maximumpoolsize"
            | "maxpoolsize"
            | "minimumpoolsize"
            | "minpoolsize"
            | "multiplexing"
            | "noresetonclose"
            | "persistsecurityinfo"
            | "pgbouncer"
            | "pooling"
            | "connectionlimit"
            | "sslcompression"
            | "sslnegotiation"
            | "sslsni"
            | "tcpkeepalive"
            | "timeout" => Self::Harmless,
            _ => Self::Unknown,
        }
    }
}

fn read(pairs: Vec<(String, String)>) -> Result<ConnectionString, String> {
    let mut result = ConnectionString {
        host: String::new(),
        port: None,
        database: None,
        user: None,
        password: None,
        trust_server_certificate: false,
        mongodb: MongoDbSettings::default(),
        notes: Vec::new(),
    };
    let mut unknown = 0;
    for (key, value) in pairs {
        let filled = Some(value.clone()).filter(|value| !value.is_empty());
        match Setting::of(&key) {
            Setting::Host => result.host = value,
            Setting::Port => match value.trim().parse::<u16>() {
                Ok(port) if port > 0 => result.port = Some(port),
                _ => return Err("The port is not a number from 1 to 65535.".into()),
            },
            Setting::Database => result.database = filled,
            Setting::User => result.user = filled,
            Setting::Password => {
                result.password = filled
                    .filter(|password| !is_placeholder(password))
                    .map(Into::into);
            }
            // The others ask for no less than Timora does without them.
            Setting::Encryption => {
                result.trust_server_certificate |= value.eq_ignore_ascii_case("disable");
            }
            Setting::TrustCertificate => {
                result.trust_server_certificate |= value.eq_ignore_ascii_case("true");
            }
            Setting::Unsupported(what) => {
                let note = format!("{what} is not supported.");
                if filled.is_some() && !result.notes.contains(&note) {
                    result.notes.push(note);
                }
            }
            Setting::Harmless => {}
            // Not by name: it can be a part of a password that is not in quotes.
            Setting::Unknown => unknown += 1,
        }
    }
    match unknown {
        0 => {}
        1 => result
            .notes
            .push("Timora does not know one of the settings and left it out.".into()),
        _ => result.notes.push(format!(
            "Timora does not know {unknown} of the settings and left them out."
        )),
    }
    let (host, port) = server(&result.host)?;
    result.host = host;
    result.port = port.or(result.port);
    Ok(result)
}

/// `Key=Value;Key=Value`, with values in quotes that are doubled inside.
fn dotnet_pairs(text: &str) -> Option<Vec<(String, String)>> {
    let mut pairs = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches([';', ' ', '\n', '\r', '\t']);
        if rest.is_empty() {
            return Some(pairs);
        }
        let (key, after) = rest.split_once('=')?;
        let after = after.trim_start();
        let quote = after
            .chars()
            .next()
            .filter(|first| matches!(first, '\'' | '"'));
        let value = match quote {
            Some(quote) => {
                let mut value = String::new();
                let mut inside = after.char_indices().skip(1).peekable();
                let end = loop {
                    match inside.next()? {
                        (index, next) if next == quote => {
                            if inside.next_if(|(_, next)| *next == quote).is_none() {
                                break index + 1;
                            }
                            value.push(quote);
                        }
                        (_, next) => value.push(next),
                    }
                };
                rest = after.get(end..)?;
                value
            }
            None => {
                let (value, after) = after.split_once(';').unwrap_or((after, ""));
                rest = after;
                value.trim_end().to_owned()
            }
        };
        pairs.push((key.trim().to_owned(), value));
    }
}

/// `key=value key='a value'`, where a backslash hides the character after it.
fn libpq_pairs(text: &str) -> Option<Vec<(String, String)>> {
    let mut pairs = Vec::new();
    let mut rest = text.chars().peekable();
    loop {
        while rest.next_if(|next| next.is_whitespace()).is_some() {}
        if rest.peek().is_none() {
            return Some(pairs);
        }
        let mut key = String::new();
        loop {
            match rest.next()? {
                '=' => break,
                next => key.push(next),
            }
        }
        while rest.next_if(|next| next.is_whitespace()).is_some() {}
        let quoted = rest.next_if_eq(&'\'').is_some();
        let mut value = String::new();
        loop {
            match rest.next() {
                None if quoted => return None,
                None => break,
                Some('\\') => value.push(rest.next()?),
                Some('\'') if quoted => break,
                Some(next) if !quoted && next.is_whitespace() => break,
                Some(next) => value.push(next),
            }
        }
        pairs.push((key.trim().to_owned(), value));
    }
}

/// What websites write in the place of a password: `[YOUR-PASSWORD]`, `<password>`,
/// `{your_password}` or stars.
fn is_placeholder(password: &str) -> bool {
    let is_name = [('{', '}'), ('<', '>'), ('[', ']')]
        .iter()
        .any(|(open, close)| {
            password
                .strip_prefix(*open)
                .and_then(|rest| rest.strip_suffix(*close))
                .is_some_and(|name| name.to_lowercase().contains("password"))
        });
    is_name
        || password
            .chars()
            .all(|character| matches!(character, '*' | '•' | '●'))
}

fn decoded(text: &str) -> Result<String, String> {
    // The decoder leaves a wrong code as it is.
    let valid = text.split('%').skip(1).all(|code| {
        let code = code.as_bytes().get(..2);
        code.is_some_and(|code| code.iter().all(u8::is_ascii_hexdigit))
    });
    match percent_decode_str(text).decode_utf8() {
        Ok(text) if valid => Ok(text.into_owned()),
        _ => Err("The address has a % that is not part of a code. Write it as %25.".into()),
    }
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret as _;

    use super::*;

    fn read(text: &str) -> ConnectionString {
        connection_string(text).unwrap().unwrap()
    }

    #[test]
    fn reads_the_ways_to_write_a_server() {
        for (text, host, port) in [
            ("localhost", "localhost", None),
            (" db.example.com:5433 ", "db.example.com", Some(5433)),
            ("::1", "::1", None),
            ("[::1]", "::1", None),
            ("[::1]:5", "::1", Some(5)),
        ] {
            assert_eq!(server(text), Ok((host.to_owned(), port)), "{text}");
        }
        for text in [
            "",
            "a:",
            "a:0",
            "a:x",
            "a,b",
            "/tmp",
            "postgres://a",
            "[::1",
            "[::1]5",
        ] {
            assert!(server(text).is_err(), "{text}");
        }
    }

    #[test]
    fn reads_an_address() {
        let found = read(
            "postgresql://reader:p%40ss%2Fw@db.example.com:6543/sales?sslmode=require&channel_binding=require",
        );
        assert_eq!(found.host, "db.example.com");
        assert_eq!(found.port, Some(6543));
        assert_eq!(found.user.as_deref(), Some("reader"));
        assert_eq!(found.password.unwrap().expose_secret(), "p@ss/w");
        assert_eq!(found.database.as_deref(), Some("sales"));
        assert!(!found.trust_server_certificate);
        assert_eq!(found.notes, [""; 0]);

        let found = read("postgres://localhost?sslmode=disable");
        assert_eq!((found.port, found.database), (None, None));
        assert!(found.trust_server_certificate);
    }

    #[test]
    fn reads_the_other_ways_to_write_it() {
        for text in [
            r"host=db.example.com port=5433 dbname=sales user=reader password='it\'s; a'",
            "Host=db.example.com;Port=5433;Database=sales;Username=reader;Password='it''s; a'",
        ] {
            let found = read(text);
            assert_eq!(found.host, "db.example.com");
            assert_eq!(found.port, Some(5433));
            assert_eq!(found.database.as_deref(), Some("sales"));
            assert_eq!(found.user.as_deref(), Some("reader"));
            assert_eq!(found.password.unwrap().expose_secret(), "it's; a");
        }
        for text in [
            "Server=a;Database=b",
            "mongodb://localhost",
            "localhost",
            "the host is down",
            "Host=a;Password='without an end",
            "host",
        ] {
            assert!(connection_string(text).is_none(), "{text}");
        }
    }

    #[test]
    fn says_what_it_cannot_do_without_repeating_anything() {
        let found = read("host=a sslrootcert=/secret other=secret password=[YOUR-PASSWORD]");
        assert_eq!(found.notes.len(), 2);
        assert!(!found.notes.join(" ").contains("secret"));
        assert!(found.password.is_none());
        for text in [
            "postgres://user:50%secret@a/",
            "postgres://user:se?cret@a/",
            "postgres://user:secret@a,b/",
            "postgres://user:secret@/",
            "host=a port=secret",
        ] {
            let error = connection_string(text).unwrap().unwrap_err();
            assert!(
                !error.contains("secret") && !error.contains("cret@"),
                "{error}"
            );
        }
    }
}
