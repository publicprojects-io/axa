# Upgrading to Axa 0.30

This covers a service on 0.29. A service that uses neither SeaORM's schema helpers nor
`maud` upgrades by changing the versions alone, on Rust 1.99 or newer. One that calls
`axa::schema` in its migrations must [check its table names first](#check-the-names-of-your-tables).
The [changelog](../../CHANGELOG.md) says what each change is for.

A service on 0.29 that runs `cargo update` gets none of this but one fix, as each crate that
changed what it does moved by a minor version. The fix is `axa-web-session` 0.4.1. **With
sessions in a database, 0.4.0 could sign a user out when their browser sent several requests at
once** (SES-16), so run `cargo update -p axa-web-session` now if you cannot upgrade yet.

## Check the names of your tables

**This is for a service whose migrations call `axa::schema`**, the helpers of
`axa-postgres-seaorm`, `axa-mysql-seaorm`, and `axa-sqlite-seaorm`. `create_table`,
`drop_table`, `add_column`, and `remove_column` make a table's name from the word they are
given, and a reference's column from its parent. They now do so with `cruet` 2, which knows
more English, and **makes other names from some words** (SEA-1, MYO-11, SLO-10).

A migration that has run does not run again, so a database you have keeps its names. A new
one, such as a test's or another region's, gets the new names, and your entities and SQL will
not match it. A later migration looks for the new name, and fails on the old database.

Most names in lower case are as they were. These are not:

| Given | 0.29 made | 0.30 makes |
|---|---|---|
| A reference to `people` or `person` | `people_id` | `person_id` |
| A reference to `children` or `child` | `children_id` | `child_id` |
| A plural that does not end in `s`, such as `men`, `women`, `feet`, or `teeth` | `mens`, and `men_id` | `men`, and `man_id` |
| A name that ends in a digit, such as `address2` | `address2s` | `address2` |

A name that begins with a capital changes far more often, as 0.29 knew its irregular words only
in lower case:

| Given | 0.29 made | 0.30 makes |
|---|---|---|
| `Person`, `Child`, `Man` | `persons`, `childs`, `mans` | `people`, `children`, `men` |
| `Index`, `Matrix`, `Criterion` | `indexes`, `matrixes`, `criterions` | `indices`, `matrices`, `criteria` |
| `Equipment`, `Information`, `Software` | `equipments`, `informations`, `softwares` | `equipment`, `information`, `software` |
| `Alias`, `Axis`, `Quiz` | `alias`, `axis`, `quizs` | `aliases`, `axes`, `quizzes` |

The last word of a longer name goes the same way: `CarePerson` was `care_persons`, and is
`care_people`.

**The tables are examples, so compare the two schemas.** Migrate an empty database with each
version, and look for a difference. On Postgres:

```sh
pg_dump --schema-only "$DB_WITH_0_29" > before.sql
pg_dump --schema-only "$DB_WITH_0_30" > after.sql
diff before.sql after.sql
```

No difference in a name means there is nothing to do. Where there is one, keep the old name:

- **A reference's column:** name it. `&[("people", "")]` becomes `&[("people", "people_id")]`.
- **A table:** the helpers have no way to be told a name. Write that table's migrations, and
  those of a table that refers to it, with SeaORM's own `Table::create()`, `Table::alter()`,
  and `Table::drop()`, and `Alias::new("mens")`.

Changing a migration that has run changes only what a new database gets, which is what is
wanted here. Compare the schemas again once it is done.

## What will not compile or build

| Change | What to do |
|---|---|
| The minimum Rust is 1.99 | `rustup update` |
| `axa-test` 0.21 is the one for `axa` 0.30 | Set `axa-test = "0.21"` in `[dev-dependencies]` |
| `axa::maud` is on `maud` 0.28 | Set `maud = "0.28"` in your own manifest, and change the names below |
| `axa::queue::SETUP_STATEMENTS` has 22 statements | Nothing, unless you wrote its type out |

| `maud` 0.27 | `maud` 0.28 |
|---|---|
| `Markup` | `Html` |
| `PreEscaped("<b>")`, of a constant | `Html::from_already_escaped_const("<b>")` |
| `PreEscaped(string)` | `Html::from_already_escaped(string)` |
| `Render`, with `render_to(&self, buffer: &mut String)` | `ToHtml`, with `append_html_to(&self, output: &mut Output)` |

Each value is still escaped, unless it is `Html` already. A `Render` that pushed to the string
wrote markup as it was. `Output::push` escapes, so write what is markup through `html!`.

## What changes at run time

| Change | What to do |
|---|---|
| `Queue::connect` makes an index, `axa_queue_running`, the first time it runs on Postgres (WRK-51) | Nothing on a small table. On a large one, [make it beforehand](../background-jobs/index.md#upgrading) with `CONCURRENTLY`, as no job can be queued while it is made |
| `Queue::connect_existing` makes nothing | Run `SETUP_STATEMENTS` in a migration to have the index. The queue works without it, as slowly as it did |
