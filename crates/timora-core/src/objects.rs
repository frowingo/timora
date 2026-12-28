//! What a database contains besides rows: its objects and the folders they are in.

/// A group of objects, as the explorer shows it. Each driver says which ones it has
/// and where ([`Driver::folders`](crate::Driver::folders)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Folder {
    Tables,
    Collections,
    Containers,
    Views,
    Synonyms,
    Programmability,
    Procedures,
    Functions,
    TableFunctions,
    ScalarFunctions,
    AggregateFunctions,
    DatabaseTriggers,
    Assemblies,
    Types,
    DataTypes,
    TableTypes,
    ClrTypes,
    XmlSchemas,
    Sequences,
    ExternalResources,
    ExternalDataSources,
    ExternalFileFormats,
    Storage,
    FileGroups,
    LogFiles,
    FullTextCatalogs,
    FullTextStopLists,
    PartitionFunctions,
    PartitionSchemes,
    Security,
    Users,
    Roles,
    DatabaseRoles,
    ApplicationRoles,
    Schemas,
    AsymmetricKeys,
    Certificates,
    SymmetricKeys,
    ScopedCredentials,
    SecurityPolicies,
    Columns,
    Fields,
    Keys,
    Constraints,
    Triggers,
    Indexes,
    Statistics,
    Parameters,
    MaterializedViews,
    Extensions,
    Events,
}

impl Folder {
    pub fn label(self) -> &'static str {
        match self {
            Self::Tables => "Tables",
            Self::Collections => "Collections",
            Self::Containers => "Containers",
            Self::Views => "Views",
            Self::Synonyms => "Synonyms",
            Self::Programmability => "Programmability",
            Self::Procedures => "Stored Procedures",
            Self::Functions => "Functions",
            Self::TableFunctions => "Table-valued Functions",
            Self::ScalarFunctions => "Scalar-valued Functions",
            Self::AggregateFunctions => "Aggregate Functions",
            Self::DatabaseTriggers => "Database Triggers",
            Self::Assemblies => "Assemblies",
            Self::Types => "Types",
            Self::DataTypes => "User-defined Data Types",
            Self::TableTypes => "User-defined Table Types",
            Self::ClrTypes => "CLR Types",
            Self::XmlSchemas => "XML Schema Collections",
            Self::Sequences => "Sequences",
            Self::ExternalResources => "External Resources",
            Self::ExternalDataSources => "External Data Sources",
            Self::ExternalFileFormats => "External File Formats",
            Self::Storage => "Storage",
            Self::FileGroups => "Filegroups",
            Self::LogFiles => "Log Files",
            Self::FullTextCatalogs => "Full Text Catalogs",
            Self::FullTextStopLists => "Full Text Stoplists",
            Self::PartitionFunctions => "Partition Functions",
            Self::PartitionSchemes => "Partition Schemes",
            Self::Security => "Security",
            Self::Users => "Users",
            Self::Roles => "Roles",
            Self::DatabaseRoles => "Database Roles",
            Self::ApplicationRoles => "Application Roles",
            Self::Schemas => "Schemas",
            Self::AsymmetricKeys => "Asymmetric Keys",
            Self::Certificates => "Certificates",
            Self::SymmetricKeys => "Symmetric Keys",
            Self::ScopedCredentials => "Database Scoped Credentials",
            Self::SecurityPolicies => "Security Policies",
            Self::Columns => "Columns",
            Self::Fields => "Fields",
            Self::Keys => "Keys",
            Self::Constraints => "Constraints",
            Self::Triggers => "Triggers",
            Self::Indexes => "Indexes",
            Self::Statistics => "Statistics",
            Self::Parameters => "Parameters",
            Self::MaterializedViews => "Materialized Views",
            Self::Extensions => "Extensions",
            Self::Events => "Events",
        }
    }

    /// Its objects are listed with [`list_tables`](crate::Connection::list_tables),
    /// and their rows can be counted and edited.
    pub fn has_tables(self) -> bool {
        matches!(self, Self::Tables | Self::Collections | Self::Containers)
    }

    /// Its objects have rows to look at.
    pub fn has_rows(self) -> bool {
        self.has_tables() || matches!(self, Self::Views | Self::MaterializedViews)
    }
}

/// Where folders are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderParent {
    Database,
    Folder(Folder),
    /// Below each object of this folder.
    ObjectIn(Folder),
}

/// Anything with a name in a database, other than a table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbObject {
    /// `None` for what is in no schema.
    pub schema: Option<String>,
    pub name: String,
    /// A few words about it, such as the type of a column. Can be empty.
    pub detail: String,
}

/// How a table is built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableDesign {
    pub columns: Vec<ColumnDesign>,
    /// What the user should know about it, such as where the fields come from.
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnDesign {
    pub name: String,
    /// With its length or precision, such as `nvarchar(50)`.
    pub type_name: String,
    pub primary_key: bool,
    pub nullable: bool,
    pub default: Option<String>,
    /// Anything else, such as `Identity`. Can be empty.
    pub detail: String,
}
