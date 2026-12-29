//! Server names and connection strings.

use timora_core::{ConnectionString, MongoDbSettings};

use crate::address::{decoded, host_and_port, is_placeholder, pairs};

/// With what Java programs write in front.
const SCHEMES: &[&str] = &["mysql://", "mariadb://", "jdbc:mysql://", "jdbc:mariadb://"];

/// Reads `host:port`. No error repeats the text, because it can be a connection string that got
/// into the wrong field.
pub(super) fn server(text: &str) -> Result<(String, Option<u16>), &'static str> {
    let text = text.trim();
    if text.contains(['/', '@', '?', '=', ';', ' ', ',']) {
        return Err("This is not the name of a server.");
    }
    host_and_port(text)
}

/// Reads a connection string. `None` if the text is something else.
pub(super) fn connection_string(text: &str) -> Option<Result<ConnectionString, String>> {
    let text = text.trim();
    let mut schemes = SCHEMES.iter();
    schemes.find_map(|scheme| {
        let start = text.get(..scheme.len())?;
        let rest = text.get(scheme.len()..)?;
        start.eq_ignore_ascii_case(scheme).then(|| read(rest))
    })
}

/// No error repeats any of the text.
fn read(text: &str) -> Result<ConnectionString, String> {
    let (address, options) = text.split_once('?').unwrap_or((text, ""));
    if options.contains('@') && !address.contains('@') {
        return Err(
            "The user name or password has a character that must be written as its code: \
             %3F for a question mark, %40 for an at sign."
                .into(),
        );
    }
    let (credentials, address) = match address.rsplit_once('@') {
        Some((credentials, address)) => (Some(credentials), address),
        None => (None, address),
    };
    let (mut user, mut password) = match credentials {
        Some(credentials) => {
            let (user, password) = credentials.split_once(':').unwrap_or((credentials, ""));
            (decoded(user)?, decoded(password)?)
        }
        None => (String::new(), String::new()),
    };
    let (host, database) = address.split_once('/').unwrap_or((address, ""));
    let (host, port) = server(host)?;

    let mut notes = Vec::new();
    let mut trust = false;
    let mut unknown = 0;
    for (key, value) in pairs(options) {
        // `ssl-mode`, `ssl_mode` and `sslMode` are the same.
        let key = key.to_ascii_lowercase().replace(['-', '_'], "");
        let value = decoded(value)?;
        let is = |other: &str| value.eq_ignore_ascii_case(other);
        match key.as_str() {
            "user" => user = value,
            "password" => password = value,
            "trustservercertificate" => trust |= is("true"),
            "verifyservercertificate" => trust |= is("false"),
            "sslmode" if is("disabled") || is("disable") => notes.push(ALWAYS_ENCRYPTED.into()),
            "usessl" | "ssl" if is("false") => notes.push(ALWAYS_ENCRYPTED.into()),
            // Timora always asks for it and checks the certificate, which is more than some of
            // these want.
            "sslmode" | "usessl" | "ssl" | "requiressl" => {}
            "sslca" | "sslcert" | "sslkey" => notes.push(
                "Timora cannot use certificates from files. It checks the server with those that \
                 your system trusts."
                    .into(),
            ),
            "socket" | "unixsocket" => {
                notes.push("Timora can only connect through TCP.".into());
            }
            "allowmultiqueries"
            | "allowpublickeyretrieval"
            | "autoreconnect"
            | "characterencoding"
            | "charset"
            | "collation"
            | "connecttimeout"
            | "servertimezone"
            | "sockettimeout"
            | "useunicode" => {}
            _ => unknown += 1,
        }
    }
    notes.dedup();
    if unknown > 0 {
        // The name could be part of a password that is not written correctly.
        notes.push(match unknown {
            1 => "One option is not known to Timora and was left out.".into(),
            _ => format!("{unknown} options are not known to Timora and were left out."),
        });
    }
    Ok(ConnectionString {
        host,
        port,
        database: Some(decoded(database)?).filter(|database| !database.is_empty()),
        user: Some(user).filter(|user| !is_placeholder(user)),
        password: Some(password)
            .filter(|password| !is_placeholder(password))
            .map(Into::into),
        trust_server_certificate: trust,
        mongodb: MongoDbSettings::default(),
        notes,
    })
}

const ALWAYS_ENCRYPTED: &str =
    "The address turns encryption off, but Timora only connects with it.";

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
            (" db.example.com:3307 ", "db.example.com", Some(3307)),
            ("::1", "[::1]", None),
            ("[::1]:5", "[::1]", Some(5)),
        ] {
            assert_eq!(server(text), Ok((host.to_owned(), port)), "{text}");
        }
        for text in ["", "a:x", "a,b", "mysql://a", "u:p@a", "a b"] {
            assert!(server(text).is_err(), "{text}");
        }
    }

    #[test]
    fn reads_an_address() {
        let found = read("mysql://reader:p%40s:s@db.example.com:3307/shop?ssl-mode=REQUIRED");
        assert_eq!((&*found.host, found.port), ("db.example.com", Some(3307)));
        assert_eq!(found.user.as_deref(), Some("reader"));
        assert_eq!(found.password.unwrap().expose_secret(), "p@s:s");
        assert_eq!(found.database.as_deref(), Some("shop"));
        assert!(!found.trust_server_certificate);
        assert_eq!(found.notes, [""; 0]);

        let found = read("MariaDB://localhost");
        assert_eq!((&*found.host, found.port), ("localhost", None));
        assert!(found.user.is_none() && found.password.is_none() && found.database.is_none());
    }

    #[test]
    fn reads_the_address_of_a_java_program() {
        let found = read(
            "jdbc:mysql://a/shop?user=me&password=se%26cret&useSSL=false&trustServerCertificate=true&x=1",
        );
        assert_eq!(found.user.as_deref(), Some("me"));
        assert_eq!(found.password.unwrap().expose_secret(), "se&cret");
        assert!(found.trust_server_certificate);
        assert_eq!(found.notes.len(), 2);
    }

    #[test]
    fn nothing_of_the_text_is_repeated() {
        let found = read("mysql://u:<password>@a/?secret=1&sslCa=secret");
        assert!(found.password.is_none());
        assert!(!found.notes.join(" ").contains("secret"));
        for text in [
            "mysql://user:50%secret@a/",
            "mysql://user:se?cret@a/",
            "mysql://user:secret@/",
            "mysql://user:secret@a:b/",
        ] {
            let error = connection_string(text).unwrap().unwrap_err();
            assert!(!error.contains("cret"), "{error}");
        }
        for text in ["Server=a;Database=b", "mongodb://a", "é", ""] {
            assert!(connection_string(text).is_none(), "{text}");
        }
    }
}
