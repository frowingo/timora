//! Timora's own icons, next to those of GPUI Kit.
//!
//! They are drawn for a 24 by 24 grid in one colour, which the interface sets.

use gpui_kit::{assets::IconName, component::Icon};
use timora_core::{DatabaseKind, Folder};

/// The icon of a connection. A new driver adds its own here; the general one is
/// for those that do not exist yet.
pub fn connection(kind: DatabaseKind) -> Icon {
    match kind {
        DatabaseKind::SqlServer => icon(include_bytes!("../icons/sql-server.svg")),
        DatabaseKind::MongoDb => icon(include_bytes!("../icons/mongodb.svg")),
        DatabaseKind::CosmosDb => icon(include_bytes!("../icons/cosmos-db.svg")),
        DatabaseKind::PostgreSql => icon(include_bytes!("../icons/postgresql.svg")),
        DatabaseKind::Sqlite => icon(include_bytes!("../icons/sqlite.svg")),
        DatabaseKind::MySql => icon(include_bytes!("../icons/mysql.svg")),
    }
}

/// A server, whatever its product.
pub fn server() -> Icon {
    icon(include_bytes!("../icons/server.svg"))
}

pub fn history() -> Icon {
    icon(include_bytes!("../icons/history.svg"))
}

pub fn run() -> Icon {
    icon(include_bytes!("../icons/run.svg"))
}

/// The mark of Timora in one colour, a copy of `docs/design/icons/timora-mono.svg`.
pub fn watermark() -> Icon {
    icon(include_bytes!("../icons/watermark.svg"))
}

pub fn database() -> Icon {
    icon(include_bytes!("../icons/database.svg"))
}

/// The icon of an object in this folder.
pub fn object(folder: Folder) -> Icon {
    match folder {
        Folder::Tables | Folder::ExternalDataSources => table(DatabaseKind::SqlServer),
        Folder::Collections => table(DatabaseKind::MongoDb),
        Folder::Containers => container(),
        Folder::Views | Folder::MaterializedViews => icon(include_bytes!("../icons/view.svg")),
        Folder::Columns | Folder::Fields | Folder::Parameters => {
            icon(include_bytes!("../icons/column.svg"))
        }
        Folder::Keys | Folder::AsymmetricKeys | Folder::SymmetricKeys | Folder::Certificates => {
            key()
        }
        Folder::Indexes | Folder::Statistics => icon(include_bytes!("../icons/index.svg")),
        Folder::Triggers | Folder::DatabaseTriggers => icon(include_bytes!("../icons/trigger.svg")),
        Folder::Procedures
        | Folder::Functions
        | Folder::TableFunctions
        | Folder::ScalarFunctions
        | Folder::AggregateFunctions => icon(include_bytes!("../icons/function.svg")),
        Folder::Users | Folder::Roles | Folder::DatabaseRoles | Folder::ApplicationRoles => {
            Icon::new(IconName::User)
        }
        _ => icon(include_bytes!("../icons/object.svg")),
    }
}

pub fn key() -> Icon {
    icon(include_bytes!("../icons/key.svg"))
}

pub fn container() -> Icon {
    icon(include_bytes!("../icons/container.svg"))
}

/// The icon of a table or a collection.
pub fn table(kind: DatabaseKind) -> Icon {
    match kind {
        DatabaseKind::MongoDb => icon(include_bytes!("../icons/collection.svg")),
        DatabaseKind::CosmosDb => container(),
        _ => icon(include_bytes!("../icons/table.svg")),
    }
}

fn icon(svg: &[u8]) -> Icon {
    Icon::default().data(svg)
}
