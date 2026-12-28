//! What the user writes as the account, and connection strings from the Azure portal.

use timora_core::{ConnectionOptions, ConnectionString, MongoDbSettings};

const HTTP: &str = "http://";
const HTTPS: &str = "https://";

/// The names that the library accepts without encryption.
const THIS_COMPUTER: &[&str] = &["localhost", "127.0.0.1", "[::1]"];

/// The host, which keeps `http://` if there is no encryption, and the port if the text has
/// one. The form reads a saved host again, so a guess would replace the saved port.
pub(super) fn server(text: &str) -> Result<(String, Option<u16>), &'static str> {
    const UNKNOWN: &str = "Enter the URI of the account, such as name.documents.azure.com.";
    let text = text.trim();
    let after = |scheme: &str| {
        let start = text.get(..scheme.len())?;
        start
            .eq_ignore_ascii_case(scheme)
            .then(|| &text[scheme.len()..])
    };
    let (rest, is_plain) = match (after(HTTPS), after(HTTP)) {
        (Some(rest), _) => (rest, false),
        (_, Some(rest)) => (rest, true),
        _ => (text, false),
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => {
            let port = port.parse().ok().filter(|port| *port > 0);
            (host, Some(port.ok_or("The port is not right.")?))
        }
        _ => (rest, None),
    };
    let fits = |character: char| character.is_alphanumeric() || ".-_[]:".contains(character);
    let is_address = host.starts_with('[') && host.ends_with(']');
    if host.is_empty() || !host.chars().all(fits) || (host.contains(':') && !is_address) {
        return Err(UNKNOWN);
    }
    let host = host.to_ascii_lowercase();
    if !is_plain {
        return Ok((host, port));
    }
    match THIS_COMPUTER.contains(&host.as_str()) {
        true => Ok((format!("{HTTP}{host}"), port)),
        false => Err("Only an emulator on this computer can be used without https."),
    }
}

pub(super) fn endpoint(options: &ConnectionOptions) -> String {
    let scheme = match options.host.starts_with(HTTP) {
        true => "",
        false => HTTPS,
    };
    format!("{scheme}{}:{}/", options.host, options.port)
}

pub(super) fn connection_string(text: &str) -> Option<Result<ConnectionString, String>> {
    let text = text.trim();
    let settings: Vec<_> = text
        .split(';')
        // A key ends in `=`.
        .filter_map(|part| part.split_once('='))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim()))
        .collect();
    let setting = |name: &str| {
        let mut settings = settings.iter();
        settings
            .find(|(key, _)| key == name)
            .map(|(_, value)| *value)
    };
    // The portal also has a button that copies only the URI.
    let is_uri = !text.contains(['=', ';']) && text.contains(".documents.azure.");
    let account = match setting("accountendpoint") {
        Some(account) => account,
        None if is_uri => text,
        None => return None,
    };
    Some(server(account).map_err(str::to_owned).map(|(host, port)| {
        let key = setting("accountkey").filter(|key| super::connect::is_key(key));
        let mut notes = Vec::new();
        if setting("accountkey").is_some() && key.is_none() {
            notes.push("Its account key is not a complete one, so enter it yourself.".into());
        }
        ConnectionString {
            host,
            port,
            database: setting("database")
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
            user: None,
            password: key.map(|key| key.to_owned().into()),
            trust_server_certificate: false,
            mongodb: MongoDbSettings::default(),
            notes,
        }
    }))
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret as _;

    use super::*;

    #[test]
    fn reads_what_the_portal_shows_as_the_uri() {
        let server = |text| server(text).unwrap();
        let shop = "shop.documents.azure.com".to_owned();
        assert_eq!(
            server("https://Shop.documents.azure.com:443/"),
            (shop.clone(), Some(443))
        );
        assert_eq!(server(" shop.documents.azure.com "), (shop, None));
        assert_eq!(
            server("http://localhost:1"),
            ("http://localhost".into(), Some(1))
        );
        assert_eq!(
            server("http://localhost"),
            ("http://localhost".into(), None)
        );
        assert_eq!(server("https://[::1]:8081"), ("[::1]".into(), Some(8081)));
    }

    #[test]
    fn refuses_other_addresses_and_missing_encryption() {
        for text in [
            "mongodb://localhost",
            "https://",
            "https://a/b",
            "https://user@a",
            "a:b",
            "a:0",
            "a b",
            "::1",
        ] {
            assert!(server(text).is_err(), "{text}");
        }
        assert!(server("http://shop.documents.azure.com").is_err());
    }

    #[test]
    fn reads_a_connection_string() {
        let text = "AccountEndpoint=https://shop.documents.azure.com:443/;AccountKey=a2V5IQ==;";
        let read = connection_string(text).unwrap().unwrap();
        assert_eq!(read.host, "shop.documents.azure.com");
        assert_eq!(read.port, Some(443));
        assert_eq!(read.password.unwrap().expose_secret(), "a2V5IQ==");
        assert!(read.notes.is_empty());

        let read = connection_string("https://shop.documents.azure.com:443/");
        assert!(read.unwrap().unwrap().password.is_none());
        assert!(connection_string("Server=shop;Password=a").is_none());
        assert!(connection_string("https://example.com").is_none());
    }

    #[test]
    fn a_placeholder_is_not_a_key_and_is_not_repeated() {
        let text = "AccountKey=<secret>;AccountEndpoint=https://shop.documents.azure.com;";
        let read = connection_string(text).unwrap().unwrap();
        assert!(read.password.is_none());
        assert_eq!(read.notes.len(), 1);
        assert!(!read.notes[0].contains("secret"));
        let wrong = connection_string("AccountEndpoint=a2V5 IQ;AccountKey=a2V5IQ==").unwrap();
        assert!(!wrong.unwrap_err().contains("a2V5"));
    }
}
