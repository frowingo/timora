use std::fmt;

use serde::{Deserialize, Serialize};

/// A database product Timora plans to support.
///
/// Saved connections store these names, so renaming one breaks existing files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseKind {
    SqlServer,
    PostgreSql,
    MongoDb,
    CosmosDb,
    MySql,
    Sqlite,
}

impl DatabaseKind {
    pub const ALL: [Self; 6] = [
        Self::SqlServer,
        Self::PostgreSql,
        Self::MongoDb,
        Self::CosmosDb,
        Self::MySql,
        Self::Sqlite,
    ];

    /// The product's own spelling of its name.
    pub fn name(self) -> &'static str {
        match self {
            Self::SqlServer => "SQL Server",
            Self::PostgreSql => "PostgreSQL",
            Self::MongoDb => "MongoDB",
            Self::CosmosDb => "Azure Cosmos DB",
            Self::MySql => "MySQL",
            Self::Sqlite => "SQLite",
        }
    }

    /// The port a new connection starts with, or `None` for file databases.
    pub fn default_port(self) -> Option<u16> {
        match self {
            Self::SqlServer => Some(1433),
            Self::PostgreSql => Some(5432),
            Self::MongoDb => Some(27017),
            Self::CosmosDb => Some(443),
            Self::MySql => Some(3306),
            Self::Sqlite => None,
        }
    }

    /// A database is a file, so there is no server, no port and no sign-in.
    pub fn is_file(self) -> bool {
        self.default_port().is_none()
    }

    /// It holds documents, and a session has nothing of its own that could be lost,
    /// such as temporary tables.
    pub fn has_documents(self) -> bool {
        matches!(self, Self::MongoDb | Self::CosmosDb)
    }

    /// Whoever has the key of the account can sign in, so there is no user.
    pub fn has_account_key(self) -> bool {
        self == Self::CosmosDb
    }
}

impl fmt::Display for DatabaseKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_file_databases_have_no_port() {
        let without_port: Vec<_> = DatabaseKind::ALL
            .into_iter()
            .filter(|kind| kind.default_port().is_none())
            .collect();
        assert_eq!(without_port, [DatabaseKind::Sqlite]);
    }
}
