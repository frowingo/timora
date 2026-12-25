//! The folders of a database and the queries that list what is in them.

use timora_core::{ColumnDesign, DbObject, DriverError, Folder, FolderParent, Row, Table, Value};

use super::catalog::{literal, unexpected};

pub(super) fn folders(parent: FolderParent) -> &'static [Folder] {
    use Folder as F;
    match parent {
        FolderParent::Database => &[
            F::Tables,
            F::Views,
            F::Synonyms,
            F::Programmability,
            F::ExternalResources,
            F::Storage,
            F::Security,
        ],
        FolderParent::Folder(folder) => match folder {
            F::Programmability => &[
                F::Procedures,
                F::Functions,
                F::DatabaseTriggers,
                F::Assemblies,
                F::Types,
                F::Sequences,
            ],
            F::Functions => &[F::TableFunctions, F::ScalarFunctions, F::AggregateFunctions],
            F::Types => &[F::DataTypes, F::TableTypes, F::ClrTypes, F::XmlSchemas],
            F::ExternalResources => &[F::ExternalDataSources, F::ExternalFileFormats],
            F::Storage => &[
                F::FileGroups,
                F::LogFiles,
                F::FullTextCatalogs,
                F::FullTextStopLists,
                F::PartitionFunctions,
                F::PartitionSchemes,
            ],
            F::Security => &[
                F::Users,
                F::Roles,
                F::Schemas,
                F::AsymmetricKeys,
                F::Certificates,
                F::SymmetricKeys,
                F::ScopedCredentials,
                F::SecurityPolicies,
            ],
            F::Roles => &[F::DatabaseRoles, F::ApplicationRoles],
            _ => &[],
        },
        FolderParent::ObjectIn(folder) => match folder {
            F::Tables => &[
                F::Columns,
                F::Keys,
                F::Constraints,
                F::Triggers,
                F::Indexes,
                F::Statistics,
            ],
            F::Views => &[F::Columns, F::Triggers, F::Indexes, F::Statistics],
            F::Procedures | F::TableFunctions | F::ScalarFunctions | F::AggregateFunctions => {
                &[F::Parameters]
            }
            _ => &[],
        },
    }
}

/// The type of a column or parameter `c` as it is written in a script. Needs
/// [`TYPE_JOINS`].
const TYPE_NAME: &str = "CASE WHEN ty.is_user_defined = 1 AND ts.name <> N'dbo' \
     THEN ts.name + N'.' ELSE N'' END + ty.name + CASE \
     WHEN ty.is_user_defined = 1 THEN N'' \
     WHEN ty.name IN (N'nvarchar', N'nchar') THEN N'(' + CASE c.max_length WHEN -1 THEN N'max' \
     ELSE CAST(c.max_length / 2 AS nvarchar(10)) END + N')' \
     WHEN ty.name IN (N'varchar', N'char', N'varbinary', N'binary') THEN N'(' + \
     CASE c.max_length WHEN -1 THEN N'max' ELSE CAST(c.max_length AS nvarchar(10)) END + N')' \
     WHEN ty.name IN (N'decimal', N'numeric') THEN N'(' + CAST(c.precision AS nvarchar(10)) \
     + N', ' + CAST(c.scale AS nvarchar(10)) + N')' \
     WHEN ty.name IN (N'datetime2', N'datetimeoffset', N'time') \
     THEN N'(' + CAST(c.scale AS nvarchar(10)) + N')' ELSE N'' END";

fn type_joins(path: &str) -> String {
    format!(
        "JOIN {path}sys.types ty ON ty.user_type_id = c.user_type_id \
         JOIN {path}sys.schemas ts ON ts.schema_id = ty.schema_id"
    )
}

/// The object `o` with this name in the schema `s`.
fn owner_joins(path: &str, on: &str) -> String {
    format!(
        "JOIN {path}sys.objects o ON o.object_id = {on} \
         JOIN {path}sys.schemas s ON s.schema_id = o.schema_id"
    )
}

pub(super) fn is_owner(table: &Table) -> String {
    let schema = table.schema.as_deref().unwrap_or("dbo");
    format!(
        "s.name = {} AND o.name = {}",
        literal(schema),
        literal(&table.name)
    )
}

/// Selects three columns: the schema or NULL, the name and a few words. `None` for a
/// folder that lists nothing.
pub(super) fn list(path: &str, owner: Option<&Table>, folder: Folder) -> Option<String> {
    if let Some(owner) = owner {
        return list_below(path, owner, folder);
    }
    // Objects that are in `sys.objects`, by their type.
    let objects = |types: &str, detail: &str| {
        format!(
            "SELECT s.name, o.name, {detail} FROM {path}sys.objects o \
             JOIN {path}sys.schemas s ON s.schema_id = o.schema_id \
             WHERE o.type IN ({types}) AND o.is_ms_shipped = 0 ORDER BY s.name, o.name"
        )
    };
    let named = |view: &str, detail: &str, rest: &str| {
        format!("SELECT NULL, name, {detail} FROM {path}sys.{view} {rest} ORDER BY name")
    };
    let types = |view: &str, detail: &str, condition: &str| {
        format!(
            "SELECT s.name, c.name, {detail} FROM {path}sys.{view} c \
             JOIN {path}sys.schemas s ON s.schema_id = c.schema_id \
             WHERE {condition} ORDER BY s.name, c.name"
        )
    };
    Some(match folder {
        Folder::Views => objects("'V'", "N''"),
        Folder::Synonyms => types("synonyms", "N'for ' + c.base_object_name", "1 = 1"),
        Folder::Procedures => objects("'P', 'PC', 'X'", "N''"),
        Folder::TableFunctions => objects("'IF', 'TF', 'FT'", "N''"),
        Folder::ScalarFunctions => objects("'FN', 'FS'", "N''"),
        Folder::AggregateFunctions => objects("'AF'", "N''"),
        Folder::DatabaseTriggers => named(
            "triggers",
            "CASE is_disabled WHEN 1 THEN N'disabled' ELSE N'' END",
            "WHERE parent_class = 0 AND is_ms_shipped = 0",
        ),
        Folder::Assemblies => named("assemblies", "N''", "WHERE is_user_defined = 1"),
        Folder::DataTypes => format!(
            "SELECT s.name, c.name, {} FROM {path}sys.types c \
             JOIN {path}sys.schemas s ON s.schema_id = c.schema_id \
             JOIN {path}sys.types ty ON ty.user_type_id = c.system_type_id \
             JOIN {path}sys.schemas ts ON ts.schema_id = ty.schema_id \
             WHERE c.is_user_defined = 1 AND c.is_table_type = 0 AND c.is_assembly_type = 0 \
             ORDER BY s.name, c.name",
            TYPE_NAME
        ),
        Folder::TableTypes => types(
            "types",
            "N''",
            "c.is_user_defined = 1 AND c.is_table_type = 1",
        ),
        Folder::ClrTypes => types(
            "types",
            "N''",
            "c.is_user_defined = 1 AND c.is_assembly_type = 1",
        ),
        // The first one is the server's own.
        Folder::XmlSchemas => types("xml_schema_collections", "N''", "c.xml_collection_id > 1"),
        Folder::Sequences => format!(
            "SELECT s.name, c.name, ty.name FROM {path}sys.sequences c \
             JOIN {path}sys.schemas s ON s.schema_id = c.schema_id \
             JOIN {path}sys.types ty ON ty.user_type_id = c.user_type_id \
             ORDER BY s.name, c.name"
        ),
        Folder::ExternalDataSources => named("external_data_sources", "type_desc", ""),
        Folder::ExternalFileFormats => named("external_file_formats", "format_type", ""),
        Folder::FileGroups => named(
            "filegroups",
            "CASE is_default WHEN 1 THEN N'default' ELSE N'' END",
            "",
        ),
        Folder::LogFiles => named(
            "database_files",
            "CAST(CAST(size / 128 AS bigint) AS nvarchar(20)) + N' MB'",
            "WHERE type = 1",
        ),
        Folder::FullTextCatalogs => named("fulltext_catalogs", "N''", ""),
        Folder::FullTextStopLists => named("fulltext_stoplists", "N''", ""),
        Folder::PartitionFunctions => named(
            "partition_functions",
            "CAST(fanout AS nvarchar(10)) + N' partitions'",
            "",
        ),
        Folder::PartitionSchemes => format!(
            "SELECT NULL, c.name, N'uses ' + f.name FROM {path}sys.partition_schemes c \
             JOIN {path}sys.partition_functions f ON f.function_id = c.function_id ORDER BY c.name"
        ),
        Folder::Users => named(
            "database_principals",
            "LOWER(REPLACE(type_desc, N'_', N' '))",
            "WHERE type NOT IN ('R', 'A')",
        ),
        Folder::DatabaseRoles => named(
            "database_principals",
            "CASE is_fixed_role WHEN 1 THEN N'built in' ELSE N'' END",
            "WHERE type = 'R'",
        ),
        Folder::ApplicationRoles => named("database_principals", "N''", "WHERE type = 'A'"),
        Folder::Schemas => format!(
            "SELECT NULL, c.name, N'owned by ' + p.name FROM {path}sys.schemas c \
             JOIN {path}sys.database_principals p ON p.principal_id = c.principal_id \
             ORDER BY c.name"
        ),
        Folder::AsymmetricKeys => named("asymmetric_keys", "algorithm_desc", ""),
        Folder::Certificates => named(
            "certificates",
            "N'until ' + CONVERT(nvarchar(10), expiry_date, 120)",
            "",
        ),
        Folder::SymmetricKeys => named("symmetric_keys", "algorithm_desc", ""),
        Folder::ScopedCredentials => named("database_scoped_credentials", "N''", ""),
        Folder::SecurityPolicies => types(
            "security_policies",
            "CASE c.is_enabled WHEN 1 THEN N'' ELSE N'disabled' END",
            "1 = 1",
        ),
        _ => return None,
    })
}

/// The columns of the index `i` or of a key, in their order.
fn column_list(path: &str, from: &str, order: &str) -> String {
    // STRING_AGG needs SQL Server 2017.
    format!(
        "STUFF((SELECT N', ' + k.name FROM {path}sys.{from} ORDER BY {order} \
         FOR XML PATH(''), TYPE).value('.', 'nvarchar(max)'), 1, 2, N'')"
    )
}

fn list_below(path: &str, owner: &Table, folder: Folder) -> Option<String> {
    let is_owner = is_owner(owner);
    let index_columns = column_list(
        path,
        &format!(
            "index_columns x JOIN {path}sys.columns k ON k.object_id = x.object_id \
             AND k.column_id = x.column_id WHERE x.object_id = i.object_id \
             AND x.index_id = i.index_id AND x.is_included_column = 0"
        ),
        "x.key_ordinal, x.index_column_id",
    );
    Some(match folder {
        Folder::Columns => format!(
            "SELECT NULL, c.name, {TYPE_NAME} + CASE c.is_nullable WHEN 1 THEN N', null' \
             ELSE N', not null' END + CASE WHEN {} THEN N', primary key' ELSE N'' END \
             FROM {path}sys.columns c {} {} WHERE {is_owner} ORDER BY c.column_id",
            is_in_primary_key(path),
            type_joins(path),
            owner_joins(path, "c.object_id"),
        ),
        Folder::Keys => format!(
            "SELECT NULL, k.name, k.detail FROM ( \
             SELECT i.name, CASE i.is_primary_key WHEN 1 THEN N'primary key (' \
             ELSE N'unique (' END + {index_columns} + N')' AS detail, \
             CASE i.is_primary_key WHEN 1 THEN 0 ELSE 1 END AS place \
             FROM {path}sys.indexes i {owner} WHERE {is_owner} \
             AND (i.is_primary_key = 1 OR i.is_unique_constraint = 1) \
             UNION ALL SELECT f.name, N'foreign key (' + {foreign} + N') to ' + rs.name + N'.' \
             + r.name, 2 FROM {path}sys.foreign_keys f {foreign_owner} \
             JOIN {path}sys.objects r ON r.object_id = f.referenced_object_id \
             JOIN {path}sys.schemas rs ON rs.schema_id = r.schema_id WHERE {is_owner} \
             ) k ORDER BY k.place, k.name",
            owner = owner_joins(path, "i.object_id"),
            foreign = column_list(
                path,
                &format!(
                    "foreign_key_columns x JOIN {path}sys.columns k \
                     ON k.object_id = x.parent_object_id AND k.column_id = x.parent_column_id \
                     WHERE x.constraint_object_id = f.object_id"
                ),
                "x.constraint_column_id",
            ),
            foreign_owner = owner_joins(path, "f.parent_object_id"),
        ),
        Folder::Constraints => format!(
            "SELECT NULL, k.name, k.detail FROM ( \
             SELECT c.name, N'check ' + c.definition AS detail \
             FROM {path}sys.check_constraints c {owner} WHERE {is_owner} \
             UNION ALL SELECT c.name, N'default ' + c.definition + N' for ' + n.name \
             FROM {path}sys.default_constraints c {owner} \
             JOIN {path}sys.columns n ON n.object_id = c.parent_object_id \
             AND n.column_id = c.parent_column_id WHERE {is_owner} \
             ) k ORDER BY k.name",
            owner = owner_joins(path, "c.parent_object_id"),
        ),
        Folder::Triggers => format!(
            "SELECT NULL, c.name, CASE c.is_instead_of_trigger WHEN 1 THEN N'instead of' \
             ELSE N'after' END + CASE c.is_disabled WHEN 1 THEN N', disabled' ELSE N'' END \
             FROM {path}sys.triggers c {} WHERE {is_owner} ORDER BY c.name",
            owner_joins(path, "c.parent_id"),
        ),
        // Index 0 is a table without a clustered index.
        Folder::Indexes => format!(
            "SELECT NULL, i.name, CASE i.is_unique WHEN 1 THEN N'unique ' ELSE N'' END \
             + LOWER(i.type_desc) COLLATE DATABASE_DEFAULT \
             + ISNULL(N' (' + {index_columns} + N')', N'') \
             + CASE i.is_disabled WHEN 1 THEN N', disabled' ELSE N'' END \
             FROM {path}sys.indexes i {} WHERE {is_owner} AND i.index_id > 0 \
             AND i.is_hypothetical = 0 ORDER BY i.name",
            owner_joins(path, "i.object_id"),
        ),
        Folder::Statistics => format!(
            "SELECT NULL, c.name, CASE c.auto_created WHEN 1 THEN N'automatic' ELSE N'' END \
             FROM {path}sys.stats c {} WHERE {is_owner} ORDER BY c.name",
            owner_joins(path, "c.object_id"),
        ),
        // Parameter 0 is what a function returns.
        Folder::Parameters => format!(
            "SELECT NULL, CASE c.parameter_id WHEN 0 THEN N'Returns' ELSE c.name END, \
             {TYPE_NAME} + CASE WHEN c.is_output = 1 AND c.parameter_id > 0 THEN N', output' \
             ELSE N'' END FROM {path}sys.parameters c {} {} WHERE {is_owner} \
             ORDER BY c.parameter_id",
            type_joins(path),
            owner_joins(path, "c.object_id"),
        ),
        _ => return None,
    })
}

/// Whether the column `c` belongs to the primary key.
fn is_in_primary_key(path: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM {path}sys.index_columns x JOIN {path}sys.indexes i \
         ON i.object_id = x.object_id AND i.index_id = x.index_id \
         WHERE i.is_primary_key = 1 AND x.object_id = c.object_id AND x.column_id = c.column_id)"
    )
}

pub(super) fn object(row: Row) -> Result<DbObject, DriverError> {
    let (schema, name, detail) = match <[Value; 3]>::try_from(row) {
        Ok([schema, Value::Text(name), detail]) => (schema, name, detail),
        _ => return Err(unexpected()),
    };
    let text = |value| match value {
        Value::Text(text) => Some(text),
        _ => None,
    };
    Ok(DbObject {
        schema: text(schema),
        name,
        detail: text(detail).unwrap_or_default(),
    })
}

pub(super) fn design(path: &str, table: &Table) -> String {
    format!(
        "SELECT c.name, {TYPE_NAME}, CAST(CASE WHEN {} THEN 1 ELSE 0 END AS bit), c.is_nullable, \
         d.definition, CASE WHEN m.definition IS NOT NULL THEN N'Computed: ' + m.definition \
         WHEN n.column_id IS NOT NULL THEN N'Identity (' + CAST(n.seed_value AS nvarchar(40)) \
         + N', ' + CAST(n.increment_value AS nvarchar(40)) + N')' ELSE N'' END \
         FROM {path}sys.columns c {} {} \
         LEFT JOIN {path}sys.default_constraints d ON d.object_id = c.default_object_id \
         LEFT JOIN {path}sys.computed_columns m ON m.object_id = c.object_id \
         AND m.column_id = c.column_id \
         LEFT JOIN {path}sys.identity_columns n ON n.object_id = c.object_id \
         AND n.column_id = c.column_id WHERE {} ORDER BY c.column_id",
        is_in_primary_key(path),
        type_joins(path),
        owner_joins(path, "c.object_id"),
        is_owner(table),
    )
}

pub(super) fn column_design(row: Row) -> Result<ColumnDesign, DriverError> {
    match <[Value; 6]>::try_from(row) {
        Ok(
            [
                Value::Text(name),
                Value::Text(type_name),
                Value::Bool(primary_key),
                Value::Bool(nullable),
                default,
                Value::Text(detail),
            ],
        ) => Ok(ColumnDesign {
            name,
            type_name,
            primary_key,
            nullable,
            default: match default {
                Value::Text(text) => Some(text),
                _ => None,
            },
            detail,
        }),
        _ => Err(unexpected()),
    }
}
