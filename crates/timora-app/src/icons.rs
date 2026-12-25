//! Timora's own icons, next to those of GPUI Kit.
//!
//! They are drawn for a 24 by 24 grid in one colour, which the interface sets.

use gpui_kit::component::Icon;
use timora_core::DatabaseKind;

/// The icon of a connection. A new driver adds its own here; the general one is
/// for those that do not exist yet.
pub fn connection(kind: DatabaseKind) -> Icon {
    match kind {
        DatabaseKind::SqlServer => icon(include_bytes!("../icons/sql-server.svg")),
        DatabaseKind::MongoDb => icon(include_bytes!("../icons/mongodb.svg")),
        DatabaseKind::PostgreSql | DatabaseKind::MySql | DatabaseKind::Sqlite => database(),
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

/// The icon of what a database contains.
pub fn table(kind: DatabaseKind) -> Icon {
    match kind {
        DatabaseKind::MongoDb => icon(include_bytes!("../icons/collection.svg")),
        _ => icon(include_bytes!("../icons/table.svg")),
    }
}

fn icon(svg: &[u8]) -> Icon {
    Icon::default().data(svg)
}
