//! Server names, connection strings and the options in them.

use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use timora_core::{ConnectionOptions, ConnectionString, MongoDbSettings};

const PLAIN: &str = "mongodb://";
const SRV: &str = "mongodb+srv://";

/// Reads `host:port`, or several servers of a replica set with commas between
/// them. Those keep their ports in the name. No error repeats the text, because
/// it can be a connection string that got into the wrong field.
pub(super) fn server(text: &str) -> Result<(String, Option<u16>), &'static str> {
    let text = text.trim();
    if text.contains(['/', '@', '?', '=', ';', ' ']) {
        return Err("This is not the name of a server.");
    }
    let servers: Result<Vec<_>, _> = text.split(',').map(one_server).collect();
    match servers?.as_slice() {
        [(host, port)] => Ok((host.clone(), *port)),
        servers => {
            let servers = servers.iter().map(|(host, port)| match port {
                Some(port) => format!("{host}:{port}"),
                None => host.clone(),
            });
            Ok((servers.collect::<Vec<_>>().join(","), None))
        }
    }
}

fn one_server(text: &str) -> Result<(String, Option<u16>), &'static str> {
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

/// Reads a connection string. `None` if the text is something else.
pub(super) fn connection_string(text: &str) -> Option<Result<ConnectionString, String>> {
    let text = text.trim();
    match text.strip_prefix(SRV) {
        Some(rest) => Some(read(rest, true)),
        None => text.strip_prefix(PLAIN).map(|rest| read(rest, false)),
    }
}

/// No error repeats any of the text.
fn read(text: &str, srv: bool) -> Result<ConnectionString, String> {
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
    let (user, password) = match credentials {
        Some(credentials) => {
            let (user, password) = match credentials.split_once(':') {
                Some((user, password)) => (user, Some(password)),
                None => (credentials, None),
            };
            (Some(decoded(user)?), password.map(decoded).transpose()?)
        }
        None => (None, None),
    };
    let (hosts, database) = address.split_once('/').unwrap_or((address, ""));
    let (host, port) = server(hosts)?;
    if srv && (port.is_some() || host.contains(',')) {
        return Err("A mongodb+srv address has one name and no port.".into());
    }

    let mut notes = Vec::new();
    let mut settings = MongoDbSettings {
        srv,
        tls: srv,
        options: String::new(),
    };
    let mut kept = Vec::new();
    let mut trust = false;
    let mut unknown = 0;
    for (key, value) in pairs(options) {
        let on = value.eq_ignore_ascii_case("true");
        match Known::of(key, value) {
            Known::Tls => settings.tls = on,
            Known::Trust => trust |= on,
            Known::Kept(name) => kept.push(format!("{name}={value}")),
            Known::Harmless => {}
            Known::Unsupported(sentence) => notes.push(sentence.to_owned()),
            Known::Unknown => unknown += 1,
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
    // The database in the address is also where the user is stored, unless an
    // option or, with `mongodb+srv`, DNS says otherwise.
    let has_source = kept.iter().any(|option| option.starts_with("authSource="));
    if !srv && !database.is_empty() && user.is_some() && !has_source {
        kept.push(format!("authSource={database}"));
    }
    settings.options = kept.join("&");

    let password = password.filter(|password| !is_placeholder(password));
    Ok(ConnectionString {
        host,
        port,
        database: Some(decoded(database)?).filter(|database| !database.is_empty()),
        user: user.filter(|user| !user.is_empty() && !is_placeholder(user)),
        password: password.map(Into::into),
        trust_server_certificate: trust,
        mongodb: settings,
        notes,
    })
}

/// What Atlas writes in the place of a password, such as `<db_password>`.
fn is_placeholder(text: &str) -> bool {
    let stars = !text.is_empty() && text.chars().all(|character| character == '*');
    text.is_empty() || stars || text.starts_with('<') && text.ends_with('>')
}

fn decoded(text: &str) -> Result<String, String> {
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

fn pairs(options: &str) -> impl Iterator<Item = (&str, &str)> {
    let options = options.split('&').map(str::trim);
    options
        .filter(|option| !option.is_empty())
        .map(|option| option.split_once('=').unwrap_or((option, "")))
}

/// What Timora does with an option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Known {
    Tls,
    Trust,
    /// Goes to the driver, under this name.
    Kept(&'static str),
    /// It makes no difference to a tool that only reads.
    Harmless,
    /// A sentence for the user.
    Unsupported(&'static str),
    Unknown,
}

impl Known {
    fn of(key: &str, value: &str) -> Self {
        let on = value.eq_ignore_ascii_case("true");
        match key.to_ascii_lowercase().as_str() {
            "tls" | "ssl" => Self::Tls,
            "tlsinsecure" | "tlsallowinvalidcertificates" => Self::Trust,
            "authmechanism" if value.is_empty() || value.eq_ignore_ascii_case("default") => {
                Self::Harmless
            }
            "authmechanism" if value.to_ascii_uppercase().starts_with("SCRAM-SHA-") => {
                Self::Kept("authMechanism")
            }
            "authmechanism" | "authmechanismproperties" => Self::Unsupported(
                "Timora can only sign in with a user name and a password, not with a \
                 certificate, AWS, Kerberos, LDAP or OIDC.",
            ),
            "authsource" => Self::Kept("authSource"),
            "connecttimeoutms" => Self::Kept("connectTimeoutMS"),
            "directconnection" => Self::Kept("directConnection"),
            "heartbeatfrequencyms" => Self::Kept("heartbeatFrequencyMS"),
            "loadbalanced" => Self::Kept("loadBalanced"),
            "localthresholdms" => Self::Kept("localThresholdMS"),
            "maxstalenessseconds" => Self::Kept("maxStalenessSeconds"),
            "readconcernlevel" => Self::Kept("readConcernLevel"),
            "readpreference" => Self::Kept("readPreference"),
            "readpreferencetags" => Self::Kept("readPreferenceTags"),
            "replicaset" => Self::Kept("replicaSet"),
            "serverselectiontimeoutms" => Self::Kept("serverSelectionTimeoutMS"),
            "srvmaxhosts" => Self::Kept("srvMaxHosts"),
            "srvservicename" => Self::Kept("srvServiceName"),
            "tlscafile" => Self::Kept("tlsCAFile"),
            "tlsallowinvalidhostnames" if on => Self::Unsupported(
                "Timora cannot skip only the check of the server’s name \
                 (tlsAllowInvalidHostnames).",
            ),
            "tlscertificatekeyfile" | "tlscertificatekeyfilepassword" => {
                Self::Unsupported("Timora cannot show a certificate of its own to the server.")
            }
            "proxyhost" | "proxyport" | "proxyusername" | "proxypassword" => {
                Self::Unsupported("Timora cannot connect through a proxy.")
            }
            "adaptiveretries"
            | "appname"
            | "compressors"
            | "journal"
            | "maxadaptiveretries"
            | "maxconnecting"
            | "maxidletimems"
            | "maxpoolsize"
            | "minpoolsize"
            | "retryreads"
            | "retrywrites"
            | "servermonitoringmode"
            | "sockettimeoutms"
            | "timeoutms"
            | "tlsallowinvalidhostnames"
            | "tlsdisablecertificaterevocationcheck"
            | "tlsdisableocspendpointcheck"
            | "uuidrepresentation"
            | "w"
            | "waitqueuemultiple"
            | "waitqueuetimeoutms"
            | "wtimeoutms"
            | "zlibcompressionlevel" => Self::Harmless,
            _ => Self::Unknown,
        }
    }
}

/// Checks what the user typed as options.
pub(super) fn check(settings: &MongoDbSettings) -> Result<(), String> {
    for (key, value) in pairs(&settings.options) {
        match Known::of(key, value) {
            Known::Kept(_) | Known::Harmless => {}
            Known::Tls => return Err("Use the checkbox for TLS instead.".into()),
            Known::Trust => {
                return Err("Use the checkbox for the server certificate instead.".into());
            }
            Known::Unsupported(sentence) => return Err(sentence.into()),
            Known::Unknown => {
                return Err(
                    "Timora does not know one of these options. They look like this: \
                            replicaSet=rs0&authSource=admin"
                        .into(),
                );
            }
        }
    }
    let scheme = if settings.srv { SRV } else { PLAIN };
    let uri = format!("{scheme}a.b.c/?{}", options_for_driver(&settings.options));
    match mongodb::options::ConnectionString::parse(uri) {
        Ok(_) => Ok(()),
        Err(error) => Err(match error.kind.as_ref() {
            mongodb::error::ErrorKind::InvalidArgument { message, .. } => {
                format!("An option is not right: {}.", message.trim_end_matches('.'))
            }
            _ => "An option is not right.".into(),
        }),
    }
}

/// The value of an option that the driver does not get from the address.
pub(super) fn mechanism(options: &str) -> Option<&str> {
    pairs(options).find_map(|(key, value)| match Known::of(key, value) {
        Known::Kept("authMechanism") => Some(value),
        _ => None,
    })
}

fn options_for_driver(options: &str) -> String {
    let kept = pairs(options).filter_map(|(key, value)| match Known::of(key, value) {
        // The driver refuses it without a password. See `uri`.
        Known::Kept("authMechanism") => None,
        // It turns on TLS, which is set apart from this.
        Known::Kept("tlsCAFile") => None,
        Known::Kept(name) => Some(format!("{name}={value}")),
        _ => None,
    });
    kept.collect::<Vec<_>>().join("&")
}

pub(super) fn ca_file(options: &str) -> Option<String> {
    pairs(options).find_map(|(key, value)| match Known::of(key, value) {
        Known::Kept("tlsCAFile") => decoded(value).ok(),
        _ => None,
    })
}

/// The address for the driver. It does not contain the password, so that no
/// error can repeat it.
pub(super) fn uri(options: &ConnectionOptions) -> String {
    let encoded = |text: &str| utf8_percent_encode(text, NON_ALPHANUMERIC).to_string();
    let settings = &options.mongodb;
    let user = match options.user.as_str() {
        "" => String::new(),
        user => format!("{}@", encoded(user)),
    };
    let driver_options = options_for_driver(&settings.options);
    if settings.srv {
        // Without an option DNS says where the user is stored, or else it is the
        // database of the address.
        let database = options.database.as_deref().map(encoded).unwrap_or_default();
        return format!("{SRV}{user}{}/{database}?{driver_options}", options.host);
    }
    let hosts = options.host.split(',').map(|host| {
        let has_port = host.rfind(':') > host.rfind(']');
        match has_port {
            true => host.to_owned(),
            false => format!("{host}:{}", options.port),
        }
    });
    let hosts = hosts.collect::<Vec<_>>().join(",");
    format!("{PLAIN}{user}{hosts}/?{driver_options}")
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret as _;

    use super::*;

    fn read(text: &str) -> ConnectionString {
        connection_string(text).unwrap().unwrap()
    }

    #[test]
    fn reads_the_ways_to_write_servers() {
        for (text, expected) in [
            ("localhost", ("localhost", None)),
            (" db.example.com:27018 ", ("db.example.com", Some(27018))),
            ("a:1,b,c:3", ("a:1,b,c:3", None)),
            ("[::1]:5", ("[::1]", Some(5))),
            ("::1", ("[::1]", None)),
            ("[::1]", ("[::1]", None)),
        ] {
            let (host, port) = expected;
            assert_eq!(server(text), Ok((host.to_owned(), port)), "{text}");
        }
        for text in ["", "a:", "a:0", "a:x", "a,,b", "mongodb://a", "u:p@a"] {
            assert!(server(text).is_err(), "{text}");
        }
    }

    #[test]
    fn reads_an_atlas_string() {
        let read = read(
            "mongodb+srv://reader:p%40ss%2Fw%25rd@shop.abc12.mongodb.example/sales?retryWrites=true&w=majority&appName=Shop",
        );
        assert_eq!(read.host, "shop.abc12.mongodb.example");
        assert_eq!(read.port, None);
        assert_eq!(read.user.as_deref(), Some("reader"));
        assert_eq!(read.password.unwrap().expose_secret(), "p@ss/w%rd");
        assert_eq!(read.database.as_deref(), Some("sales"));
        assert_eq!(read.notes, [""; 0]);
        let settings = MongoDbSettings {
            srv: true,
            tls: true,
            options: String::new(),
        };
        assert_eq!(read.mongodb, settings);
    }

    #[test]
    fn reads_a_replica_set() {
        let read = read(
            "mongodb://u:p:q@a:1,b:2/shop?REPLICASET=rs0&ssl=true&readPreference=secondary&tlsAllowInvalidCertificates=true",
        );
        assert_eq!(read.host, "a:1,b:2");
        assert_eq!(read.password.unwrap().expose_secret(), "p:q");
        assert!(read.trust_server_certificate);
        let settings = MongoDbSettings {
            srv: false,
            tls: true,
            options: "replicaSet=rs0&readPreference=secondary&authSource=shop".into(),
        };
        assert_eq!(read.mongodb, settings);
        assert_eq!(check(&read.mongodb), Ok(()));
    }

    #[test]
    fn a_local_server_needs_no_sign_in() {
        let read = read("mongodb://localhost:27017/");
        assert_eq!((read.user, read.database), (None, None));
        assert!(read.password.is_none());
        assert_eq!(read.mongodb, MongoDbSettings::default());
    }

    #[test]
    fn placeholders_are_not_passwords() {
        for password in ["<db_password>", "<password>", "****", ""] {
            let read = read(&format!("mongodb://u:{password}@a/"));
            assert!(read.password.is_none(), "{password}");
        }
    }

    #[test]
    fn says_what_it_cannot_do_without_repeating_anything() {
        let read = read("mongodb://a/?authMechanism=MONGODB-X509&proxyHost=p&secret=1");
        assert_eq!(read.notes.len(), 3);
        assert!(!read.notes.join(" ").contains("secret"));
        for text in [
            "mongodb://user:50%secret@a/",
            "mongodb://user:se?cret@a/",
            "mongodb+srv://user:secret@a:5/",
            "mongodb+srv://user:secret@a,b/",
            "mongodb://user:secret@/",
        ] {
            let error = connection_string(text).unwrap().unwrap_err();
            assert!(
                !error.contains("secret") && !error.contains("cret@"),
                "{error}"
            );
        }
        assert!(connection_string("Server=a;Database=b").is_none());
    }

    #[test]
    fn checks_typed_options() {
        let check = |options: &str| {
            check(&MongoDbSettings {
                options: options.into(),
                ..Default::default()
            })
        };
        assert_eq!(check(""), Ok(()));
        assert_eq!(check("replicaSet=a&authSource=b&w=1"), Ok(()));
        assert_eq!(check("authMechanism=SCRAM-SHA-256&tlsCAFile=%2Fa"), Ok(()));
        for wrong in ["tls=true", "replicaSets=a", "directConnection=maybe", "x"] {
            assert!(check(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_address_for_the_driver_has_no_password() {
        let options = |host: &str, srv| ConnectionOptions {
            host: host.into(),
            port: 27017,
            database: Some("shop".into()),
            user: "a@b".into(),
            password: "not-a-real-one".into(),
            trust_server_certificate: false,
            mongodb: MongoDbSettings {
                srv,
                tls: false,
                options: "authMechanism=SCRAM-SHA-1&authSource=x".into(),
            },
        };
        assert_eq!(
            uri(&options("a,[::1],c:5", false)),
            "mongodb://a%40b@a:27017,[::1]:27017,c:5/?authSource=x"
        );
        assert_eq!(
            uri(&options("a.b.c", true)),
            "mongodb+srv://a%40b@a.b.c/shop?authSource=x"
        );
    }
}
