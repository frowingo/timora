use std::{fmt, io};

/// What went wrong, for deciding what the user can do about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The server could not be reached, or refused the connection.
    Connect,
    /// The file of the database could not be opened, or is something else.
    File,
    /// The server's certificate could not be verified, and the connection does
    /// not accept that.
    Certificate,
    /// The server rejected the user name or password.
    Authentication,
    /// An open connection ended. The session is over; open a new one.
    ConnectionLost,
    /// The server rejected or failed the request. The connection still works.
    Server,
    /// The request was cancelled.
    Cancelled,
    /// This database does not have the feature.
    Unsupported,
    /// A bug in Timora or in a client library.
    Internal,
}

/// A failure the user sees. The message must never contain credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriverError {
    pub kind: ErrorKind,
    pub message: String,
    /// The server's own error number.
    pub code: Option<u32>,
    /// The line of the query, starting at 1.
    pub line: Option<u32>,
}

impl DriverError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            code: None,
            line: None,
        }
    }

    pub fn cancelled() -> Self {
        Self::new(ErrorKind::Cancelled, "The request was cancelled.")
    }

    pub fn connection_lost() -> Self {
        Self::new(
            ErrorKind::ConnectionLost,
            "The connection to the server was lost.",
        )
    }

    /// An open connection ended for this reason, in the words of the server or the
    /// system.
    pub fn lost(reason: &str) -> Self {
        Self::new(
            ErrorKind::ConnectionLost,
            match reason.trim().trim_end_matches('.') {
                "" => "The connection to the server was lost.".into(),
                reason => format!("The connection to the server was lost: {reason}."),
            },
        )
    }

    /// An open connection ended because of this error of the system, whose own words
    /// say little.
    pub fn lost_by(kind: io::ErrorKind, text: &str) -> Self {
        use io::ErrorKind::{
            BrokenPipe, ConnectionAborted, ConnectionReset, HostUnreachable, NetworkDown,
            NetworkUnreachable, TimedOut, UnexpectedEof,
        };
        Self::lost(match kind {
            TimedOut => "it no longer answers",
            BrokenPipe | ConnectionAborted | ConnectionReset | UnexpectedEof => {
                "the server or the network ended it"
            }
            HostUnreachable | NetworkDown | NetworkUnreachable => "the network is not available",
            _ => text,
        })
    }

    /// Rows that would take more memory than [`DEFAULT_SIZE_LIMIT`].
    ///
    /// [`DEFAULT_SIZE_LIMIT`]: crate::DEFAULT_SIZE_LIMIT
    pub fn too_large_to_edit() -> Self {
        Self::new(
            ErrorKind::Server,
            "These rows are too large to load together. Show fewer rows, or choose them with a \
             filter.",
        )
    }

    /// A value of which only the start was loaded.
    pub fn too_long_to_change() -> Self {
        Self::new(
            ErrorKind::Server,
            "A value is too long to be changed here. Change it with a query.",
        )
    }

    pub fn unsupported(feature: &str) -> Self {
        Self::new(
            ErrorKind::Unsupported,
            format!("This database does not support {feature}."),
        )
    }
}

impl fmt::Display for DriverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DriverError {}
