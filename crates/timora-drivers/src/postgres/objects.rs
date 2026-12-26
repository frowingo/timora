//! The folders of a database and the queries that list what is in them.

use timora_core::{ColumnDesign, DbObject, DriverError, Folder, FolderParent, Table};

use super::{
    catalog::{OWN_SCHEMAS, is_relation, unexpected},
    link::TextRow,
};

pub(super) fn folders(parent: FolderParent) -> &'static [Folder] {
    use Folder as F;
    match parent {
        FolderParent::Database => &[
            F::Tables,
            F::Views,
            F::MaterializedViews,
            F::Programmability,
            F::Extensions,
            F::Security,
        ],
        FolderParent::Folder(folder) => match folder {
            F::Programmability => &[F::Functions, F::Procedures, F::Types, F::Sequences],
            F::Security => &[F::Roles, F::Schemas],
            _ => &[],
        },
        FolderParent::ObjectIn(folder) => match folder {
            F::Tables => &[F::Columns, F::Keys, F::Constraints, F::Triggers, F::Indexes],
            F::Views => &[F::Columns, F::Triggers],
            F::MaterializedViews => &[F::Columns, F::Indexes],
            _ => &[],
        },
    }
}

/// Leaves out what belongs to an extension, which can be hundreds of functions.
fn not_of_extension(object: &str, catalog: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM pg_depend x WHERE x.classid = '{catalog}'::regclass \
         AND x.objid = {object}.oid AND x.deptype = 'e')"
    )
}

/// Selects three columns: the schema or NULL, the name and a few words. `None` for a
/// folder that lists nothing.
pub(super) fn list(owner: Option<&Table>, folder: Folder) -> Option<String> {
    if let Some(owner) = owner {
        return list_below(owner, folder);
    }
    let relations = |kind: char, detail: &str| {
        format!(
            "SELECT n.nspname, c.relname, {detail} FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE c.relkind = '{kind}' AND {OWN_SCHEMAS} ORDER BY n.nspname, c.relname"
        )
    };
    // Several can have the same name, and only their parameters tell them apart.
    let routines = |kinds: &str, detail: &str| {
        format!(
            "SELECT n.nspname, p.proname || '(' || pg_get_function_identity_arguments(p.oid) \
             || ')' AS name, {detail} FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
             WHERE p.prokind IN ({kinds}) AND {OWN_SCHEMAS} AND {} ORDER BY n.nspname, name",
            not_of_extension("p", "pg_proc")
        )
    };
    Some(match folder {
        Folder::Views => relations('v', "''"),
        Folder::MaterializedViews => relations(
            'm',
            "CASE WHEN c.relispopulated THEN '' ELSE 'not populated' END",
        ),
        Folder::Sequences => relations(
            'S',
            "(SELECT format_type(q.seqtypid, NULL) FROM pg_sequence q WHERE q.seqrelid = c.oid)",
        ),
        Folder::Functions => routines(
            "'f', 'a', 'w'",
            "CASE p.prokind WHEN 'a' THEN 'aggregate, ' WHEN 'w' THEN 'window, ' ELSE '' END \
             || 'returns ' || pg_get_function_result(p.oid)",
        ),
        Folder::Procedures => routines("'p'", "''"),
        // A table has a type of the same name, which is not listed.
        Folder::Types => format!(
            "SELECT n.nspname, t.typname, CASE t.typtype \
             WHEN 'e' THEN 'enum (' || (SELECT string_agg(e.enumlabel, ', ' ORDER BY e.enumsortorder) \
             FROM pg_enum e WHERE e.enumtypid = t.oid) || ')' \
             WHEN 'd' THEN 'domain, ' || format_type(t.typbasetype, t.typtypmod) \
             WHEN 'r' THEN 'range' ELSE 'composite' END \
             FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace \
             WHERE (t.typtype IN ('e', 'd', 'r') OR t.typtype = 'c' AND EXISTS \
             (SELECT 1 FROM pg_class c WHERE c.oid = t.typrelid AND c.relkind = 'c')) \
             AND {OWN_SCHEMAS} AND {} ORDER BY n.nspname, t.typname",
            not_of_extension("t", "pg_type")
        ),
        Folder::Extensions => {
            "SELECT NULL, extname, 'version ' || extversion FROM pg_extension ORDER BY extname"
                .into()
        }
        // The server's own have names that nobody else may use.
        Folder::Roles => "SELECT NULL, rolname, concat_ws(', ', \
             CASE WHEN rolcanlogin THEN 'can sign in' END, \
             CASE WHEN rolsuper THEN 'superuser' END) \
             FROM pg_roles WHERE rolname !~ '^pg_' ORDER BY rolname"
            .into(),
        Folder::Schemas => format!(
            "SELECT NULL, n.nspname, 'owned by ' || pg_get_userbyid(n.nspowner) \
             FROM pg_namespace n WHERE {OWN_SCHEMAS} ORDER BY n.nspname"
        ),
        _ => return None,
    })
}

const RELATION: &str =
    "JOIN pg_class c ON c.oid = o.owner JOIN pg_namespace n ON n.oid = c.relnamespace";

fn list_below(owner: &Table, folder: Folder) -> Option<String> {
    let is_owner = is_relation(owner);
    let constraints = |kinds: &str| {
        format!(
            "SELECT NULL, o.conname, pg_get_constraintdef(o.oid, true) \
             FROM (SELECT conrelid AS owner, * FROM pg_constraint) o {RELATION} \
             WHERE {is_owner} AND o.contype IN ({kinds}) \
             ORDER BY array_position('{{p,u,f}}', o.contype::text), o.conname"
        )
    };
    Some(match folder {
        Folder::Columns => format!(
            "SELECT NULL, a.attname, format_type(a.atttypid, a.atttypmod) \
             || CASE WHEN a.attnotnull THEN ', not null' ELSE ', null' END \
             || CASE WHEN {IS_IN_PRIMARY_KEY} THEN ', primary key' ELSE '' END \
             FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE {is_owner} AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum"
        ),
        Folder::Keys => constraints("'p', 'u', 'f'"),
        // That a column is not null stands with the column.
        Folder::Constraints => constraints("'c', 'x'"),
        Folder::Triggers => format!(
            "SELECT NULL, o.tgname, CASE WHEN o.tgtype & 2 > 0 THEN 'before' \
             WHEN o.tgtype & 64 > 0 THEN 'instead of' ELSE 'after' END \
             || CASE o.tgenabled WHEN 'D' THEN ', disabled' ELSE '' END \
             FROM (SELECT tgrelid AS owner, * FROM pg_trigger) o {RELATION} \
             WHERE {is_owner} AND NOT o.tgisinternal ORDER BY o.tgname"
        ),
        Folder::Indexes => format!(
            "SELECT NULL, i.relname, CASE WHEN o.indisunique THEN 'unique ' ELSE '' END \
             || m.amname || ' (' || (SELECT string_agg(pg_get_indexdef(o.indexrelid, k, true), \
             ', ' ORDER BY k) FROM generate_series(1, o.indnkeyatts) k) || ')' \
             || coalesce(' where ' || pg_get_expr(o.indpred, o.indrelid, true), '') \
             || CASE WHEN o.indisvalid THEN '' ELSE ', not valid' END \
             FROM (SELECT indrelid AS owner, * FROM pg_index) o {RELATION} \
             JOIN pg_class i ON i.oid = o.indexrelid JOIN pg_am m ON m.oid = i.relam \
             WHERE {is_owner} ORDER BY i.relname"
        ),
        _ => return None,
    })
}

/// Whether the column `a` of the table `c` belongs to the primary key.
const IS_IN_PRIMARY_KEY: &str = "EXISTS (SELECT 1 FROM pg_index i WHERE i.indrelid = c.oid \
     AND i.indisprimary AND a.attnum = ANY (i.indkey))";

pub(super) fn object(row: TextRow) -> Result<DbObject, DriverError> {
    match <[_; 3]>::try_from(row) {
        Ok([schema, Some(name), detail]) => Ok(DbObject {
            schema,
            name,
            detail: detail.unwrap_or_default(),
        }),
        _ => Err(unexpected()),
    }
}

pub(super) fn design(table: &Table) -> String {
    format!(
        "SELECT a.attname, format_type(a.atttypid, a.atttypmod), {IS_IN_PRIMARY_KEY}, \
         NOT a.attnotnull, CASE WHEN a.attgenerated = '' THEN {DEFAULT} END, \
         CASE WHEN a.attgenerated <> '' THEN 'Generated: ' || {DEFAULT} \
         WHEN a.attidentity = 'a' THEN 'Identity, always' \
         WHEN a.attidentity = 'd' THEN 'Identity, by default' ELSE '' END \
         FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
         WHERE {} AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum",
        is_relation(table)
    )
}

const DEFAULT: &str = "pg_get_expr(d.adbin, d.adrelid)";

pub(super) fn column_design(row: TextRow) -> Result<ColumnDesign, DriverError> {
    match <[_; 6]>::try_from(row) {
        Ok(
            [
                Some(name),
                Some(type_name),
                Some(primary_key),
                Some(nullable),
                default,
                detail,
            ],
        ) => Ok(ColumnDesign {
            name,
            type_name,
            primary_key: primary_key == "t",
            nullable: nullable == "t",
            default,
            detail: detail.unwrap_or_default(),
        }),
        _ => Err(unexpected()),
    }
}
