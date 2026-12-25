use secrecy::SecretString;

/// Where a server is and how to sign in.
///
/// `Debug` does not reveal the password. It is read from the system keychain
/// just before connecting and must not be stored anywhere else.
#[derive(Clone, Debug)]
pub struct ConnectionOptions {
    pub host: String,
    pub port: u16,
    /// The database to start in, or `None` for the server's default.
    pub database: Option<String>,
    pub user: String,
    pub password: SecretString,
    /// Accept a certificate that cannot be verified, such as the self-signed
    /// one of a local server. The connection is encrypted either way.
    pub trust_server_certificate: bool,
}

/// What a connection string says. `Debug` does not reveal the password.
#[derive(Clone, Debug)]
pub struct ConnectionString {
    pub host: String,
    /// `None` for the default port.
    pub port: Option<u16>,
    pub database: Option<String>,
    pub user: Option<String>,
    /// `None` if it is missing or was replaced by a placeholder.
    pub password: Option<SecretString>,
    pub trust_server_certificate: bool,
    /// What Timora cannot do or does differently, as sentences for the user.
    pub notes: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_hides_the_password() {
        let options = ConnectionOptions {
            host: "localhost".into(),
            port: 1433,
            database: None,
            user: "reader".into(),
            password: "not-a-real-one".into(),
            trust_server_certificate: false,
        };
        assert!(!format!("{options:?}").contains("not-a-real-one"));
    }
}
