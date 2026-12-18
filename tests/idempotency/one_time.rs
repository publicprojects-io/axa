use axa::idempotency::Idempotency;
use axum::http::Method;
use sqlx::PgPool;

/// Cover the writes named here and no others, so that a route added later is left out
/// until someone has looked at what it answers. `/tokens` is left out for good: the
/// layer keeps a copy of each answer, and that one holds a secret.
pub fn covering_listed_writes(keys: Idempotency) -> Idempotency {
    keys.only(|method, path| method == Method::POST && matches!(path, "/things" | "/orders"))
}

/// The service's own tables: who may issue, and what was issued. The key is the
/// caller's `Idempotency-Key`, and of the token there is only its hash.
pub const ONE_TIME_TABLES: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS token_issuers (
        caller TEXT PRIMARY KEY,
        revoked BOOLEAN NOT NULL DEFAULT FALSE
    )",
    "CREATE TABLE IF NOT EXISTS issued_tokens (
        caller TEXT NOT NULL REFERENCES token_issuers,
        request_key TEXT NOT NULL,
        token_id TEXT NOT NULL UNIQUE,
        token_hash TEXT NOT NULL,
        PRIMARY KEY (caller, request_key)
    )",
];

/// What became of a request to issue a token.
pub enum Issuance {
    /// Recorded now. Answer with the raw token, this once.
    New,
    /// Recorded by an earlier request with this key. Answer with this token's id, and
    /// say that the token itself is not shown again.
    Before { token_id: String },
    /// The caller may not issue tokens, or no longer may. Answer `403`.
    Refused,
}

/// Record a token under the caller's key, unless one is. It asks whether the caller may
/// issue before anything else, on a retry too, and holds that answer until it commits.
/// Send the raw token only after this has returned, as the record is then kept.
pub async fn record_issuance(
    pool: &PgPool,
    caller: &str,
    request_key: &str,
    token_id: &str,
    token_hash: &str,
) -> Result<Issuance, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let may_issue: Option<bool> =
        sqlx::query_scalar("SELECT NOT revoked FROM token_issuers WHERE caller = $1 FOR SHARE")
            .bind(caller)
            .fetch_optional(&mut *tx)
            .await?;
    if may_issue != Some(true) {
        return Ok(Issuance::Refused);
    }
    // A second request with the key waits here for the first to commit.
    let recorded = sqlx::query(
        "INSERT INTO issued_tokens (caller, request_key, token_id, token_hash)
         VALUES ($1, $2, $3, $4) ON CONFLICT (caller, request_key) DO NOTHING",
    )
    .bind(caller)
    .bind(request_key)
    .bind(token_id)
    .bind(token_hash)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let issuance = if recorded == 1 {
        Issuance::New
    } else {
        let token_id = sqlx::query_scalar(
            "SELECT token_id FROM issued_tokens WHERE caller = $1 AND request_key = $2",
        )
        .bind(caller)
        .bind(request_key)
        .fetch_one(&mut *tx)
        .await?;
        Issuance::Before { token_id }
    };
    tx.commit().await?;
    Ok(issuance)
}
