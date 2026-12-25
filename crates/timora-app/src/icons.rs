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
        DatabaseKind::PostgreSql
        | DatabaseKind::MongoDb
        | DatabaseKind::MySql
        | DatabaseKind::Sqlite => database(),
    }
}

pub fn database() -> Icon {
    icon(include_bytes!("../icons/database.svg"))
}

pub fn table() -> Icon {
    icon(include_bytes!("../icons/table.svg"))
}

fn icon(svg: &[u8]) -> Icon {
    Icon::default().data(svg)
}
