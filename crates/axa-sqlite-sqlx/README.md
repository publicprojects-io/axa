# axa-sqlite-sqlx

SQLite pooling, migrations, and test resets over sqlx for Axum services, from the [axa](https://github.com/publicprojects-io/axa) family. It is the SQLite twin of `axa-postgres-sqlx`, with the same shape.

Every connection has foreign keys on, a busy timeout, and WAL for a file. URLs are `sqlite://path` or `sqlite::memory:`, and a missing file is created only when the URL says `?mode=rwc`.

Enable it through the `sqlite-sqlx` feature of `axa`, which makes its `Pool` the service's `AppContext::db`, or depend on this crate alone. See the crate documentation for usage.

## License

See [LICENSE.md](https://github.com/publicprojects-io/axa/blob/main/LICENSE.md).
