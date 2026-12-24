# axa Visual Architecture Diagram

Mermaid diagrams of axa 0.29.0's structure. Each diagram follows a description in words
that carries the same content, so nothing here depends on seeing the picture or its
colours. [architecture](../architecture/index.md) has the detail.

---

## Table of Contents

1. [High-Level Architecture](#high-level-architecture)
2. [Core Crate Structure](#core-crate-structure)
3. [Optional Features Ecosystem](#optional-features-ecosystem)
4. [Request Lifecycle Flow](#request-lifecycle-flow)
5. [Middleware Stack Order](#middleware-stack-order)
6. [Database Integration](#database-integration)
7. [Feature Categories](#feature-categories)

---

## High-Level Architecture

A service's `main.rs` calls axa's functions to read its configuration, build its
context, turn its routes into an Axum router, and serve it; axa runs on Axum, Axum on
Tokio, and Tokio on the operating system.

```mermaid
flowchart TB
    subgraph UserService["Your service: main.rs"]
        A["Your handlers"] --> C["Your routes"]
        C --> D["Axum router"]
    end

    subgraph axa["axa library"]
        direction TB
        B2["routes<br/>Routes, AppRoutes"]
        C2["config<br/>Config, Defaults, Settings"]
        D2["context<br/>AppContext"]
        E2["middleware<br/>the standard stack"]
        F2["error<br/>Error, Result, problems"]
        G2["server<br/>connection limits, graceful shutdown"]
        H2["health<br/>/_health/live, /_health/ready, /_health/startup"]
        I2["logger<br/>level, format, filter"]
    end

    UserService -->|calls| axa
    axa -->|runs on| Axum
    Axum -->|runs on| Tokio
    Tokio -->|runs on| OS["Operating system"]
```

---

## Core Crate Structure

The `axa` crate with no features on holds these modules: routes, config, context,
middleware, error, server, health, logger, format, extract, conditional, client, cli,
task, worker, store, db, operator, boot, and prelude.

```mermaid
mindmap
  root((axa))
    routes
      Routes
      AppRoutes
    config
      Config
      Defaults
      Settings
    context
      AppContext
      Shared store
    middleware
      Standard stack
      apply
      Route body limit
    error
      Error
      Result
      RFC 9457 problems
    server
      Connection limits
      Timeouts
      Graceful shutdown
    health
      Live
      Ready
      Startup
      Named checks
    logger
      Level
      Format
      Filter
    format
      JSON and text
      Downloads
    extract
      Json
      Path
      Query
      Form
    cli
      start
      db
      task
      check
      health
    worker and task
      Background workers
      Named tasks
    boot
      TestApp
    prelude
      Handler imports
```

---

## Optional Features Ecosystem

axa has 43 optional features, none on by default, and most re-export one crate under
`axa::`. The diagram groups them: eleven database features across Postgres, MySQL, and
SQLite, plus SQL Server; jobs and events; authentication; requests coming in; requests
going out and files; pages; caching; observability; and API documents.

```mermaid
flowchart LR
    axa(("axa"))

    axa --> DB["Databases"]
    DB --> DB1["postgres-sqlx, postgres-seaorm,<br/>postgres-diesel, postgres-toasty"]
    DB --> DB2["mysql-sqlx, mysql-seaorm,<br/>mysql-diesel, mysql-toasty"]
    DB --> DB3["sqlite-sqlx, sqlite-seaorm,<br/>sqlite-diesel"]
    DB --> DB4["mssql"]

    axa --> JOBS["Jobs and events"]
    JOBS --> J1["queue, outbox,<br/>outbox-encryption"]

    axa --> AUTH["Authentication"]
    AUTH --> A1["paseto, keycloak,<br/>api-tokens, session"]

    axa --> IN["Requests in"]
    IN --> I1["upload, idempotency, versioning,<br/>cursor-pagination, ratelimit,<br/>ratelimit-postgres, ratelimit-redis"]

    axa --> OUT["Requests out and files"]
    OUT --> O1["http-client, webhooks,<br/>mail, storage"]

    axa --> PAGES["Pages"]
    PAGES --> P1["tera, maud, minijinja"]

    axa --> CACHE["Caching"]
    CACHE --> C1["redis"]

    axa --> OBS["Observability"]
    OBS --> OB1["tracing, opentelemetry,<br/>prometheus, prometheus-tokio"]

    axa --> DOCS["API documents"]
    DOCS --> D1["openapi"]

    axa --> TLS["Transport"]
    TLS --> T1["post-quantum-cryptography, zstd"]
```

The features `model` and `problem` are not drawn: every database feature turns on
`model`, and `problem` adds nothing. `axa-test` is a dev-dependency, not a feature.

---

## Request Lifecycle Flow

A request is accepted, has its headers read within a time limit, and is given a
request id and a client address. It then passes through the standard middleware to the
matched route's handler. The response returns through the same middleware, where an
error becomes an RFC 9457 problem and the security headers, CORS headers, and request
id are added, and it is sent to the client.

```mermaid
flowchart TD
    A["Client sends an HTTP request"] --> B["Connection accepted<br/>MAX_CONNECTIONS"]
    B --> C["Headers read<br/>HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS"]
    C --> D["Request id assigned<br/>the caller's x-request-id, cleaned, or a new UUID"]
    D --> E["Client address worked out<br/>TRUSTED_PROXIES"]
    E --> F["Standard middleware, outermost first"]
    F --> G["Your own layers"]
    G --> H["Route matched"]
    H --> I["Handler runs: your code"]
    I --> J["An error becomes an RFC 9457 problem"]
    J --> K["Response returns through the middleware<br/>security headers, CORS headers, request id"]
    K --> L["Response sent<br/>SEND_STALL_TIMEOUT_SECONDS"]
```

---

## Middleware Stack Order

`middleware::apply` adds the standard stack, which has sixteen parts. From the outermost
to the innermost they are:
sensitive headers, request id, client address, tracing, security headers, CORS, the
cross-site guard, the timeout, not modified, compression, no store, refusal shaping,
the body limit on the bytes sent, request decompression, the body limit on the decoded
bytes, and panic catching. Your own layers and then your handlers sit inside them all.
A request passes down this list, and its response back up it.

```mermaid
flowchart TD
    Request["Incoming request"] --> L1["1. Sensitive headers<br/>authorization and cookies never reach a log"]
    L1 --> L2["2. Request id<br/>keeps the caller's x-request-id once cleaned, or mints one"]
    L2 --> L3["3. Client address<br/>believes X-Forwarded-For only from TRUSTED_PROXIES"]
    L3 --> L4["4. Tracing<br/>one line per request: id, method, route template, never the path"]
    L4 --> L5["5. Security headers<br/>nosniff, DENY, no-referrer, COOP, CORP, permissions-policy,<br/>CSP and HSTS when set; a handler's own value wins"]
    L5 --> L6["6. CORS<br/>only for origins CORS_ALLOWED_ORIGINS lists"]
    L6 --> L7["7. Cross-site guard<br/>403 for a cross-site unsafe method or WebSocket upgrade"]
    L7 --> L8["8. Timeout<br/>408 after REQUEST_TIMEOUT_SECONDS, or a route's own;<br/>504 for a method that may have written"]
    L8 --> L9["9. Not modified<br/>304 for a GET or HEAD holding its answer's ETag"]
    L9 --> L10["10. Compression<br/>when on, never a no-store or cookie response"]
    L10 --> L11["11. No store<br/>cache-control: no-store on a response that sets a cookie"]
    L11 --> L12["12. Refusal shaping<br/>plain-text and bare errors become problems"]
    L12 --> L13["13. Body limit on the bytes sent<br/>413 past HTTP_REQUEST_BODY_LIMIT_BYTE_COUNT"]
    L13 --> L14["14. Request decompression<br/>415 for an encoding it cannot decode"]
    L14 --> L15["15. Body limit on the decoded bytes<br/>413 past the same limit"]
    L15 --> L16["16. Panic catching<br/>a handler's panic is a generic 500"]
    L16 --> Own["Your own layers<br/>added with into_app_with"]
    Own --> Handler["Your handler"]
    Handler -->|"the response returns up the same layers"| Client["Response sent to the client"]
```

A layer added to the router after `apply` sits outside all of them: its refusals get no
request id, security headers, or CORS headers.

---

## Database Integration

`Config` reads `DB_URL`, `axa::db::connect` opens a pool with the one database crate the
feature chose, and that pool is `AppContext::db`. Each database crate sits on one
library: sqlx, SeaORM, Diesel, or Toasty. The job queue is separate: the `queue` feature
uses `axa-postgres-job-queue`, and `axa-mysql-job-queue` and `axa-sqlite-job-queue` are
crates a service adds directly. SQL Server, with `axa-mssql`, is a pool of its own beside
`AppContext::db`.

```mermaid
flowchart TB
    subgraph Core["axa core"]
        B["Config"] --> C["DB_URL, from the environment"]
        C --> D["axa::db::connect"]
        D --> A["AppContext::db, the pool"]
    end

    subgraph Postgres["Postgres"]
        PG1["axa-postgres-sqlx"]
        PG2["axa-postgres-seaorm"]
        PG3["axa-postgres-diesel"]
        PG4["axa-postgres-toasty"]
    end

    subgraph MySQL["MySQL"]
        MY1["axa-mysql-sqlx"]
        MY2["axa-mysql-seaorm"]
        MY3["axa-mysql-diesel"]
        MY4["axa-mysql-toasty"]
    end

    subgraph SQLite["SQLite"]
        SQ1["axa-sqlite-sqlx"]
        SQ2["axa-sqlite-seaorm"]
        SQ3["axa-sqlite-diesel"]
    end

    subgraph Jobs["Job queues"]
        JQ1["axa-postgres-job-queue<br/>the queue feature"]
        JQ2["axa-mysql-job-queue<br/>added directly"]
        JQ3["axa-sqlite-job-queue<br/>added directly"]
    end

    MS["axa-mssql<br/>the mssql feature, a pool of its own"]

    D -->|"one of"| Postgres
    D -->|"one of"| MySQL
    D -->|"one of"| SQLite

    PG1 --> SQLx["sqlx"]
    MY1 --> SQLx
    SQ1 --> SQLx
    PG2 --> SeaORM
    MY2 --> SeaORM
    SQ2 --> SeaORM
    PG3 --> Diesel
    MY3 --> Diesel
    SQ3 --> Diesel
    PG4 --> Toasty
    MY4 --> Toasty
```

---

## Feature Categories

The workspace has 39 crates beside `axa` itself. The diagram counts them by category:
two that are always included, twelve database crates, three job queues, three for
authentication, three for observability, one for API documents, one cache, ten for
web requests and pages, one outbox, two for request safety, and one of test helpers.

```mermaid
flowchart TB
    axa(("axa core"))

    subgraph Always["Always included: 2 crates"]
        ENV["axa-environment"]
        PROB["axa-problem"]
    end

    subgraph Database["Database: 12 crates"]
        PGSQL["Postgres<br/>sqlx, SeaORM, Diesel, Toasty"]
        MYSQL["MySQL<br/>sqlx, SeaORM, Diesel, Toasty"]
        SQLITE["SQLite<br/>sqlx, SeaORM, Diesel"]
        MSSQL["axa-mssql"]
    end

    subgraph JobQueue["Job queue: 3 crates"]
        PGJQ["axa-postgres-job-queue"]
        MYJQ["axa-mysql-job-queue"]
        SQJQ["axa-sqlite-job-queue"]
    end

    subgraph Authentication["Authentication: 3 crates"]
        PASETO["axa-paseto-auth"]
        KEYCLOAK["axa-keycloak-auth"]
        TOKENS["axa-api-tokens"]
    end

    subgraph Observability["Observability: 3 crates"]
        TRACING["axa-tracing"]
        OTEL["axa-opentelemetry"]
        PROM["axa-prometheus-metrics"]
    end

    subgraph ApiDocs["API documents: 1 crate"]
        OPENAPI["axa-openapi-docs<br/>OpenAPI document and Swagger UI"]
    end

    subgraph Caching["Caching: 1 crate"]
        REDIS["axa-redis-cache<br/>Redis, or memory in one process"]
    end

    subgraph Web["Web: 10 crates"]
        SESSION["axa-web-session"]
        TPL["axa-tera-templates, axa-maud-templates,<br/>axa-minijinja-templates"]
        CURSOR["axa-cursor-pagination"]
        HOOKS["axa-webhooks, axa-http-client"]
        MAIL["axa-mail"]
        STORE["axa-storage-with-apache-arrow-and-aws"]
        VERSION["axa-accepts-version-negotiation"]
    end

    subgraph Outbox["Outbox: 1 crate"]
        OUTBOX["axa-transactional-outbox<br/>encryption is a feature of it"]
    end

    subgraph Safety["Request safety: 2 crates"]
        IDEMP["axa-idempotency-key"]
        RATELIMIT["axa-request-rate-limit"]
    end

    subgraph Testing["Testing: 1 crate"]
        TEST["axa-test<br/>a dev-dependency"]
    end

    axa --> Always
    axa --> Database
    axa --> JobQueue
    axa --> Authentication
    axa --> Observability
    axa --> ApiDocs
    axa --> Caching
    axa --> Web
    axa --> Outbox
    axa --> Safety
    axa --> Testing
```

---

## How to Use These Diagrams

1. **In GitHub**: Mermaid diagrams render automatically in Markdown files
2. **In VS Code**: Install the [Mermaid extension](https://marketplace.visualstudio.com/items?itemName=bierner.markdown-mermaid) for live preview
3. **Without a renderer, or with a screen reader**: read the paragraph before each
   diagram, which says what it shows
4. **For editing**: Use the [Mermaid Live Editor](https://mermaid.live) to modify and test diagrams

The diagrams use no colour to carry meaning. When you edit one, update the paragraph
before it, and check the names against `Cargo.toml` and `crates/`.

---

## See Also

- [architecture](../architecture/index.md) - Detailed architectural principles and design
- [features](../features/index.md) - Complete list of all available features
- [quickstart](../quickstart/index.md) - A first service, step by step
- [examples](../examples/index.md) - Usage examples and recipes
