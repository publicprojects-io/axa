//! Compile-time and behavioral parity matrix across all four Postgres adapters
//! (`T-230`, `DB-12`) plus Prometheus connection and pool collector wiring (`T-233`, `PRM-4`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "RCA-SCOPE-4: integration test helpers may unwrap"
)]

#[cfg(all(
    feature = "postgres-sqlx",
    feature = "postgres-seaorm",
    feature = "postgres-diesel",
    feature = "postgres-toasty"
))]
#[test]
fn all_four_postgres_adapters_share_identical_safety_surface_and_rules() {
    use axa::{
        postgres_diesel as dsl, postgres_seaorm as sor, postgres_sqlx as sqx,
        postgres_toasty as toa,
    };

    // 1) Compile-time shape check: every adapter exposes the same safety functions.
    let _ = sqx::verify_transaction_locals;
    let _ = sor::verify_transaction_locals;
    let _ = dsl::verify_transaction_locals;
    let _ = toa::verify_transaction_locals;

    let _ = sqx::row_security::<&str>;
    let _ = sor::row_security::<&str>;
    let _ = dsl::row_security::<&str>;
    let _ = toa::row_security::<&str>;

    let _ = sqx::row_security_for_role::<&str>;
    let _ = sor::row_security_for_role::<&str>;
    let _ = dsl::row_security_for_role::<&str>;
    let _ = toa::row_security_for_role::<&str>;

    let _ = sqx::is_stale_plan;
    let _ = sor::is_stale_plan;
    let _ = dsl::is_stale_plan;
    let _ = toa::is_stale_plan;

    let _ = sqx::note_stale_plan;
    let _ = sor::note_stale_plan;
    let _ = dsl::note_stale_plan;
    let _ = toa::note_stale_plan;

    let _ = sqx::ping;
    let _ = sor::ping;
    let _ = dsl::ping;
    let _ = toa::ping;

    // 2) `quote_identifier` agrees across all four adapters on every valid and hostile input.
    for ident in [
        "users",
        "_private_1",
        "",
        "1leading",
        "Upper",
        "a b",
        "a\"b",
        "a;DROP",
        "a.b",
    ] {
        let a = sqx::quote_identifier(ident);
        assert_eq!(a, sor::quote_identifier(ident), "seaorm drift on {ident:?}");
        assert_eq!(a, dsl::quote_identifier(ident), "diesel drift on {ident:?}");
        assert_eq!(a, toa::quote_identifier(ident), "toasty drift on {ident:?}");
    }

    // 3) `is_custom_setting` agrees across all four adapters (refusing built-in GUCs).
    for setting in [
        "app.tenant",
        "app.user_id",
        "a.b.c",
        "role",
        "search_path",
        "session_authorization",
        "app.",
        ".tenant",
        "App.Tenant",
        "app.tenant; RESET ROLE",
        "",
    ] {
        let a = sqx::is_custom_setting(setting);
        assert_eq!(
            a,
            sor::is_custom_setting(setting),
            "seaorm drift on {setting:?}"
        );
        assert_eq!(
            a,
            dsl::is_custom_setting(setting),
            "diesel drift on {setting:?}"
        );
        assert_eq!(
            a,
            toa::is_custom_setting(setting),
            "toasty drift on {setting:?}"
        );
    }

    // 4) `PoolConfig::connection_uri` and `RowSecurity::holds` agree across all four adapters.
    assert_uri_and_row_security_parity();
}

#[cfg(all(
    feature = "postgres-sqlx",
    feature = "postgres-seaorm",
    feature = "postgres-diesel",
    feature = "postgres-toasty"
))]
fn assert_uri_and_row_security_parity() {
    use axa::{
        postgres_diesel as dsl, postgres_seaorm as sor, postgres_sqlx as sqx,
        postgres_toasty as toa,
    };

    for (uri, timeout, app_name, read_only) in [
        ("postgres://app@db/app", 5_000_u64, "orders", true),
        (
            "postgres://db/app?application_name=mine",
            0_u64,
            "orders",
            false,
        ),
        (
            "postgres://db/app?%6fptions=-c%20work_mem%3D64MB",
            5_000_u64,
            "",
            false,
        ),
        ("postgres://db/app#frag", 0_u64, "orders", false),
    ] {
        let mut s = sqx::PoolConfig::new(uri);
        s.statement_timeout_ms = timeout;
        s.application_name = app_name.to_string();
        s.read_only = read_only;

        let mut o = sor::PoolConfig::new(uri);
        o.statement_timeout_ms = timeout;
        o.application_name = app_name.to_string();
        o.read_only = read_only;

        let mut d = dsl::PoolConfig::new(uri);
        d.statement_timeout_ms = timeout;
        d.application_name = app_name.to_string();
        d.read_only = read_only;

        let mut t = toa::PoolConfig::new(uri);
        t.statement_timeout_ms = timeout;
        t.application_name = app_name.to_string();
        t.read_only = read_only;

        assert_eq!(
            s.connection_uri().ok(),
            o.connection_uri().ok(),
            "seaorm uri drift on {uri}"
        );
        assert_eq!(
            s.connection_uri().ok(),
            d.connection_uri().ok(),
            "diesel uri drift on {uri}"
        );
        assert_eq!(
            s.connection_uri().ok(),
            t.connection_uri().ok(),
            "toasty uri drift on {uri}"
        );
    }

    // 5) `RowSecurity::holds` agrees across all four adapters.
    for (bypasses, unprotected) in [
        (false, Vec::new()),
        (true, Vec::new()),
        (false, vec!["todos".to_string()]),
        (true, vec!["todos".to_string()]),
    ] {
        let a = sqx::RowSecurity {
            role: "app".to_string(),
            bypasses,
            unprotected: unprotected.clone(),
        }
        .holds();
        assert_eq!(
            a,
            sor::RowSecurity {
                role: "app".to_string(),
                bypasses,
                unprotected: unprotected.clone(),
            }
            .holds()
        );
        assert_eq!(
            a,
            dsl::RowSecurity {
                role: "app".to_string(),
                bypasses,
                unprotected: unprotected.clone(),
            }
            .holds()
        );
        assert_eq!(
            a,
            toa::RowSecurity {
                role: "app".to_string(),
                bypasses,
                unprotected,
            }
            .holds()
        );
    }
}

#[cfg(feature = "prometheus")]
#[tokio::test]
async fn server_and_db_prometheus_collectors_render_live_gauges() {
    let registry = axa::prometheus::Registry::new();
    let _conn = axa::server::register_prometheus_metrics(&registry).unwrap();

    #[cfg(all(
        feature = "postgres-sqlx",
        not(any(
            feature = "postgres-seaorm",
            feature = "postgres-diesel",
            feature = "postgres-toasty",
            feature = "mysql-sqlx",
            feature = "mysql-seaorm",
            feature = "mysql-diesel",
            feature = "mysql-toasty",
            feature = "sqlite-sqlx",
            feature = "sqlite-seaorm",
            feature = "sqlite-diesel",
        ))
    ))]
    {
        let pool = axa::postgres_sqlx::sqlx::postgres::PgPoolOptions::new()
            .max_connections(7)
            .connect_lazy("postgres://localhost/unused")
            .unwrap();
        let snap = axa::db::pool_snapshot(&pool);
        assert_eq!(snap.max, Some(7));
        let _primary = axa::db::register_prometheus_metrics(&registry, "primary", pool).unwrap();
        let replica = axa::postgres_sqlx::sqlx::postgres::PgPoolOptions::new()
            .max_connections(3)
            .connect_lazy("postgres://localhost/unused")
            .unwrap();
        let _replica = axa::db::register_prometheus_metrics(&registry, "replica", replica).unwrap();
    }

    let text = axa::prometheus::render(&registry);
    assert!(text.contains("axa_http_connections_open "), "{text}");
    assert!(
        text.contains("axa_http_connection_limit_waits_total "),
        "{text}"
    );
    #[cfg(all(
        feature = "postgres-sqlx",
        not(any(
            feature = "postgres-seaorm",
            feature = "postgres-diesel",
            feature = "postgres-toasty",
            feature = "mysql-sqlx",
            feature = "mysql-seaorm",
            feature = "mysql-diesel",
            feature = "mysql-toasty",
            feature = "sqlite-sqlx",
            feature = "sqlite-seaorm",
            feature = "sqlite-diesel",
        ))
    ))]
    for line in [
        r#"axa_db_pool_max_connections{pool="primary"} 7"#,
        r#"axa_db_pool_max_connections{pool="replica"} 3"#,
    ] {
        assert!(text.contains(line), "no {line} in\n{text}");
    }
}
