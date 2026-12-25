//! The ways to write a server and a connection string that Microsoft's tools
//! accept.

use std::iter::Peekable;

use timora_core::{ConnectionString, MongoDbSettings};

/// Splits `tcp:host,port`. No error repeats the text, because it can be a
/// connection string that got into the wrong field.
pub(super) fn server(text: &str) -> Result<(String, Option<u16>), &'static str> {
    let text = text.trim();
    if text.contains([';', '=']) {
        return Err("This is not the name of a server.");
    }
    let text = match text.split_once(':') {
        Some((protocol, rest)) if protocol.trim().eq_ignore_ascii_case("tcp") => rest,
        Some((protocol, _))
            if ["np", "lpc", "admin"]
                .iter()
                .any(|other| protocol.trim().eq_ignore_ascii_case(other)) =>
        {
            return Err("Timora can only connect through TCP.");
        }
        _ => text,
    };
    let (name, port) = match text.split_once(',') {
        Some((name, port)) => match port.trim().parse::<u16>() {
            Ok(port) if port > 0 => (name, Some(port)),
            _ => return Err("The part after the comma is not a port from 1 to 65535."),
        },
        None => (text, None),
    };
    let name = match name.split_once('\\') {
        // The port says which instance it is.
        Some((name, _)) if port.is_some() => name,
        Some(_) => return Err("Timora cannot look up a named instance. Enter its port instead."),
        None => name,
    };
    match name.trim() {
        "" => Err("Enter a server."),
        "." | "(local)" => Ok(("localhost".into(), port)),
        name => Ok((name.into(), port)),
    }
}

/// Reads an ADO.NET connection string. `None` if the text names no server.
pub(super) fn connection_string(text: &str) -> Option<Result<ConnectionString, String>> {
    let names_server = text.split(';').any(|part| {
        part.split_once('=')
            .is_some_and(|(key, _)| Setting::of(key) == Setting::Server)
    });
    names_server.then(|| read(text))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Setting {
    Server,
    Database,
    User,
    Password,
    TrustCertificate,
    Encrypt,
    Timeout,
    WindowsSignIn,
    Authentication,
    Odbc,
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
            .filter(|character| !character.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect();
        match key.as_str() {
            "server" | "datasource" | "address" | "addr" | "networkaddress" => Self::Server,
            "database" | "initialcatalog" => Self::Database,
            "userid" | "uid" | "user" => Self::User,
            "password" | "pwd" => Self::Password,
            "trustservercertificate" => Self::TrustCertificate,
            "encrypt" => Self::Encrypt,
            "connectiontimeout" | "connecttimeout" | "timeout" => Self::Timeout,
            "integratedsecurity" | "trusted_connection" => Self::WindowsSignIn,
            "authentication" => Self::Authentication,
            "driver" | "dsn" | "provider" => Self::Odbc,
            "applicationintent" => Self::Unsupported("Application Intent"),
            "attachdbfilename" | "extendedproperties" | "initialfilename" => {
                Self::Unsupported("AttachDbFilename")
            }
            "columnencryptionsetting" => Self::Unsupported("Column Encryption Setting"),
            "failoverpartner" => Self::Unsupported("Failover Partner"),
            "hostnameincertificate" => Self::Unsupported("Host Name In Certificate"),
            "servercertificate" => Self::Unsupported("Server Certificate"),
            "userinstance" => Self::Unsupported("User Instance"),
            "app"
            | "applicationname"
            | "asynchronousprocessing"
            | "commandtimeout"
            | "connectionlifetime"
            | "connectionreset"
            | "connectretrycount"
            | "connectretryinterval"
            | "currentlanguage"
            | "enlist"
            | "language"
            | "loadbalancetimeout"
            | "maxpoolsize"
            | "minpoolsize"
            | "multipleactiveresultsets"
            | "multisubnetfailover"
            | "packetsize"
            | "persistsecurityinfo"
            | "poolblockingperiod"
            | "pooling"
            | "replication"
            | "transactionbinding"
            | "typesystemversion"
            | "workstationid"
            | "wsid" => Self::Harmless,
            _ => Self::Unknown,
        }
    }
}

fn read(text: &str) -> Result<ConnectionString, String> {
    let mut host = None;
    let mut result = ConnectionString {
        mongodb: MongoDbSettings::default(),
        host: String::new(),
        port: None,
        database: None,
        user: None,
        password: None,
        trust_server_certificate: false,
        notes: Vec::new(),
    };
    let (mut windows, mut unknown) = (false, 0);
    // The last one counts if something is there twice, so notes are added at
    // the end where that matters.
    for (key, value) in pairs(text)? {
        let filled = Some(value.clone()).filter(|value| !value.is_empty());
        match Setting::of(&key) {
            Setting::Server => host = filled,
            Setting::Database => result.database = filled,
            Setting::User => result.user = filled,
            Setting::Password => {
                result.password = filled
                    .filter(|password| !is_placeholder(password))
                    .map(Into::into);
            }
            Setting::TrustCertificate => result.trust_server_certificate = is_yes(&value),
            Setting::Encrypt if value.eq_ignore_ascii_case("strict") => result.notes.push(
                "Encrypt=Strict is not supported. Timora encrypts the connection in the usual way."
                    .into(),
            ),
            Setting::Encrypt if is_no(&value) => result.notes.push(
                "Encrypt=False is not supported. Timora always encrypts the connection.".into(),
            ),
            Setting::Timeout
                if value
                    .parse::<u32>()
                    .is_ok_and(|wait| wait == 0 || wait > 60) =>
            {
                result
                    .notes
                    .push("Timora waits at most 60 seconds for a connection.".into());
            }
            Setting::WindowsSignIn => windows = is_yes(&value),
            Setting::Authentication
                if !filled.as_deref().is_none_or(|method| {
                    let method = method.replace(' ', "").to_lowercase();
                    method == "sqlpassword" || method == "notspecified"
                }) =>
            {
                result.notes.push(
                    "The Authentication setting is not supported. Timora signs in with a SQL \
                     Server user name and password."
                        .into(),
                );
            }
            Setting::Odbc => {
                return Err(
                    "This connection string is for ODBC or OLE DB. Copy the one for \
                            ADO.NET instead."
                        .into(),
                );
            }
            Setting::Unsupported(name) if !value.eq_ignore_ascii_case("readwrite") => {
                result.notes.push(format!("{name} is not supported."));
            }
            // Not by name: a password with a semicolon and without quotes ends
            // up here in parts.
            Setting::Unknown => unknown += 1,
            Setting::Encrypt
            | Setting::Timeout
            | Setting::Authentication
            | Setting::Unsupported(_)
            | Setting::Harmless => {}
        }
    }
    if windows {
        result.notes.push(
            "Signing in with Windows (Integrated Security) is not supported. Enter a SQL Server \
             user name and password."
                .into(),
        );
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
    let host = host.ok_or("The connection string has no server.")?;
    match server(&host) {
        Ok((name, port)) => {
            result.host = name;
            result.port = port;
        }
        // Everything else is still worth filling in. The form asks for the rest.
        Err(problem) => {
            result.host = host;
            result.notes.push(problem.into());
        }
    }
    Ok(result)
}

fn is_yes(value: &str) -> bool {
    ["true", "yes", "sspi", "1"]
        .iter()
        .any(|yes| value.eq_ignore_ascii_case(yes))
}

fn is_no(value: &str) -> bool {
    ["false", "no", "optional", "0"]
        .iter()
        .any(|no| value.eq_ignore_ascii_case(no))
}

/// Tools hide a password with stars, and Azure's website has a text such as
/// `{your_password}` in its place.
fn is_placeholder(password: &str) -> bool {
    let is_mask = |character| matches!(character, '*' | '•' | '●');
    let is_name = [('{', '}'), ('<', '>'), ('[', ']')]
        .iter()
        .any(|(open, close)| {
            password
                .strip_prefix(*open)
                .and_then(|rest| rest.strip_suffix(*close))
                .is_some_and(|name| name.to_lowercase().contains("password"))
        });
    is_name || password.chars().all(is_mask)
}

/// The settings in order. Values can be in quotes of either kind, which are
/// doubled inside, and `==` in a name stands for one `=`.
fn pairs(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut pairs = Vec::new();
    let mut rest = text.chars().peekable();
    loop {
        while rest
            .next_if(|next| next.is_whitespace() || *next == ';' || *next == '\0')
            .is_some()
        {}
        if rest.peek().is_none() {
            return Ok(pairs);
        }
        // Says where and not what, which could be a part of the password.
        let position = pairs.len() + 1;
        let key = key(&mut rest).ok_or_else(|| {
            format!(
                "Setting {position} of the connection string has no “=”. A value that contains a \
                 semicolon has to be in quotes."
            )
        })?;
        let value = value(&mut rest).ok_or_else(|| {
            format!("The quotes around setting {position} of the connection string are not right.")
        })?;
        pairs.push((key, value));
    }
}

fn key(rest: &mut Peekable<impl Iterator<Item = char>>) -> Option<String> {
    let mut key = String::new();
    loop {
        match rest.next()? {
            '=' if rest.next_if_eq(&'=').is_none() => break,
            ';' => return None,
            other => key.push(other),
        }
    }
    let key = key.trim();
    (!key.is_empty()).then(|| key.to_owned())
}

fn value(rest: &mut Peekable<impl Iterator<Item = char>>) -> Option<String> {
    let blank = |next: &char| next.is_whitespace();
    while rest.next_if(blank).is_some() {}
    let mut value = String::new();
    if let Some(quote) = rest.next_if(|next| matches!(next, '"' | '\'')) {
        loop {
            match rest.next()? {
                next if next == quote && rest.next_if_eq(&quote).is_none() => break,
                next => value.push(next),
            }
        }
        while rest.next_if(blank).is_some() {}
        return matches!(rest.next(), None | Some(';')).then_some(value);
    }
    while let Some(next) = rest.next_if(|next| *next != ';') {
        value.push(next);
    }
    Some(value.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;

    #[test]
    fn a_server_can_have_a_protocol_and_a_port() {
        for (text, host, port) in [
            ("db.example.com", "db.example.com", None),
            (" tcp:db.example.com ", "db.example.com", None),
            ("db.example.com,14330", "db.example.com", Some(14330)),
            ("TCP: db.example.com , 1433", "db.example.com", Some(1433)),
            (
                "tcp:db.example.com\\SALES,1444",
                "db.example.com",
                Some(1444),
            ),
            ("(local)", "localhost", None),
            (".,1444", "localhost", Some(1444)),
            ("::1", "::1", None),
        ] {
            assert_eq!(server(text), Ok((host.into(), port)), "{text}");
        }
        for text in [
            "",
            "tcp:",
            ",1433",
            "host,",
            "host,0",
            "host,99999",
            "host\\SALES",
            "np:host",
            "Server=host;Password=x",
        ] {
            assert!(server(text).is_err(), "{text}");
        }
    }

    fn parse(text: &str) -> ConnectionString {
        connection_string(text).unwrap().unwrap()
    }

    fn password(text: &str) -> Option<String> {
        let password = parse(&format!("Server=host;{text}")).password?;
        Some(password.expose_secret().to_owned())
    }

    #[test]
    fn the_string_of_the_azure_website_is_understood() {
        let read = parse(
            "Server=tcp:shop.database.example.com,1433;Initial Catalog=orders;Persist Security \
             Info=False;User ID=reader;Password={your_password};MultipleActiveResultSets=False;\
             Encrypt=True;TrustServerCertificate=False;Connection Timeout=60;",
        );
        assert_eq!(read.host, "shop.database.example.com");
        assert_eq!(read.port, Some(1433));
        assert_eq!(read.database.as_deref(), Some("orders"));
        assert_eq!(read.user.as_deref(), Some("reader"));
        assert!(read.password.is_none(), "it is a placeholder");
        assert!(!read.trust_server_certificate);
        assert_eq!(read.notes, [""; 0]);
    }

    #[test]
    fn names_have_synonyms_and_any_case() {
        let read = parse(
            "data source = host ;\n DATABASE=orders; uid=reader; pwd=x; Trust Server Certificate=yes",
        );
        assert_eq!((read.host.as_str(), read.port), ("host", None));
        assert_eq!(read.database.as_deref(), Some("orders"));
        assert_eq!(read.user.as_deref(), Some("reader"));
        assert!(read.password.is_some() && read.trust_server_certificate);
        assert_eq!(parse("Server=a;Server=b").host, "b", "the last one counts");
    }

    #[test]
    fn a_password_can_contain_anything() {
        for (text, expected) in [
            ("Password=a=b==c", "a=b==c"),
            ("Password=\"a;b\"", "a;b"),
            ("Password='a;b\"c' ; Encrypt=True", "a;b\"c"),
            ("Password=\"say \"\"hi\"\"; now\"", "say \"hi\"; now"),
            ("Password='it''s'", "it's"),
            ("Password=\" spaces \"", " spaces "),
            ("Password=  trimmed  ", "trimmed"),
            ("Password=it's", "it's"),
            ("Password={curly}", "{curly}"),
            ("Password=şifre", "şifre"),
        ] {
            assert_eq!(password(text).as_deref(), Some(expected), "{text}");
        }
        for text in [
            "",
            "Password=",
            "Password=******",
            "Password=••••",
            "Pwd=<password>",
        ] {
            assert_eq!(password(text), None, "{text}");
        }
    }

    #[test]
    fn what_is_not_supported_is_said() {
        for (text, note) in [
            ("Integrated Security=SSPI", "Signing in with Windows"),
            ("Trusted_Connection=True", "Signing in with Windows"),
            ("Authentication=Active Directory Default", "Authentication"),
            ("Encrypt=False", "always encrypts"),
            ("Encrypt=Strict", "Strict"),
            ("ApplicationIntent=ReadOnly", "Application Intent"),
            ("Connection Timeout=300", "60 seconds"),
            ("Something=1", "does not know one"),
        ] {
            let notes = parse(&format!("Server=host;{text}")).notes;
            assert!(
                matches!(notes.as_slice(), [found] if found.contains(note)),
                "{notes:?}"
            );
        }
        let instance = parse("Server=host\\SALES;User ID=reader");
        assert_eq!(instance.user.as_deref(), Some("reader"));
        assert!(instance.notes[0].contains("named instance"));
        for text in [
            "Integrated Security=False",
            "Authentication=Sql Password",
            "ApplicationIntent=ReadWrite",
        ] {
            assert_eq!(
                parse(&format!("Server=host;{text}")).notes,
                [""; 0],
                "{text}"
            );
        }
    }

    #[test]
    fn a_problem_does_not_repeat_the_text() {
        for text in [
            "Server=host;Password=secret;half",
            "Server=host;Password=\"secret;half",
            "Server=host;Password=\"secret\"half;",
            "Server=;Password=secret-half",
            "Driver={ODBC Driver 18 for SQL Server};Server=host;Pwd=secret-half",
        ] {
            let error = connection_string(text).unwrap().unwrap_err();
            assert!(
                !error.contains("secret") && !error.contains("half"),
                "{error}"
            );
        }
        let notes = parse("Server=host;Password=secret;half=1").notes;
        assert!(!notes.concat().contains("half"));
    }

    #[test]
    fn other_text_is_not_a_connection_string() {
        for text in ["", "db.example.com", "SELECT a = 1; SELECT 2", "Password=x"] {
            assert!(connection_string(text).is_none(), "{text}");
        }
    }
}
