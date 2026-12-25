//! Migration helpers over `sea-orm-migration`.
//!
//! [`create_table`] adds `created_at` and `updated_at` with a `now()`
//! default, and table names are pluralised, by the
//! English of `cruet` 2: `person` is `people`, and a reference to it `person_id`. Axa 0.29 and
//! before made other names from some words, which
//! [Upgrading to Axa 0.30](https://github.com/publicprojects-io/axa/blob/main/help/upgrading-to-0.30/index.md#check-the-names-of-your-tables)
//! lists.

use heck::ToSnakeCase;
use sea_orm::DbErr;
use sea_orm_migration::{
    prelude::*,
    schema::{
        big_integer, big_integer_null, big_pk_auto, boolean, boolean_null, date, date_null, double,
        double_null, integer, integer_null, pk_uuid, string, string_null, string_uniq, text,
        text_null, timestamp_with_time_zone, timestamp_with_time_zone_null, uuid, uuid_null,
        uuid_uniq,
    },
    sea_query::{ForeignKeyAction, Table},
};

/// A column type.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ColType {
    /// 64-bit auto-increment primary key.
    PkAuto,
    /// UUID primary key.
    PkUuid,
    /// Required string.
    String,
    /// Optional string.
    StringNull,
    /// Required unique string.
    StringUniq,
    /// Required text.
    Text,
    /// Optional text.
    TextNull,
    /// Required 32-bit integer.
    Integer,
    /// Optional 32-bit integer.
    IntegerNull,
    /// Required 64-bit integer.
    BigInteger,
    /// Optional 64-bit integer.
    BigIntegerNull,
    /// Required double.
    Double,
    /// Optional double.
    DoubleNull,
    /// Required boolean.
    Boolean,
    /// Optional boolean.
    BooleanNull,
    /// Required boolean with a default.
    BooleanWithDefault(bool),
    /// Required date.
    Date,
    /// Optional date.
    DateNull,
    /// Required timestamp with time zone.
    TimestampWithTimeZone,
    /// Optional timestamp with time zone.
    TimestampWithTimeZoneNull,
    /// Required UUID.
    Uuid,
    /// Optional UUID.
    UuidNull,
    /// Required unique UUID.
    UuidUniq,
    /// Required JSONB.
    JsonBinary,
    /// Optional JSONB.
    JsonBinaryNull,
}

impl ColType {
    fn to_def(&self, name: Alias) -> ColumnDef {
        match self {
            Self::PkAuto => big_pk_auto(name),
            Self::PkUuid => pk_uuid(name),
            Self::String => string(name),
            Self::StringNull => string_null(name),
            Self::StringUniq => string_uniq(name),
            Self::Text => text(name),
            Self::TextNull => text_null(name),
            Self::Integer => integer(name),
            Self::IntegerNull => integer_null(name),
            Self::BigInteger => big_integer(name),
            Self::BigIntegerNull => big_integer_null(name),
            Self::Double => double(name),
            Self::DoubleNull => double_null(name),
            Self::Boolean => boolean(name),
            Self::BooleanNull => boolean_null(name),
            Self::BooleanWithDefault(value) => boolean(name).default(*value).take(),
            Self::Date => date(name),
            Self::DateNull => date_null(name),
            Self::TimestampWithTimeZone => timestamp_with_time_zone(name),
            Self::TimestampWithTimeZoneNull => timestamp_with_time_zone_null(name),
            Self::Uuid => uuid(name),
            Self::UuidNull => uuid_null(name),
            Self::UuidUniq => uuid_uniq(name),
            Self::JsonBinary => ColumnDef::new(name).json_binary().not_null().take(),
            Self::JsonBinaryNull => ColumnDef::new(name).json_binary().null().take(),
        }
    }
}

fn normalize_table(table: &str) -> std::string::String {
    cruet::to_plural(table).to_snake_case()
}

fn reference_id(table: &str) -> std::string::String {
    format!("{}_id", cruet::to_singular(table).to_snake_case())
}

/// Create a table with `created_at` and `updated_at`.
///
/// `refs` lists `(parent_table, column)`. An empty column means
/// `<parent>_id`, and a `?` suffix on the parent makes the reference
/// optional.
///
/// # Errors
///
/// Propagates the database error.
pub async fn create_table(
    m: &SchemaManager<'_>,
    table: &str,
    cols: &[(&str, ColType)],
    refs: &[(&str, &str)],
) -> Result<(), DbErr> {
    let table = normalize_table(table);
    let mut stmt = Table::create()
        .table(Alias::new(&table))
        .if_not_exists()
        .take();
    stmt.col(timestamp_with_time_zone(Alias::new("created_at")).default(Expr::current_timestamp()));
    stmt.col(timestamp_with_time_zone(Alias::new("updated_at")).default(Expr::current_timestamp()));
    for (name, col) in cols {
        stmt.col(col.to_def(Alias::new(*name)));
    }
    for (parent, column) in refs {
        let (parent, nullable) = parent.strip_suffix('?').map_or_else(
            || (normalize_table(parent), false),
            |stripped| (normalize_table(stripped), true),
        );
        let column = if column.is_empty() {
            reference_id(&parent)
        } else {
            (*column).to_string()
        };
        if !cols.iter().any(|(name, _)| *name == column) {
            let col = if nullable {
                ColType::BigIntegerNull
            } else {
                ColType::BigInteger
            };
            stmt.col(col.to_def(Alias::new(&column)));
        }
        let mut fk = ForeignKey::create();
        fk.name(format!("fk-{table}-{column}-to-{parent}"));
        fk.from(Alias::new(&table), Alias::new(&column));
        fk.to(Alias::new(parent), Alias::new("id"));
        if nullable {
            fk.on_delete(ForeignKeyAction::SetNull);
            fk.on_update(ForeignKeyAction::NoAction);
        } else {
            fk.on_delete(ForeignKeyAction::Cascade);
            fk.on_update(ForeignKeyAction::Cascade);
        }
        stmt.foreign_key(&mut fk);
    }
    m.create_table(stmt).await
}

/// Drop a table.
///
/// # Errors
///
/// Propagates the database error.
pub async fn drop_table(m: &SchemaManager<'_>, table: &str) -> Result<(), DbErr> {
    m.drop_table(
        Table::drop()
            .table(Alias::new(normalize_table(table)))
            .to_owned(),
    )
    .await
}

/// Add a column.
///
/// # Errors
///
/// Propagates the database error.
pub async fn add_column(
    m: &SchemaManager<'_>,
    table: &str,
    name: &str,
    col: ColType,
) -> Result<(), DbErr> {
    m.alter_table(
        Table::alter()
            .table(Alias::new(normalize_table(table)))
            .add_column(col.to_def(Alias::new(name)))
            .to_owned(),
    )
    .await
}

/// Remove a column.
///
/// # Errors
///
/// Propagates the database error.
pub async fn remove_column(m: &SchemaManager<'_>, table: &str, name: &str) -> Result<(), DbErr> {
    m.alter_table(
        Table::alter()
            .table(Alias::new(normalize_table(table)))
            .drop_column(Alias::new(name))
            .to_owned(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_names_are_pluralised_snake_case() {
        assert_eq!(normalize_table("user"), "users");
        assert_eq!(normalize_table("users"), "users");
        assert_eq!(normalize_table("CarePathway"), "care_pathways");
    }

    /// The names services have in their databases. `cruet` 2 changed some of them in 0.30, and
    /// a new version that changes one is a breaking change: a new database would get other
    /// names than a migration gave the old one, and a later migration would miss its table.
    #[test]
    fn the_names_a_migration_makes_do_not_change() {
        for (table, made) in [
            ("person", "people"),
            ("people", "people"),
            ("Person", "people"),
            ("child", "children"),
            ("men", "men"),
            ("status", "statuses"),
            ("address", "addresses"),
            ("address2", "address2"),
            ("diagnosis", "diagnoses"),
            ("Index", "indices"),
            ("Equipment", "equipment"),
            ("series", "series"),
        ] {
            assert_eq!(normalize_table(table), made, "{table}");
        }
        for (table, column) in [
            ("people", "person_id"),
            ("children", "child_id"),
            ("men", "man_id"),
            ("statuses", "status_id"),
            ("addresses", "address_id"),
            ("diagnoses", "diagnosis_id"),
            ("care_pathways", "care_pathway_id"),
        ] {
            assert_eq!(reference_id(table), column, "{table}");
        }
    }

    #[test]
    fn reference_columns_are_singular() {
        assert_eq!(reference_id("users"), "user_id");
    }

    #[test]
    fn each_column_type_makes_the_column_it_names() {
        use ColType::{
            BigInteger, BigIntegerNull, Boolean, BooleanNull, BooleanWithDefault, Date, DateNull,
            Double, DoubleNull, Integer, IntegerNull, JsonBinary, JsonBinaryNull, PkAuto, PkUuid,
            String, StringNull, StringUniq, Text, TextNull, TimestampWithTimeZone,
            TimestampWithTimeZoneNull, Uuid, UuidNull, UuidUniq,
        };
        for (col, made) in [
            (
                PkAuto,
                "bigint GENERATED BY DEFAULT AS IDENTITY NOT NULL PRIMARY KEY",
            ),
            (PkUuid, "uuid NOT NULL PRIMARY KEY"),
            (String, "varchar NOT NULL"),
            (StringNull, "varchar NULL"),
            (StringUniq, "varchar NOT NULL UNIQUE"),
            (Text, "text NOT NULL"),
            (TextNull, "text NULL"),
            (Integer, "integer NOT NULL"),
            (IntegerNull, "integer NULL"),
            (BigInteger, "bigint NOT NULL"),
            (BigIntegerNull, "bigint NULL"),
            (Double, "double precision NOT NULL"),
            (DoubleNull, "double precision NULL"),
            (Boolean, "bool NOT NULL"),
            (BooleanNull, "bool NULL"),
            (BooleanWithDefault(true), "bool NOT NULL DEFAULT TRUE"),
            (Date, "date NOT NULL"),
            (DateNull, "date NULL"),
            (TimestampWithTimeZone, "timestamp with time zone NOT NULL"),
            (TimestampWithTimeZoneNull, "timestamp with time zone NULL"),
            (Uuid, "uuid NOT NULL"),
            (UuidNull, "uuid NULL"),
            (UuidUniq, "uuid NOT NULL UNIQUE"),
            (JsonBinary, "jsonb NOT NULL"),
            (JsonBinaryNull, "jsonb NULL"),
        ] {
            let sql = Table::create()
                .table(Alias::new("t"))
                .col(col.to_def(Alias::new("c")))
                .to_string(PostgresQueryBuilder);
            let quote = if sql.contains('`') { '`' } else { '"' };
            let expected = format!("CREATE TABLE {quote}t{quote} ( {quote}c{quote} {made} )");
            assert_eq!(sql, expected, "{col:?}");
        }
    }
}
