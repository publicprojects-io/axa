# Tutorial: a to-do API on Postgres

The [quick start](../quickstart/index.md) builds a service with no database. This
tutorial reads through one that has one: the `todo-api` example, about 300 lines in a
single file. You run it, change nothing, and see why each part is there. Allow half an
hour.

Every Rust listing on this page is copied from
[`examples/todo-api/src/main.rs`](../../examples/todo-api/src/main.rs), which CI
builds, lints, and tests against a real Postgres. A test fails if a listing here stops
matching that file. The responses shown are from a run on 10 December 2026.

## What you need

- Rust 1.98 or later, and a C compiler, which Axa's TLS library needs.
- Postgres. The repository's `podman-compose.yml` starts one, or use your own.
- This repository, because the example builds against the `axa` beside it:

```sh
git clone https://github.com/publicprojects-io/axa.git
cd axa
```

## 1. Run it

Start Postgres, then the service:

```sh
podman-compose up -d postgres
cd examples/todo-api
export DB_URL=postgres://axa:axa@localhost:5432/axa_development
cargo run
```

The first build takes a few minutes. Then the log shows the migration running, and
ends with a line like this:

```
INFO axa::server: listening address="[::1]:1241"
```

In another terminal:

```sh
curl -X POST localhost:1241/api/todos -H 'content-type: application/json' -d '{"title":"Order the blood test"}'
```

```json
{"id":1,"title":"Order the blood test","completed":false}
```

```sh
curl -X PATCH localhost:1241/api/todos/1 -H 'content-type: application/json' -d '{"completed":true}'
curl localhost:1241/api/todos
```

```json
[{"id":1,"title":"Order the blood test","completed":true}]
```

Leave it running. The rest of this page explains what you just used.

## 2. The table

One migration, in `migrations/`, makes the table. The database holds the rule about
titles too, so a bug in the service cannot store a blank one:

```sql
CREATE TABLE todos (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    title TEXT NOT NULL CHECK (char_length(title) BETWEEN 1 AND 200),
    completed BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
```

## 3. The settings

A service says what it is called, and Axa reads everything else from the environment:

```rust
/// The settings for `environment`, with a database named `todo_api`.
fn config(environment: &Environment) -> Result<Config> {
    let defaults = Defaults {
        database: "todo_api",
        ..Defaults::default()
    };
    Config::from_env(environment, &defaults)
}
```

`database: "todo_api"` gives development a default URL,
`postgres://postgres:postgres@localhost:5432/todo_api_development`, used when `DB_URL`
is not set. Production has no default: it must be given `DB_URL`, and the URL must
demand TLS. [Configuration](../configuration/index.md) lists every variable.

## 4. Migrations at boot, when asked

```rust
/// The migrations in `migrations/`.
async fn migrator() -> Result<Migrator> {
    let directory = FilePath::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    Migrator::new(directory).await.map_err(axa::Error::wrap)
}

/// Run the migrations when the settings say to.
async fn migrate_if_asked(pool: &Pool, config: &Config) -> Result<()> {
    if config.database.auto_migrate {
        postgres_sqlx::migrate(pool, &migrator().await?)
            .await
            .map_err(axa::Error::wrap)?;
    }
    Ok(())
}
```

`auto_migrate` is on outside production. In production it is off unless
`DB_AUTO_MIGRATE` turns it on, because several instances starting at once should not
each change the schema. There, run the migration as a step of the deployment.

## 5. What goes in and out

Plain structs, with `serde`. `NewTodo` has no `id` or `completed`, so a caller cannot
set them:

```rust
/// A todo, as the API sends it.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Todo {
    id: i64,
    title: String,
    completed: bool,
}

impl From<(i64, String, bool)> for Todo {
    fn from((id, title, completed): (i64, String, bool)) -> Self {
        Self {
            id,
            title,
            completed,
        }
    }
}

/// A new todo.
#[derive(Deserialize)]
struct NewTodo {
    title: String,
}
```

The title is checked before the database is asked. `bad_request` makes a `400` whose
text the caller sees, so write it for them:

```rust
/// A title, trimmed, refused when blank or too long.
fn checked_title(title: &str) -> Result<String> {
    let title = title.trim();
    if title.is_empty() {
        return bad_request("title is blank");
    }
    if title.chars().count() > MAX_TITLE_CHARS {
        return bad_request("title is longer than 200 characters");
    }
    Ok(title.to_string())
}
```

## 6. A handler

A handler is an ordinary Axum handler. `State(ctx)` is Axa's context, and with the
`postgres-sqlx` feature `ctx.db` is a `PgPool`. The SQL is plain sqlx with bound
parameters, through the `sqlx` that Axa re-exports:

```rust
async fn create(State(ctx): State<AppContext>, Json(todo): Json<NewTodo>) -> Result<Response> {
    let title = checked_title(&todo.title)?;
    let row: (i64, String, bool) =
        sqlx::query_as("INSERT INTO todos (title) VALUES ($1) RETURNING id, title, completed")
            .bind(title)
            .fetch_one(&ctx.db)
            .await?;
    format::json(Todo::from(row))
}
```

The `?` after `.await` is where a database failure leaves the handler. Axa logs it and
answers `503` or `500` with fixed text: the caller never sees SQL, a table name, or a
connection string.

A record that is not there is a `404`, in one line:

```rust
async fn show(State(ctx): State<AppContext>, Path(id): Path<i64>) -> Result<Response> {
    let row: Option<(i64, String, bool)> =
        sqlx::query_as("SELECT id, title, completed FROM todos WHERE id = $1")
            .bind(id)
            .fetch_optional(&ctx.db)
            .await?;
    match row {
        Some(row) => format::json(Todo::from(row)),
        None => not_found(),
    }
}
```

## 7. The routes

```rust
/// The service's routes, with the health routes Axa adds.
fn routes() -> AppRoutes {
    AppRoutes::with_default_routes().add_route(
        Routes::new()
            .prefix("/api/todos")
            .add("/", get(list).post(create))
            .add("/{id}", get(show).patch(update).delete(remove)),
    )
}
```

`with_default_routes` adds `/_health/live`, `/_health/ready`, and `/_health/startup`.

## 8. Starting up

```rust
#[tokio::main]
async fn main() -> std::process::ExitCode {
    // A refused start is written as its message alone, for whoever operates the service.
    axa::cli::exit_code(run().await)
}

/// Read the settings, build the router, and serve until told to stop.
async fn run() -> Result<()> {
    let environment = Environment::from_env();
    let config = config(&environment)?;
    logger::init("todo_api", &config.logger);

    let pool = axa::db::connect(&config.database).await?;
    migrate_if_asked(&pool, &config).await?;

    let server_config = config.server.clone();
    let mut ctx = AppContext::new(environment, pool.clone(), config);
    // Not ready, and not started, while a migration is pending: in production nothing
    // migrates at boot, so this pod waits for the one that does.
    let migrations = std::sync::Arc::new(migrator().await?);
    ctx.health_checks = ctx.health_checks.clone().migrations(move || {
        let (pool, migrations) = (pool.clone(), migrations.clone());
        async move { postgres_sqlx::pending(&pool, &migrations).await }
    });
    let router = routes().into_app(ctx)?;
    server::serve(router, &server_config).await
}
```

Reading from the top of `run`:

1. The settings are read once. A setting that is wrong stops the service here.
2. The pool is opened, and the migrations run if asked.
3. The context takes the pool. From then on every handler has it as `ctx.db`.
4. `health_checks.migrations` makes readiness wait. While a migration is pending,
   `/_health/ready` answers `503` and names `migrations`, so a new instance gets no
   traffic before the schema its code needs is there.
5. `into_app` puts the standard middleware around the routes, and `serve` runs until
   the process is told to stop, then lets requests in flight finish.

`main` itself only turns the result into an exit status. `axa::cli::exit_code` writes
a refused start as one plain line, for whoever operates the service.

## 9. What a caller sees when things go wrong

Every refusal is an [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) problem, with
the media type `application/problem+json`. With the service still running:

```sh
curl -X POST localhost:1241/api/todos -H 'content-type: application/json' -d '{"title":"  "}'
```

```json
{"type":"about:blank","title":"Bad Request","status":400,"detail":"title is blank","code":"bad_request"}
```

```sh
curl -X POST localhost:1241/api/todos -H 'content-type: application/json' -d '{"name":"x"}'
```

```json
{"type":"about:blank","title":"Unprocessable Entity","status":422,"detail":"The request body does not fit this route","code":"unprocessable_entity"}
```

```sh
curl localhost:1241/api/todos/999
```

```json
{"type":"about:blank","title":"Not Found","status":404,"detail":"Resource was not found","code":"not_found"}
```

The second answer does not repeat the body, and none of them says anything about the
database. Each response also carries an `x-request-id` header, which is on every log
line for that request, so a caller's report can be matched to the log.

## 10. Start it as production would

Stop the service with Ctrl-C, then:

```sh
APP_ENV=production DB_URL=postgres://axa:axa@db.internal:5432/todo cargo run
```

```
error: DB_URL must demand TLS in production, with sslmode set to require, verify-ca, or verify-full for Postgres, or ssl-mode set to REQUIRED, VERIFY_CA, or VERIFY_IDENTITY for MySQL, unless DB_ALLOW_INSECURE is set
```

The process exits with status 1 and serves nothing. Production refuses a setting that
is missing, invalid, or unsafe, and never falls back to a development value. That is
the behaviour a regulated service most needs from its framework:
[Axa in regulated services](../../help/regulated-services/index.md) lists the rest.

## 11. Test it

```sh
cargo test
```

Two tests run with no database. This one sends real requests through the whole
router, with a pool that never connects, because a bad request is refused before the
database is asked:

```rust
    #[tokio::test]
    async fn a_bad_request_is_a_problem_before_the_database_is_asked() {
        let app = app(unused_pool());
        let (status, body) = send(&app, "POST", "/api/todos", Some(r#"{"title":" "}"#)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("title is blank"));
        let (status, _) = send(&app, "POST", "/api/todos", Some(r#"{"name":"x"}"#)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, _) = send(&app, "GET", "/api/todos/not-a-number", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
```

The third test talks to Postgres, and is ignored unless you name a database it may
wipe:

```sh
podman-compose exec postgres createdb -U axa todo_api_test
AXA_TEST_DB_URL=postgres://axa:axa@localhost:5432/todo_api_test cargo test -- --ignored
```

It drops and recreates `todos`, so never point it at a database that holds anything
else.

## Where next

| To add | Read |
|---|---|
| Bearer tokens, and records kept apart by tenant | The [multi-tenant example](../../examples/multi-tenant/README.md) |
| A write that runs once when a caller retries | [Idempotency keys](../../help/idempotency-keys/index.md) |
| Work after the response, and schedules | [Background jobs](../../help/background-jobs/index.md) |
| Events that commit with the record | [The transactional outbox](../../help/transactional-outbox/index.md) |
| Paging a long list | `cursor-pagination`, in [Features](../features/index.md) |
| A new service of your own | The [service template](../../templates/service-template/README.md) |
| What to check before real traffic | The [deployment security checklist](../../help/security-checklist/index.md) |
