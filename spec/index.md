# Axa specification

This directory is the single source of truth for `axa`. Code conforms to the
spec, not the other way round. A change in behaviour is one change carrying
all three parts: spec edit, code edit, test edit.

Each requirement below has an id and names the test that proves it. A
requirement with no test is marked **unverified**, and that is a gap to close.

The licence options and the SPDX expression are in [Licenses](licenses/index.md).
What a service in a hospital, a clinic, or a public body needs from Axa, and what is
still open, is in [Regulated services](regulated-services/index.md).

## 1. Purpose

`axa` is an accessories library for Axum websites, databases, microservices, and more. sqlx is the
preferred way to reach a database, and `axa-postgres-seaorm` supports projects that keep
SeaORM. It exists so that a service can be audited by reading it: the SQL, the
middleware, and the startup path are all visible, with no framework between
the reader and the behaviour.

It holds the plumbing that is the same in every service, so that a defect is
fixed once and an auditor reads it once.

## 2. Scope

### In scope

- Route tables that become an ordinary Axum `Router`
- The standard HTTP middleware stack
- Conditional requests
- Health routes
- The error type and its HTTP mapping
- Configuration from the process environment
- Logging setup and graceful shutdown
- The shared command line, tasks, and background jobs
- A Postgres job queue, worker pool, and recurring schedules
- `Idempotency-Key` handling
- A transactional outbox and relay on Postgres
- Request-level test helpers
- SeaORM support, for projects leaving Loco

### Out of scope

- Domain logic, handlers, models, and SQL. These stay in each service.
- Broker clients, topics, and event envelopes. `axa` depends on no broker, and a
  service passes its publisher in.
- Verifying tokens and evaluating policy. These stay in `authentication-verifier`,
  and a service's own rules stay in the service. `axa-paseto-auth` is only the Axum layer
  that calls them. `axa-keycloak-auth` is the exception: it carries its own copy of what
  it needs, so that it can be run and audited alone.

### Must not be added

- Lifecycle hooks or traits a service implements to be driven by this crate.
  `boot::TestApp` is the one exception, and it exists only for tests.
- Route macros or code generation
- A dependency-injection container or plugin system
- A configuration language or configuration files
- A database abstraction
- A generic CRUD controller

## 3. Principles

| Id | Principle |
|---|---|
| P-1 | **Library, not framework.** A service's `main.rs` stays ordinary Axum and calls in. The control flow is readable from the service's own code. |
| P-2 | **Two consumers first, or one with a safety case.** Code is added only once two services need it, or once one service needs it to keep a control that a hazard log, a regulator, or a security review holds it to. |
| P-3 | **Fail closed.** A missing or unsafe production setting stops boot. It never falls back to a development value. |
| P-4 | **Generic errors.** Internal failure text is logged and never sent to a client. |
| P-5 | **Written afresh.** Loco is Apache-2.0 only and this crate offers seven licences, so its source is not copied. |
| P-6 | **New dependencies are raised first.** They are a cost every consumer pays. |
| P-7 | **A record is not state.** Where a row is evidence of something a service is answerable for, such as a disclosure, a refusal, or a decision, it is appended and never edited or deleted, and the database is given triggers that refuse it. State that is only a working copy, such as a cache, a lease, or a count, may change. A crate says which of its tables is which. |
| P-8 | **Final means final.** An outcome a service has called final is never undone by a helper. Putting work back is an act of its own, by a named person, and is kept as a record. |
| P-9 | **An outcome commits with its audit.** An API that records an outcome takes the caller's transaction, as `outbox::write` already does, so that a service's audit row and the outcome commit together or not at all. |
| P-10 | **The safe way is the only way.** When a safer or more reliable behaviour replaces a weaker one, the weaker one goes, in a breaking release, with an upgrade path. It is not kept as an option or a default. Where a service must choose, it chooses by passing something explicit, never by leaving a default alone. |

## 4. Requirements

### 4.1 Environment

| Id | Requirement | Test |
|---|---|---|
| ENV-1 | `APP_ENV` names the environment, and no other variable does. A blank value counts as unset. A name that is not UTF-8 is an unknown name, which is production-like, and not an unset one. | `only_app_env_names_the_environment`, `a_blank_name_counts_as_unset`, `a_name_that_is_not_utf8_is_unknown_and_not_unset`, `the_environment_is_read_from_the_process` |
| ENV-2 | `dev` and `prod` are accepted as short forms, in any case. | `parses_names_and_short_forms` |
| ENV-3 | Any name other than development and test is production-like. | `unknown_environment_is_production_like` |
| ENV-4 | With no name, a debug build is development and a release build is production, so a release binary started with no variables fails closed. The build is read from `cfg!(debug_assertions)`. | `a_debug_build_with_no_name_is_development`, `a_release_build_with_no_name_is_production`, `parsing_a_blank_name_follows_the_build`, and `with_no_name_this_build_decides`, which CI runs in a debug build and a release build |
| ENV-5 | A name means the same in every build. | `a_name_means_the_same_in_every_build` |
| ENV-6 | The lookup lives in `axa-environment`, which has no dependencies, and `axa` re-exports it, so a migration's guard cannot read the environment in a different order from its service. It is not optional. | `this_crate_has_no_dependencies`, `axa_reads_the_environment_through_the_lighter_crate` |

### 4.2 Configuration

| Id | Requirement | Test |
|---|---|---|
| CFG-1 | The default port is 1241. | `default_port_is_1241` |
| CFG-2 | A service may set its own port, and a separate production port. | `production_port_applies_only_in_production` |
| CFG-3 | Production with a database and no `DB_URL` refuses to boot. | `production_refuses_to_boot_without_a_database_url` |
| CFG-4 | A service with an empty `database` default needs no `DB_URL`. | `a_service_with_no_database_boots_in_production_without_one` |
| CFG-5 | Development and test default to a local database named `<database>_<environment>`. The Postgres user is `postgres`, the MySQL user is `root`, and SQLite uses a file with the suffix `.sqlite3`. | `development_and_test_get_a_local_database_named_for_the_environment`, `the_local_database_is_the_database_the_context_holds_and_names_no_framework` |
| CFG-6 | Only the `test` environment sets `dangerously_truncate`. | `only_tests_ever_truncate` |
| CFG-7 | Production does not migrate at boot by default. | `production_does_not_migrate_at_boot_by_default` |
| CFG-8 | Production refuses `*` as a CORS origin. | `production_refuses_a_wildcard_cors_origin` |
| CFG-9 | Production sends no CORS headers until origins are listed. | `production_sends_no_cors_headers_until_origins_are_listed` |
| CFG-10 | Outside production-like environments, an unparsable number keeps its default and raises a warning. | `an_unparsable_number_falls_back_to_the_default_with_a_warning` |
| CFG-11 | `1`, `true`, `yes`, and `on` mean true, and `0`, `false`, `no`, and `off` mean false. Outside production-like environments, anything else keeps the default and raises a warning. | `flags_accept_the_usual_spellings`, `a_flag_it_does_not_know_keeps_its_default_with_a_warning` |
| CFG-12 | The `test` environment runs jobs in the foreground unless `WORKER_MODE` says otherwise. | `tests_run_jobs_in_the_foreground` |
| CFG-13 | A production-like environment refuses a number, flag, level, format, worker mode, or log filter that is set but invalid. A value that is not UTF-8 is set, and is invalid. | `production_refuses_an_unparsable_number`, `a_number_out_of_range_is_refused`, `production_refuses_a_flag_it_does_not_know`, `production_refuses_a_name_it_does_not_know`, `a_bad_log_filter_is_refused_and_never_reaches_the_logger`, `a_value_that_is_not_utf8_is_refused_and_not_taken_for_unset` |
| CFG-14 | The refusal names every invalid variable and its value, and never the value under a secret-shaped name. | `every_problem_is_named_at_once`, `an_invalid_value_under_a_secret_name_is_not_printed` |
| CFG-15 | A blank value counts as unset for the settings of CFG-13 and for `DB_URL`. `CORS_ALLOWED_ORIGINS`, `BINDING`, and `HOST` keep a blank value. | `a_blank_value_counts_as_unset`, `production_refuses_a_blank_database_url` |
| CFG-16 | Warnings are kept on `Logger::warnings`, and `logger::init` writes them to stderr. Valid settings raise none. | `valid_settings_raise_no_warnings`, `check_shows_warnings_outside_production`, `settings_warnings_go_to_stderr_whatever_the_logging` |
| CFG-25 | The `Debug` text of `Database`, and so of `Config` and `AppContext`, hides any password in the connection string. `AppContext` names its database by type, as a Diesel pool has no `Debug` text, and shows the rest. | `debug_output_never_prints_a_password`, `a_pools_debug_text_holds_no_password`, `its_debug_text_names_the_database_by_type_and_shows_the_rest` |
| CFG-26 | The `Debug` text of `PoolConfig`, in `axa-postgres-sqlx`, `axa-postgres-seaorm`, `axa-postgres-diesel`, and `axa-postgres-toasty`, leaves the connection string out. | `debug_text_leaves_out_the_connection_string` |
| CFG-27 | `DB_STATEMENT_TIMEOUT_MS`, `DB_APPLICATION_NAME`, and `DB_READ_ONLY` set the Postgres session settings (SQX-12), and the first and last set MySQL's (MYX-15). The application name defaults to the database name stem, and production refuses one Postgres would change, and the timeout or read-only mode with SQLite, which has neither. | `session_settings_are_read_and_named_for_the_service_by_default`, `production_refuses_an_application_name_postgres_would_change`, `production_refuses_session_settings_on_sqlite`, `production_takes_session_settings_on_mysql` |
| CFG-28 | `config::Settings` reads a service's own variables by the rules of CFG-10, CFG-11, CFG-14, and CFG-15, and `required` notes an unset one. `finish` refuses a production-like environment with any problem, naming them all, and elsewhere gives them back. | `a_service_reads_its_own_settings_with_the_same_rules`, `production_refuses_a_services_problems_and_development_warns`, `a_services_secret_is_never_quoted` |
| CFG-29 | `Settings::secret` reads `NAME`, or the file `NAME_FILE` names, dropping its last line ending, a blank file counting as unset. Both set, or a file that cannot be read, is a problem that names the variable and never its value, which may be the secret set under the wrong name. `required_secret` also notes an unset one. | `a_secret_may_come_from_a_file`, `a_secret_set_twice_or_unreadable_is_refused`, `a_required_secret_that_is_unset_or_blank_is_a_problem` |
| CFG-30 | `DB_URL` may come from `DB_URL_FILE` as in CFG-29, and both set, or a file that cannot be read, fails in every environment. | `the_database_url_may_come_from_a_file` |
| CFG-31 | A setting `axa` once read under another name, in `config::RENAMED`, is refused in production, before anything else is read, naming the name to set in its place, and is a warning elsewhere, as `check` prints. `Settings::renamed` does the same for a service's own old names. Blank counts as unset. | `a_name_axa_no_longer_reads_is_refused_in_production_naming_its_replacement`, `a_service_names_its_own_retired_settings_too` |
| CFG-32 | A service's `Defaults` may state the request time limit, the CORS origins, HSTS, and compression, which hold in every environment, and the variable beats each. `None` keeps axa's default for the environment. Production refuses `*` from `Defaults` as from the variable (CFG-8), and `check` prints what is in effect. | `a_service_can_state_its_own_http_defaults`, `production_refuses_a_wildcard_cors_origin_from_a_services_defaults`, `check_reports_a_services_own_http_defaults` |
| CFG-33 | `Config::for_task` and `for_task_from_lookup` read as `from_lookup` does, except the settings in `config::LISTENER_ONLY`, and their old names in `RENAMED`, which keep their defaults, so that a task is never refused for a setting only a listening server reads. Every other setting is read and refused as for a start. Every name in `LISTENER_ONLY` is one `axa` reads, and `HOST` is not among them. | `a_task_is_not_refused_for_a_setting_only_the_listener_reads`, `every_listener_only_name_is_a_setting_axa_reads` |
| CFG-34 | `Settings::refuse` notes a problem that `finish` refuses in every environment, naming every problem with it, while the others stay warnings outside production. `Settings::retired` is `renamed` noted that way, for a service whose own old names never boot. Blank counts as unset, and `axa`'s own old names keep CFG-31. | `a_service_may_refuse_its_retired_settings_in_every_environment`, `a_refused_problem_fails_every_environment_and_others_only_production` |
| CFG-17 | `redact` hides the whole value of a secret-shaped name, the password in a URL, though it hold a `/`, `?`, `#`, or `@` unescaped, and any secret-shaped `key=value` pair. It errs towards hiding. | `redact_hides_secret_shaped_names`, `redact_hides_the_password_in_a_url`, `redact_hides_secret_pairs` |
| CFG-18 | `Config::apply_cli` applies `start --binding` and `--port`, and `health --port`, and nothing else. | `the_command_line_overrides_only_what_start_and_health_give` |
| CFG-19 | Production sends a strict `content-security-policy` unless `HTTP_CONTENT_SECURITY_POLICY` names one, and an empty `HTTP_CONTENT_SECURITY_POLICY` sends none. Elsewhere there is none by default. | `production_sends_a_strict_policy_by_default`, `development_sends_no_policy_by_default`, `a_service_can_name_its_own_policy_or_none` |
| CFG-20 | `HSTS_MAX_AGE_SECONDS` sets the HSTS lifetime, one year by default. | `the_hsts_max_age_can_be_set`, `production_sends_a_strict_policy_by_default` |
| CFG-21 | The database connect timeout is 5 seconds and the idle timeout 10 minutes, unless a service's `Defaults` or a variable says otherwise. | `the_database_timeouts_suit_a_real_database`, `a_service_can_state_its_own_database_defaults` |
| CFG-22 | Outside production a service migrates at boot unless `Defaults::auto_migrate` is off, and a variable beats that. | `development_migrates_at_boot_by_default`, `a_service_can_state_its_own_database_defaults` |
| CFG-23 | An unset smallest pool size follows a smaller largest one. A largest size of 0, or a smallest above the largest, is invalid as in CFG-13. | `a_small_largest_pool_size_carries_the_smallest_with_it`, `a_pool_that_cannot_exist_is_refused` |
| CFG-24 | Production refuses a `DB_URL` that could go in the clear: it must demand TLS (using each database's own parameter, `sslmode` on Postgres and `ssl-mode` on MySQL, percent-decoded with malformed escapes refused) or stay on this machine. It must do so as any driver reads it: every `sslmode` and `ssl-mode` given must demand TLS, or every host named, in the address, `host`, and `hostaddr`, must be local (on MySQL, which passes the last two over, the address alone). A `PGHOSTADDR` that names another machine is refused with a local Postgres `DB_URL`. `DB_ALLOW_INSECURE` lifts all of it. `require` encrypts without checking who answers, and `verify-full` is what checks. An address it cannot read is refused, and the error does not quote it. | `production_refuses_a_database_url_that_could_go_in_the_clear`, `production_accepts_a_database_url_that_stays_private`, `production_refuses_a_pghostaddr_that_leaves_this_machine_in_the_clear` |

The variables are listed in `README.md`.

### 4.3 Routes

| Id | Requirement | Test |
|---|---|---|
| RTE-1 | A group's `"/"` route is served at the prefix, with no trailing slash. | `a_trailing_slash_route_is_served_at_the_prefix`, `join_normalises_slashes` |
| RTE-2 | Two methods added on one path merge. | `two_methods_on_one_path_merge` |
| RTE-3 | Path parameters route. | `path_parameters_route` |
| RTE-4 | An unknown path is a `404`. | `an_unknown_path_is_404` |
| RTE-5 | `Routes` fields are public, so a service's tests can check what is mounted without booting it. | `groups_expose_what_they_mount` |
| RTE-6 | `AppRoutes::into_app` applies the standard middleware. | `into_app_applies_the_standard_middleware` |
| RTE-7 | `AppRoutes::mounted`, `Routes::mounted`, and `Handler::methods` list every route as `(method, full path)`. `HEAD` is left out beside `GET`, and a handler for every method shows as `ANY`, so a census cannot miss it. | `mounted_lists_every_method_and_full_path`, `mounted_includes_the_health_routes_and_a_handler_for_any_method`, `head_is_left_out_beside_get`, `methods_survive_a_layer` |
| RTE-8 | Methods come from `MethodRouter`'s debug text, the one place Axum says. A change in that text fails a test by name. | `the_debug_text_still_says_what_is_mounted` |
| RTE-9 | A path that matches no route, but would with its trailing slashes taken off, is a `308` to that form, keeping the query, for any method. No handler runs for it, so a guard judging the request by its path sees only the mounted form. A path with nothing mounted behind it, or whose form would begin `//` or `/\`, is the `404`. | `a_trailing_slash_is_a_308_to_the_mounted_form_keeping_the_query`, `a_slash_with_nothing_mounted_behind_it_is_a_404_and_never_leaves_the_site`, `the_redirect_runs_no_handler_and_passes_through_the_standard_stack` |
| RTE-10 | `AppRoutes::into_app_with` hands the routes, with no middleware, to a service's function and applies the standard middleware around what it returns, so a refusal written by a service's own layer has a request id and the security headers and is a problem. Its function's error is returned. | `a_services_own_layer_sits_inside_the_standard_middleware` |

### 4.4 Middleware

From the outside in: request id, tracing, security headers, CORS, the cross-site write
guard (MID-23 to MID-28), timeout, `304`s (CND-1), compression, refusal shaping, request
decompression (MID-29), body limit, panic catching.

| Id | Requirement | Test |
|---|---|---|
| MID-1 | Every response carries `x-request-id`. | `responses_carry_request_id_and_security_headers` |
| MID-2 | A caller's request id keeps only ASCII alphanumerics, `-`, `_`, and `@`, up to 255 characters. | `request_id_keeps_safe_text_and_strips_the_rest` |
| MID-3 | A UUID is minted when nothing usable remains. | `request_id_is_minted_when_nothing_usable_remains` |
| MID-4 | Responses carry `x-content-type-options: nosniff`, `x-frame-options: DENY`, and `referrer-policy: no-referrer`, without replacing a handler's own value. | `responses_carry_request_id_and_security_headers`, `security_headers_do_not_replace_a_handlers_own` |
| MID-5 | `strict-transport-security` is sent when `hsts` is set, for `hsts_max_age` seconds. | `responses_carry_request_id_and_security_headers`, `the_hsts_max_age_is_configurable` |
| MID-6 | A panic in a handler becomes the `500` of any internal failure, logged as an error with no panic text, and it gets the same security and CORS headers as any other answer. Axa installs no panic hook: the process's hook, Rust's default unless the service sets one, still writes the panic's text to stderr, which the deployment checklist tells a service to treat as a log. | `a_panic_becomes_a_500`, `a_panic_answers_like_any_other_internal_failure`, `a_panic_gets_the_same_headers_as_any_other_answer`, `log_lines_carry_the_request_id_and_not_the_query`, `a_panic_is_kept_out_of_the_answer_and_the_log_but_not_out_of_stderr` |
| MID-7 | A body over the limit is a `413` problem when it is read, by an extractor, which refuses before the handler runs, or by a handler reading it itself, whether its size was declared in `content-length` or not. A handler that never reads the body runs and answers whatever its declared size, so the limit does not keep a handler's side effects from happening: a route that acts before reading, or never reads, checks `content-length` itself. | `an_oversized_body_is_refused`, `an_oversized_body_is_a_problem`, `the_body_limit_binds_what_reads_the_body_and_not_a_handler_that_leaves_it` |
| MID-7a | The limit binds a handler that reads the body itself, past the extractors, and `middleware::body_limit` raises it on one route for both. The bound body tells its size and its end as the body inside it would, before and after it is read. | `a_handler_reading_the_body_itself_is_bound_by_the_limit`, `one_route_can_accept_a_larger_body`, `a_bound_body_says_its_size_and_end_as_the_body_inside_would` |
| MID-8 | An empty origin list adds no CORS layer. Listed origins are validated. | `an_empty_origin_list_means_no_cors_layer`, `listed_origins_are_validated` |
| MID-9 | A request over `timeout_seconds`, or over a route's own limit, is a problem with the `code` `request_timeout`, and `0` turns the timeout off. It is a `408` for `GET`, `HEAD`, `OPTIONS`, and `TRACE`, and a `504` for any other method, which may have written: Chromium sends a request again, whatever its method, when a `408` answers it on a connection used before. | `a_request_past_its_timeout_is_a_408`, `a_route_limit_answers_as_a_problem`, `a_zero_timeout_means_none`, `a_write_past_its_timeout_is_a_504_that_no_browser_sends_again`, `a_route_limit_covers_one_method_on_a_shared_path` |
| MID-10 | Every log line written while serving a request carries its request id, method, and route template, and never the path itself or its query string. An unmatched request logs as `unmatched`. Each of the nine standard methods is logged by its name and any other as `_OTHER`, as the metrics crates label it (PRM-2, OTL-6), so no client writes text of its own into a line; the handler still sees the method as sent. | `log_lines_carry_the_request_id_and_not_the_query`, `each_standard_method_is_logged_by_name_and_any_other_as_other` |
| MID-11 | One route can have its own timeout via `timeout_overrides`, anchored to the exact path (ignoring trailing slashes and refusing `..` segments). | `a_route_can_have_a_longer_timeout`, `an_override_can_turn_the_timeout_off`, `a_trailing_slash_still_matches_an_override` |
| MID-12 | One route can accept a larger body than the service-wide limit. | `one_route_can_accept_a_larger_body` |
| MID-13 | A route or group can state its own timeout where it is declared, with `Routes::add_with_timeout` or `Routes::timeout`. It replaces the limit in force, longer or shorter, and beats `timeout_overrides`. A route's limit beats its group's. Other routes are still cut off. | `a_route_with_a_longer_limit_outlives_the_stack_and_others_do_not`, `a_route_is_still_cut_off_at_its_own_limit`, `a_group_limit_applies_and_a_routes_own_limit_beats_it`, `a_routes_own_limit_beats_a_timeout_override`, `a_route_limit_covers_one_method_on_a_shared_path` |
| MID-14 | A route's limit applies even where `REQUEST_TIMEOUT_SECONDS` is `0`, and a route limit of zero means no limit. | `a_shorter_route_limit_applies_with_the_stack_timeout_off`, `a_zero_route_limit_means_no_limit` |
| MID-15 | `content-security-policy` is sent when a policy is set, without replacing a handler's own value. | `responses_carry_request_id_and_security_headers`, `no_policy_means_no_csp_header`, `a_handler_may_set_its_own_policy` |
| MID-16 | A policy that is not a valid header value refuses to boot. | `a_policy_that_is_not_a_header_value_refuses_to_boot` |
| MID-17 | The request's own `x-request-id` header carries the cleaned or minted id, so that an inner layer reads what the response will carry. | `the_request_header_carries_the_id_the_response_does`, `the_tracked_id_is_the_id_the_response_carries` |
| MID-18 | A layer added before `apply` is inside the standard stack, so a refusal from it has a request id and the security headers. One added after `apply` is outside, and its refusal has neither. | `a_refusal_from_a_layer_inside_the_stack_gets_the_standard_headers`, `a_refusal_from_a_layer_outside_the_stack_gets_none_of_them` |
| MID-19 | A layer outside the stack reads a response body compressed when compression is on, and one inside reads it plain. | `a_layer_outside_the_stack_reads_a_compressed_body`, `a_layer_inside_the_stack_reads_a_plain_body` |
| MID-20 | Responses carry `cross-origin-opener-policy: same-origin`, `cross-origin-resource-policy: same-origin`, and a `permissions-policy`, a deny-list unless `HTTP_PERMISSIONS_POLICY` names another, or none when it is blank, without replacing a handler's own values. A policy, or `HTTP_CONTENT_SECURITY_POLICY`, that is no header value is refused at start, by name. | `the_cross_origin_and_permissions_headers_are_set_unless_a_handler_sets_its_own`, `the_permissions_policy_is_a_deny_list_unless_named_or_blanked`, `a_policy_that_is_no_header_value_is_refused_by_name` |
| MID-21 | A response that sets a cookie is `cache-control: no-store` unless its handler set its own caching, and compression never touches a response that sets a cookie or is `no-store`, against BREACH. | `a_response_setting_a_cookie_is_not_stored_or_compressed`, `no_store_is_read_as_a_directive_among_others` |
| MID-22 | `authorization`, `proxy-authorization`, `cookie`, and `set-cookie` are marked sensitive outside every other layer, so none records them. | `credential_headers_are_marked_sensitive` |
| MID-23 | An unsafe method (not `GET`, `HEAD`, or `OPTIONS`) or a WebSocket upgrade with `sec-fetch-site` set to anything other than a single `same-origin`, `same-site`, or `none` (including `cross-site`, folded, duplicate, or unknown values) is refused with `403` and code `cross_site_write_refused`. | `a_cross_site_unsafe_method_is_refused`, `a_cross_site_websocket_upgrade_is_refused` |
| MID-24 | With no `sec-fetch-site`, an unsafe method or WebSocket upgrade checks `origin`: if it is present and not a case-insensitive match for the `host` (or the URI's authority when there is no `host`, as in HTTP/2), including duplicate `origin`/`host` headers, non-HTTP(S) schemes, or `http://` origins when HSTS is enabled, it is refused with `403` and code `origin_mismatch`. An opaque origin, `null`, and a request with no host at all are refused. | `an_unsafe_method_with_a_mismatched_origin_is_refused`, `a_websocket_upgrade_with_a_mismatched_origin_is_refused`, `an_origin_is_compared_with_the_authority_when_there_is_no_host` |
| MID-25 | An unsafe method or WebSocket upgrade with neither `sec-fetch-site` nor `origin` is let through, for non-browser clients. | `an_unsafe_method_with_no_browser_headers_passes` |
| MID-26 | A request whose `origin` is exactly one CORS lists is not refused by MID-23 or MID-24, and gets its CORS headers. A CORS list of `*`, which production refuses (CFG-8), lets every origin through. | `a_cors_listed_origin_may_write_from_another_site`, `a_wildcard_cors_list_lets_every_origin_write` |
| MID-27 | A path in `Http::cross_site_paths`, set in code and matched exactly, ignoring trailing slashes, and `/` matched as itself, is not refused by MID-23 or MID-24. An entry ending `/*`, such as `/forms/*`, lets through each path below it, but not the prefix itself, a path that only starts with the same letters, or one with a `..` segment. `/*` alone is refused by `apply`. No other path is let through by it. | `a_listed_cross_site_path_is_let_through_and_no_other`, `a_path_loses_its_trailing_slashes_and_the_root_stays_itself`, `a_listed_prefix_lets_the_paths_below_it_through_and_no_other`, `a_prefix_of_every_path_is_refused` |
| MID-28 | The cross-site write guard is inside CORS, the trace, the request id, and the security headers, so its refusal is a problem with all of them. | `a_cross_site_refusal_gets_the_standard_headers` |
| MID-29 | A request body in `gzip`, `deflate`, or `br`, and `zstd` with the `zstd` feature (MID-31), reaches the handler decoded, and the body limit bounds both compressed wire bytes and decoded bytes, so a small body that expands past it or a stream of empty compressed frames past it is refused with a `413` problem body (`payload_too_large` or the route's own refusal code), for the extractors and for a handler that reads the body itself. An encoding it cannot decode is a `415` problem, and a body that is not what its encoding says is a `400` problem. | `a_compressed_body_reaches_the_handler_decoded`, `a_small_body_that_expands_past_the_limit_is_refused`, `compressed_oversized_extractors_return_413_problem_bodies`, `compressed_oversized_webhook_keeps_webhook_body_too_large_code`, `an_encoding_that_cannot_be_decoded_is_a_problem` |
| MID-30 | With `log_tenant`, from `HTTP_LOG_TENANT` and off unless set, the request span has an empty `tenant` field for an auth crate's guard to fill, so every log line for the request carries the tenant. Without it, the span has no such field and nothing records one. No metric is labelled by tenant (TN-9). | `the_tenant_is_on_the_span_only_when_asked_for`, `the_tenant_is_logged_only_when_asked_for` |
| MID-31 | Zstd is behind the `zstd` feature, off by default, as it builds the C zstd library. With it, a `zstd` request body is decoded and a caller asking for `zstd` may get it. Without it, a `zstd` request body is a `415` problem, an answer is never `zstd`, and the default build has no `zstd-sys`. | `a_zstd_body_reaches_the_handler_decoded_with_the_zstd_feature`, `a_zstd_body_is_a_problem_without_the_zstd_feature`, `an_answer_is_not_zstd_without_the_zstd_feature`, `the_tag_is_the_same_whichever_encoding_is_asked_for` |
| MID-32 | An `accept-encoding` that nothing here can meet, such as `identity;q=0` alone, is dropped before compression, as RFC 9110 section 12.5.3 allows, so the handler's answer goes out plain with its own status. It is never turned into a `406` after the handler has run. | `no_accept_encoding_turns_an_answer_into_a_406`, `only_an_accept_encoding_that_nothing_meets_is_refused` |

### 4.5 Errors

| Id | Requirement | Test |
|---|---|---|
| ERR-1 | Internal failures become a generic `500` that contains none of the original text. That includes a `ModelError` that is not a missing, existing, or invalid row, and a job's `RetryAfter` a handler returns. | `internal_errors_do_not_leak_their_text`, `a_missing_shared_value_is_the_generic_500`, `any_other_model_error_is_a_plain_500_that_quotes_nothing`, `a_jobs_retry_after_returned_by_a_handler_is_a_plain_500` |
| ERR-2 | Unauthorized text is logged and not returned. | `unauthorized_text_is_logged_but_not_returned` |
| ERR-3 | Bad-request text is returned to the caller. | `bad_request_text_is_returned` |
| ERR-4 | A custom error keeps its status, `code`, `detail`, and `errors`. | `custom_errors_keep_their_status_and_body`, `a_status_with_no_standard_reason_is_still_a_problem` |
| ERR-5 | `not_found`, `unauthorized`, and `bad_request` build the matching variants. | `helpers_build_the_matching_variants`, `statuses_match_their_variants` |
| ERR-6 | The `IntoResponse` match has no wildcard arm, so a new variant must choose its status. | Enforced by the compiler |
| ERR-8 | With the `postgres-sqlx`, `queue`, or `postgres-seaorm` feature, a violated unique or foreign key constraint answers `409`, and a violated check or not-null constraint answers `422` with code `unprocessable_entity`. Each logs as a client's mistake, with no text from the database, so no column or value is named. Any other database error is a generic `500`. | `a_sqlx_error_is_a_generic_500`, `a_violated_constraint_through_sqlx_is_the_callers_mistake`, `a_violated_constraint_through_sea_orm_is_the_callers_mistake`, `a_violated_constraint_logs_nothing_at_error` |
| ERR-7 | Only a server fault logs as an error, and it logs the error's message, never its `Debug` text, which for a database error quotes the row. A client's mistake logs no text, because it can quote personal data, and `Unauthorized` logs a warning. Either is one line: a control character in the message becomes a space. | `only_a_server_fault_is_an_error_and_a_clients_text_is_not_logged` |
| ERR-9 | Every error `axa` answers is an RFC 9457 problem with the media type `application/problem+json`: `type` is `about:blank`, `title` is the status's reason, `status` is the status, and `detail` is present only when there is something more to say. A success stays bare JSON. | `the_bodies_are_exactly_these`, `model_errors_answer_as_problems`, `a_panic_answers_like_any_other_internal_failure`, `json_serializes_with_a_json_content_type` |
| ERR-10 | The machine-readable reason is the `code` extension member. `axa`'s own are `bad_request`, `unauthorized`, `not_found`, `conflict`, `validation`, `request_timeout`, `not_ready`, `not_started`, `shutting_down`, `unavailable`, `precondition_failed`, `precondition_required`, and `internal_server_error`, and a refusal shaped under ERR-13 takes its status's reason in lower case with underscores. | `the_bodies_are_exactly_these`, `a_request_past_its_timeout_is_a_408`, `a_wrong_method_is_a_problem_and_keeps_its_allow_header`, `a_stale_write_is_a_412_problem_and_writes_nothing`, `if_match_is_optional_unless_required` |
| ERR-11 | Field errors are the `errors` extension member. A model's validation failure is a `400` with the `code` `validation`, keeping rule parameters (`min`, `max`, etc.) and stripping caller values (`value` and `other`) so passwords or personal data are never echoed. | `field_errors_are_an_extension_member`, `a_validation_failure_keeps_its_field_errors`, `caller_values_are_never_reflected_in_validation_params` |
| ERR-12 | A rejected JSON body keeps the rejection's status, its `code` is that status's, and `detail` says what was wrong in fixed text. The parser's text, which can quote the body, is not returned. | `a_rejected_json_body_keeps_its_status_and_hides_its_text`, `a_json_body_of_the_wrong_type_or_too_large_says_so_in_fixed_text` |
| ERR-13 | With the standard stack, an error with no `content-type`, or with `text/plain`, becomes a problem for its status with no `detail`. That covers an unmatched path, a wrong method, and an extractor's rejection. Its text is dropped, as a rejection's can quote the request, its headers stay, and any other media type is left alone. An unmatched path answers as `Error::NotFound` does. | `an_unmatched_path_answers_like_not_found`, `a_wrong_method_is_a_problem_and_keeps_its_allow_header`, `a_rejected_extractor_is_a_problem_that_quotes_nothing`, `a_handlers_plain_text_error_is_not_sent`, `a_bare_status_is_a_problem_and_keeps_its_headers`, `an_error_with_its_own_media_type_and_a_success_are_left_alone`, `only_a_missing_type_or_plain_text_is_bare`, `a_refusal_is_compressed_like_any_other_answer` |
| ERR-14 | `axa::extract`'s `Json`, `Path`, and `Query` reject with a problem whose `detail` says what was wrong, keeping the rejection's status, and quote nothing the caller sent. A `Path` that does not fit its route is a bug in the service, and answers the generic `500`. The prelude keeps Axum's. | `every_rejection_is_a_problem_and_quotes_nothing`, `a_good_request_passes_through`, `a_path_that_does_not_fit_its_route_is_a_server_fault` |
| ERR-15 | A JSON body that parses but has a value that does not fit its type also carries `errors`, `[{"pointer": "#/items/1/count"}]`: a JSON Pointer to that value, naming keys and indexes, never the value. It stops before a key that is not 1 to 64 ASCII letters, digits, `_`, or `-`, and there is none at the top of the body or for a body that does not parse. | `a_value_that_does_not_fit_is_pointed_at_and_not_quoted`, `a_pointer_stops_before_a_key_that_is_not_a_short_name` |
| ERR-16 | `axa::extract::Patch<T>`, as a body field marked `#[serde(default)]`, is `Missing` when the field is left out, `Null` when it is `null`, and `Value` when it is set. `apply` leaves an `Option` alone, clears it, or replaces it to match, and a missing `Patch` marked `skip_serializing_if = "Patch::is_missing"` is not written. A value of the wrong type is a `422` as ERR-15 says. | `a_patch_tells_a_missing_field_from_null_and_from_a_value`, `applying_a_patch_keeps_clears_or_replaces`, `a_missing_patch_is_not_written_and_null_is`, `a_patch_of_the_wrong_type_is_a_422_that_quotes_nothing` |
| ERR-17 | `axa::extract::Form` rejects a body not sent as a form with a `415` problem, and a field missing or not fitting its type with a `422` problem, each with a `detail` and quoting nothing sent. | `a_form_passes_through_and_each_rejection_is_a_problem_quoting_nothing` |
| ERR-18 | `FormContext::new` keeps each top-level text, number, or flag field as text, and leaves out `null`, lists, and objects. `hide` leaves out a field, `error` adds a field's message, `validation` adds each validation failure's message or code, and a Tera page shows the values escaped. | `a_form_context_keeps_the_values_and_errors_and_hides_a_secret`, `a_form_context_takes_validation_failures_by_field`, `a_tera_page_shows_the_form_escaped_with_its_errors` |
| ERR-19 | `error::Problems` gathers field errors and answers them as one `422`, code `unprocessable_entity`, whose `errors` lists a `pointer` and the service's fixed `detail` for each, in the order noted, and answers nothing when none was noted. `error::pointer` writes an RFC 6901 pointer as a URI fragment, escaping `~` and `/` and percent-encoding the rest. | `problems_answer_together_as_one_422_with_a_pointer_each`, `a_pointer_escapes_its_keys_as_rfc_6901_and_a_fragment_need` |
| ERR-20 | `extract::SafeInt` holds an integer within `MAX_SAFE_INT`, 2^53 - 1, either way, which every JSON client reads exactly. One beyond it is refused when read, so a body field of that type is the `422` of ERR-15 pointing at it, and refused by `SafeInt::new` when made. | `a_safe_int_holds_what_a_json_client_holds_exactly_and_no_more`, `a_body_field_beyond_a_safe_int_is_a_422_pointing_at_it` |
| ERR-21 | `Error::with_detail` is a problem with the given status, that status's reason as its `code` as in ERR-10, and the sentence as `detail`, which an empty sentence leaves out. | `an_error_with_a_detail_keeps_its_sentence_and_takes_its_status_reason` |
| ERR-22 | When the standard stack drops the text of a `text/plain` answer on a matched route (ERR-13), it logs a warning naming the method as MID-10 logs it, the route template, and the status, and never the text, once for each of them, remembering at most 1,024, so made-up methods cannot fill what it remembers. | `a_replaced_plain_text_answer_is_warned_of_once_per_route_and_status`, `each_replacement_is_new_once` |
| ERR-23 | With the `mssql` feature, a SQL Server error answers as ERR-8 says: a broken unique constraint or foreign key `409`, a check or missing value `422`, quoting nothing; no connection, or one lost, `503` with `Retry-After`; and the driver's own fault a generic `500`. | `a_sql_server_with_no_connection_or_a_lost_one_is_unavailable`, `a_broken_sql_server_constraint_answers_as_on_other_databases` |

The body of a failed request, with a `detail` and with none:

```json
{"type":"about:blank","title":"Bad Request","status":400,"detail":"name is required","code":"bad_request"}
{"type":"about:blank","title":"Internal Server Error","status":500,"code":"internal_server_error"}
```

A client that presents translated messages can use `code` to select a message in its
own catalogue and fall back to the HTTP status for an unfamiliar code. For example,
`not_ready` and `shutting_down` both carry status `503` and can have different messages.

Axum writes some refusals itself, as plain text or with no body, and the standard
stack makes those problems too (ERR-13). A handler that takes
`Result<Json<T>, JsonRejection>` and returns the rejection as an `Error` gets a
problem with a `detail`. `axa-tera-templates` answers a failed render in HTML, as its reader is
a browser (TRA-3).

### 4.6 Responses

| Id | Requirement | Test |
|---|---|---|
| FMT-1 | `format::json` serializes with a JSON content type. | `json_serializes_with_a_json_content_type` |
| FMT-2 | `empty_json` is `{}` and `empty` has no body. | `empty_json_is_an_empty_object`, `empty_has_no_body` |
| FMT-3 | `text` and `html` set their content types. | `text_and_html_set_their_content_types` |
| FMT-4 | `redirect` is a `303` to the target, failing when the target is not a valid header value. | `redirect_points_at_the_target` |
| FMT-5 | `content_disposition` is `inline` only for a raster image, audio, video, or plain-text media type, which cannot run script, and `attachment` for any other, such as HTML, SVG, XML, or PDF. | `only_media_types_that_cannot_run_script_are_inline` |
| FMT-6 | `clean_file_name` keeps the last path component, drops control characters and every character with the Unicode `Bidi_Control` property (including U+061C ARABIC LETTER MARK), quotes, and backslashes, trims leading dots and trailing dots and spaces, cuts to 255 bytes on a character boundary keeping the extension, and is `download` when nothing is left. | `a_file_name_loses_its_path_control_characters_and_quotes`, `a_file_name_keeps_arabic_text_and_removes_every_bidi_control`, `a_long_file_name_is_cut_on_a_character_boundary_keeping_its_extension` |
| FMT-7 | A file name that is not all ASCII is sent as an RFC 6266 `filename*` in UTF-8, beside an ASCII `filename` with `_` for each other character and for `%`. | `a_name_that_is_not_ascii_is_sent_in_utf8_beside_an_ascii_fallback` |
| FMT-8 | `download` sets the content type and disposition, and a media type that is not a header value is sent as `application/octet-stream`, an attachment. | `download_sets_the_type_and_disposition` |

### 4.7 Health

The health routes, `/_health/live`, `/_health/ready`, and `/_health/startup`, follow the
liveness, readiness, and startup probes Kubernetes gives a container. Their rules, and
the requirements HLT-1 to HLT-15, are in [Health routes](health/index.md).

### 4.7.1 Arithmetic

Math must not panic. It uses Rust's `checked_*` functions, which return `None` rather than
panicking or wrapping, and never saturates. The rules and their requirements, RCA-*, are in
[Rust checked arithmetic](rust-checked-arithmetic/index.md).

Where a figure below fails to compute, the spec names the fallback and why it is correct
(RCA-DECL-4), and the code cites the id at the `unwrap_or`. A figure with no row has no
fallback: its failure is an error, a refusal or an "unknown". An input out of range or
malformed never has a fallback: it is invalid data, so it is an error (RCA-DECL-5).
A count, a size, a page size, a pool size, an age or an elapsed time that does not
compute is such a figure.

| Id | Figure and failure | Declared fallback | Why it is correct |
|---|---|---|---|
| ARI-2 | A retry's backoff, `base * 2^(attempts - 1)`, when it does not fit, and the pause count behind a relay's wait, when it does not fit | The cap, `MAX_BACKOFF`; and the count's maximum | WRK-40 caps the wait, so a wait past what fits is past the cap, and a count past the step where the wait reaches the cap changes nothing |
| ARI-3 | The requests remaining, `limit - count`, when the count is at or past the limit | Zero | No requests remain once the limit is reached (the limit may have been lowered) |
| ARI-6 | A time to wait or to stop at, when `Instant` plus a `Duration` does not fit | None: the run is stopped as lost, or the figure is refused | A time that cannot be represented cannot be waited for |
| ARI-8 | A network mask for an address range, when the shift for its prefix does not fit: a prefix of zero keeps no bits, and one past the address width is refused when the range is parsed | Zero, no bits kept | A prefix of zero names every address, and a prefix that does not fit never reaches the mask |
| ARI-9 | A capacity hint, `with_capacity`, when its size does not fit | Zero | It is only a hint: the buffer grows as it fills |
| ARI-10 | When the next sweep of a rate limiter falls past what an instant holds | Now | A sweep is housekeeping, so sweeping at every request is safe |
| ARI-11 | The seconds until a rate limiter's window resets, rounded up, when rounding up does not fit | The whole seconds, not rounded up | A reset time is a wait to try again, and the whole seconds is within one second of it |
| ARI-7 | A figure counted in a function that returns a `Result`, such as the schedules queued, when it does not fit | None: `Error::Overflow`, naming the figure | There is no correct count to give |
| ARI-12 | Converting a `u32` pool size into `usize` for a pool builder when it does not fit | `usize::MAX` | A platform narrower than 32 bits caps the pool size at `usize::MAX`, above what memory can hold |
| ARI-13 | The TLS key exchanges completed on a group, when one more does not fit | The count as it is | It is a figure for a person to watch, and a connection must not fail for it |


### 4.8 Command line and tasks

| Id | Requirement | Test |
|---|---|---|
| CLI-1 | `start` takes `--worker`, `--all`, `--binding`, and `--port`. | `start_takes_its_options` |
| CLI-2 | `--worker` and `--all` conflict. | `worker_and_all_conflict` |
| CLI-10 | `--server-and-worker` is accepted for `--all`, so deployment scripts written for Loco keep working. | `the_older_spelling_of_all_still_works` |
| CLI-3 | `db down` defaults to one step. | `database_commands_parse` |
| CLI-4 | `task` takes a name and `key:value` parameters, and values may contain colons. | `task_takes_a_name_and_parameters`, `task_arguments_keep_colons_in_values` |
| CLI-5 | A parameter with no colon is refused. | `task_argument_without_a_colon_is_refused` |
| CLI-6 | `--environment` works after the subcommand. | `the_environment_flag_works_after_the_subcommand` |
| CLI-7 | `check` takes no arguments, and prints the effective settings, then any warnings. It connects to nothing. A service's own settings are its to check. | `check_takes_no_arguments`, `check_prints_the_effective_settings`, `check_shows_warnings_outside_production` |
| CLI-8 | `check` never prints a password or other secret. | `check_never_prints_a_password`, `every_setting_passes_through_redaction` |
| CLI-9 | `check` refuses what a start would refuse, and returns the refusal as an error, so a `main` that hands it on with `?` exits non-zero. The exit status is the service's `main`'s to give, not this crate's. | `check_refuses_what_a_start_would_refuse`, `cli_exit` |
| CLI-11 | `cli::parse` answers `--help` and `--version` for the service. Nothing presents this crate as the service. | `help_and_version_speak_for_the_service`, `nothing_says_this_crate_is_the_service` |
| CLI-12 | `cli::parse`, `Cli::parse`, and `Cli::try_parse` refuse `db down`, `db reset`, and `db truncate`, before a service runs anything, unless the process environment is development or test and `AXA_DESTROY_DATA` is `true`. `--environment` can add to that refusal and never lift it. `Cli::parse_from` and `Cli::try_parse_from` read no process arguments, are for tests, and refuse nothing. All three read through one function, which takes the arguments and the environment, so a test reads as they do. | `only_down_reset_and_truncate_destroy_data`, `a_destructive_command_is_refused_outside_development_and_test`, `a_destructive_command_needs_confirming`, `the_environment_flag_cannot_lift_the_refusal`, `other_commands_are_never_refused`, `the_written_out_parser_reads_what_the_derived_one_did`, `reading_the_command_line_refuses_as_the_guard_says_and_lets_the_rest_through`. The exit statuses, `0` on `--help` and `--version`, `1` on a refusal and `2` on a bad argument, are checked on a real process through `cli::parse` and `Cli::parse` by `cli_exit`, a test of its own. |
| CLI-13 | `health` takes `--ready` and `--port`, and `cli::health` asks the server at the configured binding and port, or the port given, for `/_health/live`, or `/_health/ready` with `--ready`. A binding to every address is asked on loopback. It succeeds only on a `2xx`, and fails on any other answer, on one that is not HTTP, on no server, and on no answer within 5 seconds, so a container's health check needs no `curl`. | `health_takes_ready_and_a_port`, `health_passes_on_a_2xx_and_asks_the_path`, `health_fails_on_any_other_answer_or_none`, `health_gives_up_on_a_server_that_does_not_answer`, `the_health_command_asks_the_port_it_is_given` |
| CLI-14 | `cli::check_with` reads its settings through a lookup it is given, and `cli::health_with` asks for a configuration the service holds, at its internal port or the port given, so neither reads the process environment; `cli::health_from` is `health` with the lookup given. | `check_with_reads_its_settings_through_the_lookup`, `health_with_asks_the_configured_internal_port_or_the_one_given`, `health_from_refuses_a_closed_port_and_a_refused_configuration` |
| CLI-15 | `Cli::environment` is `--environment`, or else `APP_ENV`, where the readers of CLI-17 let the flag through. `Cli::config` and `config_from_lookup` read a `task` command's configuration as `Config::for_task` does (CFG-33), and any other's as `Config::from_lookup` does, with `Config::apply_cli` applied. `cli::answer` and `answer_from` answer `check` and `health` as `check_with` and `health_from` do, and give `None` for `start`, `db`, and `task`. | `the_environment_flag_beats_app_env`, `a_commands_configuration_is_read_as_a_task_or_a_start_would_read_it`, `answer_takes_check_and_health_and_leaves_the_rest` |
| CLI-16 | `cli::exit_code` turns what a `main` ran into the status it returns: success for `Ok`, and for an error, failure, after one line on stderr that is `error: ` and the error's message, with none of Rust's debug form. A control character in the message becomes a space, so one failure is one line. It exits nothing: the status is still the `main`'s to give (CLI-9). | `a_failure_is_written_as_its_message_alone`, `a_failure_with_line_breaks_is_still_one_line`, `exit_code_is_success_for_ok_and_failure_for_an_error` |
| CLI-17 | Where `APP_ENV` names production, or any environment treated as production, `--environment` cannot make the process development or test: `cli::parse`, `Cli::parse`, and `Cli::try_parse` refuse `start`, `db`, `task`, and `check` before a service runs anything, with exit status 1 from the first two. The message, on stderr, says which command did not run, what each of the two says, what the flag would turn off, that nothing was started or changed, and how to put it right. `health` is let through, and so is the flag where `APP_ENV` is unset or blank, as nothing disagrees with it; CLI-12 still holds there. | `the_environment_flag_cannot_make_a_deployment_development_or_test`, `cli_exit` |
| TSK-1 | A registered task runs with its arguments. | `a_registered_task_runs_with_its_arguments` |
| TSK-2 | An unknown task, or a missing argument, is an error. | `an_unknown_task_is_an_error`, `a_missing_argument_is_an_error` |
| TSK-3 | A task marked `development_only` is refused outside development and test. Both the process environment and `--environment` must allow it. Other tasks run anywhere. | `a_task_runs_anywhere_unless_it_says_otherwise`, `a_development_task_needs_both_environments_to_allow_it`, `a_development_task_is_refused_in_production` |
| TSK-4 | `Tasks::run_or_list` runs a named task with its `key:value` arguments, parsed as `cli::parse_vars` does, and with no name prints each task's name and description, tab-separated, one to a line. | `the_task_command_lists_with_no_name_and_runs_with_one` |

### 4.9 Background jobs

| Id | Requirement | Test |
|---|---|---|
| JOB-1 | `ForegroundBlocking` runs the job before returning and reports its failure. | `foreground_jobs_run_before_returning_and_report_failure` |
| JOB-2 | `BackgroundQueue` with no queue is an error, never a silent drop. | `queued_jobs_fail_without_a_queue` |
| JOB-3 | `BackgroundQueue` with a queue enqueues the job. | `perform_later_enqueues_in_queue_mode` |
| JOB-4 | `perform_in` keeps its delay on the queued job, and a worker's `timeout` goes on its jobs. There is no default limit. | `perform_in_delays_a_queued_job_and_carries_its_workers_timeout` |
| JOB-5 | `perform_later_for` runs or queues a job for a tenant in every `WorkerMode`, refusing a tenant that is not a tenant id, and the job runs in `perform_for`, which by default refuses a job with a tenant and runs `perform` for one without, so a worker that takes no tenant never runs a tenant's job. Through `axa::queue`, a registered worker gets its job's tenant the same way. | `a_job_for_a_tenant_reaches_perform_for_and_a_worker_that_takes_none_refuses_it`, `a_worker_gets_its_jobs_tenant_and_one_that_takes_none_refuses_it` |
| JOB-6 | `BackgroundAsync` returns a job id at once and runs the job on the current runtime, after `perform_in`'s delay, in this process alone, so a restart loses it. A failure is logged, not returned, as the caller has moved on. `perform_later_for` reaches `perform_for` with the tenant the same way. | `async_jobs_return_at_once_and_run_after_their_delay` |

### 4.10 Queue

The engine is `axa-postgres-job-queue` (section 4.18), and `axa::queue` puts `BackgroundWorker`
over it. These rows are proved through `axa::queue`. A job gets one attempt by default, because a retry repeats its work. Raising
`max_attempts` makes delivery at least once, so that job's work must be safe to
repeat. These tests need `AXA_TEST_DB_URL`.

| Id | Requirement | Test |
|---|---|---|
| QUE-1 | Each job is claimed by exactly one worker loop, using `FOR UPDATE SKIP LOCKED`. | `queue_behaviour_against_postgres` |
| QUE-2 | A failed job keeps its error text on the row and does not stop the loop. | `queue_behaviour_against_postgres` |
| QUE-3 | Arguments that do not parse fail the job and do not panic. | `queue_behaviour_against_postgres` |
| QUE-4 | A job with no handler stays queued for a worker that has one. | `queue_behaviour_against_postgres` |
| QUE-5 | A job not heard from for `stale_minutes` is marked `needs_review`, unless its worker is `safe_to_repeat`. Such a job is queued again if it has attempts left, and otherwise fails, so a crash cannot loop forever (WRK-45). | `a_lost_job_waits_for_review_unless_its_worker_is_safe_to_repeat`, `a_stale_job_with_attempts_left_runs_again`, `a_job_that_keeps_killing_workers_ends_as_failed` |
| QUE-6 | Services booting together all connect. Table setup runs under an advisory lock, because `CREATE ... IF NOT EXISTS` is not safe against itself. | `services_booting_together_all_connect` |
| QUE-7 | Jobs in progress finish before shutdown. | `a_job_in_progress_finishes_before_shutdown` |
| QUE-8 | A failed job gets `max_attempts` tries, waiting longer each time. The default is one. A worker may set its own limit, which also applies to a lost job that is safe to repeat (QUE-5). | `a_failing_job_retries_up_to_its_limit`, `a_retry_waits_for_its_backoff`, `by_default_a_failed_job_is_not_repeated`, `each_retry_waits_twice_as_long_up_to_a_limit`, `a_worker_can_allow_more_tries_than_the_queue`, `a_lost_job_uses_its_workers_limit_too` |
| QUE-9 | Finished rows are deleted after `retention_days`, and nothing else is. | `old_finished_rows_are_deleted_and_nothing_else` |
| QUE-10 | A service with a queue and no worker is warned at boot. | `a_service_with_a_queue_and_no_worker_is_warned`, `a_service_without_a_queue_gets_no_worker_warning` |
| QUE-11 | A table created by 0.1.0 gains the `attempts` and `max_attempts` columns. | `the_attempts_column_is_added_to_an_older_table`, `the_max_attempts_column_is_added_to_an_older_table` |
| QUE-12 | A job that panics counts as failed, and its loop carries on. | `a_job_that_panics_fails_and_its_loop_carries_on` |
| QUE-13 | A running job reports in, so it can run past `stale_minutes` without being taken for lost. | `a_long_job_that_reports_in_is_not_taken_for_lost` |
| QUE-14 | A run that was given up on cannot overwrite the job's later state. It is marked `needs_review` instead (WRK-12). | `a_job_given_up_on_cannot_overwrite_its_replacement` |
| QUE-15 | A job queued on a transaction commits or rolls back with it. | `a_job_queued_in_a_transaction_rolls_back_with_it` |
| QUE-16 | `Queue::connect_existing` changes no schema, and fails at connect when the table is missing or out of date. | `connecting_to_an_existing_table_changes_no_schema` |
| QUE-17 | `queue::cancel` and `queue::retry` take the caller's transaction, a `by`, and a `reason`, and keep the act (WRK-24). An id that is not one matches no job. A `by` or `reason` that is not a code is `Error::BadRequest`. `Queue::acts` reads a job's acts. | `a_persons_act_through_axa_is_kept_with_who_and_why` |
| QUE-18 | `axa::queue` hands each engine error on as the `axa::Error` that answers for it: a database error as `Sqlx`, an encoding error as `JSON`, a job's failure as `Worker`, and a `by`, `reason`, key, or tenant that is not one as `BadRequest`, with the engine's text. `limit`, `every`, `cron`, `schedule`, `tick_schedules`, `schedules`, `archive_schedules`, `enqueue_all`, and `counts` do what the engine's do. | `each_engine_error_becomes_the_axa_error_that_answers_for_it`, `schedules_limits_batches_and_counts_pass_through_to_the_engine` |

### 4.11 Store, logging, and server

| Id | Requirement | Test |
|---|---|---|
| STR-1 | The store holds one value per type. | `stores_one_value_per_type` |
| STR-2 | A panic elsewhere while the store's lock is held does not break the store: later inserts and reads go on, as each change it makes is whole. | `a_panic_while_the_lock_is_held_does_not_break_the_store` |
| LOG-1 | `RUST_LOG` wins, then the override filter, then the default modules plus the service. | `default_filter_names_the_service_and_shared_modules`, `an_override_replaces_the_default_filter`, `rust_log_wins_over_the_override_and_the_level`, `a_blank_or_invalid_rust_log_is_passed_over` |
| LOG-2 | Level and format names parse, with safe defaults. | `levels_parse_and_print`, `formats_parse` |
| LOG-3 | The default filter names the service as its log target reads, with `_` for `-`. | `a_package_name_with_a_hyphen_still_shows_its_logs` |
| LOG-4 | Colour goes to a terminal only. | `logs_to_a_pipe_carry_no_colour`, `colour_once_turned_on_shows` |
| LOG-5 | `logger::init_with` adds layers, which see what the filter lets through, and which keep running when logging is off. | `an_extra_layer_sees_what_the_filter_lets_through`, `extra_layers_keep_running_with_logging_off` |
| LOG-6 | Extra directives widen the default filter only, and never `RUST_LOG` or an override. | `extra_directives_widen_the_default_filter_only`, `rust_log_wins_over_the_override_and_the_level` |
| LOG-7 | An override filter that is not a filter is passed over, as a bad `RUST_LOG` is, and an extra directive that is not valid is dropped: the logger never panics on its filter. | `an_override_that_is_not_a_filter_is_passed_over_and_a_bad_directive_dropped` |
| SRV-1 | An address that cannot be bound is an error. | `serve_reports_an_address_it_cannot_bind` |
| SRV-2 | Shutdown lets in-flight requests finish. | `shutdown_lets_a_request_in_flight_finish`, `sigterm_lets_a_request_in_flight_finish_and_exits_cleanly` |
| SRV-3 | `server::run` runs a server, a job queue, or both, and logs which. With neither it is an error. | `nothing_to_run_is_an_error`, `a_server_alone_stops_when_told`, `a_worker_alone_stops_when_told` |
| SRV-4 | The job loops stop when the server cannot start. | `the_job_loops_stop_when_the_server_cannot_start` |
| SRV-5 | `SHUTDOWN_TIMEOUT_SECONDS`, 25 by default, limits how long shutdown waits for requests and jobs, and a job still running at it is stopped, not left running. `0` waits for as long as they take. | `a_hung_request_cannot_hold_shutdown_past_its_limit`, `a_zero_shutdown_limit_waits_for_requests`, `a_hung_job_cannot_hold_shutdown_past_its_limit` |
| SRV-6 | Requests and jobs hear of shutdown at once and share one limit, and no job starts after that. A claim already made when the stop comes is given back (WRK-49). | `requests_and_jobs_share_one_limit_and_no_job_starts_during_it` |
| SRV-7 | A client that does not finish its headers within `HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS`, 30 by default, is dropped, from when it connects or sends the first byte of a later request, including one that sends nothing. `0` allows for ever. A limit too long for the clock means none. The exception is a request that starts in the same read as the end of the last one: it is bound by the keep-alive limit instead, because `hyper` holds those bytes where this crate cannot see them. The server speaks HTTP/1 only, so that no step waits with no limit. A handler still sees the client's address. | `a_client_that_stalls_in_its_headers_is_dropped`, `a_header_limit_of_zero_waits_for_ever`, `a_handler_still_sees_the_clients_address`, `a_client_that_sends_nothing_is_dropped`, `an_http2_client_that_goes_silent_is_dropped`, `a_stall_in_a_second_requests_headers_is_dropped` |
| SRV-8 | At most `MAX_CONNECTIONS` connections, by default `server::MAX_CONNECTIONS`, are open at once on each listener: with `INTERNAL_PORT`, the internal port has a limit of its own, so a full main port never starves the probes. An upgraded connection counts for as long as its socket is open. More wait to be accepted, and are not refused. | `connections_past_the_limit_wait_their_turn`, `a_limit_of_zero_means_none`, `an_upgraded_connection_keeps_its_slot`, `a_full_main_port_leaves_the_internal_port_its_own_connections` |
| SRV-9 | A connection can still be upgraded, as a WebSocket is. | `a_connection_can_be_upgraded` |
| SRV-10 | `MAX_CONNECTIONS` sets the limit, and `0` is invalid. | `the_connection_limit_is_a_setting_and_cannot_be_zero` |
| SRV-11 | A real `SIGTERM` stops `server::run` cleanly: the process exits with success, and a request in flight and a job in progress finish first, whether the job runs in a worker or beside a server. With `run_once_migrated`, a job still runs to completion once no migration is pending, and a `SIGTERM` during the wait stops it, exits cleanly, and leaves the job queued. | `sigterm_lets_a_request_in_flight_finish_and_exits_cleanly`, `sigterm_lets_a_job_in_progress_finish_in_a_worker`, `sigterm_lets_a_job_in_progress_finish_beside_a_server`, `sigterm_lets_a_job_finish_once_the_migrations_are_done`, `sigterm_while_migrations_are_pending_stops_the_wait_and_runs_no_job` |
| SRV-12 | Ctrl-C (`SIGINT`) stops `server::run` as `SIGTERM` does: a request in flight finishes, and the process exits with success. | `ctrl_c_lets_a_request_in_flight_finish_and_exits_cleanly` |
| CLT-1 | With no `TRUSTED_PROXIES`, and for any peer not listed, `X-Forwarded-For` is ignored. | `with_no_proxies_the_header_is_ignored`, `a_caller_that_is_no_proxy_cannot_name_an_address`, `with_no_trusted_proxy_a_forged_header_changes_nothing` |
| CLT-2 | Behind trusted proxies, the client is the rightmost untrusted entry, so an entry the caller wrote is not believed. An entry with a port, as `203.0.113.9:51234` or `[2001:db8::1]:51234`, is its address. | `an_entry_with_a_port_is_its_address`, `the_rightmost_untrusted_entry_is_the_client`, `an_entry_the_caller_wrote_is_not_believed`, `repeated_headers_read_as_one_list`, `with_only_proxies_the_leftmost_is_the_client`, `an_ipv4_address_inside_ipv6_is_the_same_address` |
| CLT-3 | An unreadable entry ends the walk at the last good address, and at most 32 entries are read. | `an_unreadable_entry_ends_the_walk`, `a_long_header_stops_at_the_limit` |
| CLT-4 | The address reaches a handler through `ClientAddr`, and a layer as a plain `IpAddr` extension, and stays out of the request span. | `a_handler_gets_the_address_behind_a_trusted_proxy` |
| CLT-5 | `TRUSTED_PROXIES` takes addresses and CIDR ranges. A bad list trusts none, and refuses to boot in production. | `ranges_read_and_match`, `a_bad_range_is_refused`, `trusted_proxies_are_read_and_a_bad_list_trusts_none` |
| SRV-13 | An idle connection is kept for `KEEP_ALIVE_TIMEOUT_SECONDS`, 75 by default, a separate limit from SRV-7, so that it can outlast a load balancer's. `0` keeps it for ever. Neither limit cuts off a request being served, a response still reaching the client, or an upgraded connection. A connection is idle from the last byte written, so a client that stops reading a finished response is dropped at this limit. | `an_idle_connection_outlasts_the_header_limit`, `an_idle_connection_is_dropped_at_the_keep_alive_limit`, `neither_limit_cuts_off_a_slow_handler`, `neither_limit_cuts_off_a_slow_response_body`, `an_upgraded_connection_is_left_alone`, `a_limit_of_zero_means_none`, `a_long_response_outlasts_the_keep_alive_limit`, `a_response_going_out_at_shutdown_is_not_cut_off`, `a_client_that_stops_reading_a_finished_response_is_dropped`, `a_limit_too_long_for_the_clock_means_none` |
| SRV-14 | A client that has stopped reading can hold up a response for `SEND_STALL_TIMEOUT_SECONDS`, 60 by default, counted from a write its socket cannot take, and is then dropped, freeing its slot, at shutdown too. A write that goes through clears the limit, so a slow client keeps its response, and waiting does not move it. A handler or stream with nothing to send never blocks a write, so no time limit applies to it, and an upgraded connection is left alone. `0` waits for ever. | `a_client_that_stops_reading_a_stream_loses_its_slot`, `a_stream_with_no_send_stall_limit_keeps_its_slot`, `a_reader_that_keeps_up_outlasts_the_send_stall_limit`, `a_reader_that_keeps_up_with_a_stream_outlasts_the_send_stall_limit`, `a_stalled_response_is_dropped_with_no_keep_alive_limit`, `a_stalled_client_cannot_hold_shutdown`, `waiting_on_a_blocked_write_does_not_move_its_deadline`, `neither_limit_cuts_off_a_slow_response_body`, `the_send_stall_limit_is_a_setting`, `a_limit_of_zero_means_none` |
| SRV-15 | Told to stop, the server keeps accepting connections for `SHUTDOWN_DRAIN_SECONDS`, 0 by default, then stops listening and lets requests finish. `SHUTDOWN_TIMEOUT_SECONDS` counts for requests from the end of the drain. A drain too long to add to the clock is a drain for ever, never a panic. | `the_drain_keeps_accepting_and_tells_handlers_shutdown_has_begun`, `with_no_drain_the_listener_closes_at_once`, `a_drain_too_long_to_add_to_now_does_not_panic_at_shutdown` |
| SRV-16 | `server::Shutdown` is an extractor that says whether shutdown has begun, and waits for it, so a long-lived response ends itself. A request served other than by this server gets one that never begins, and all of those share one sender, so none leaks memory. | `the_drain_keeps_accepting_and_tells_handlers_shutdown_has_begun`, `a_stream_waiting_on_shutdown_ends_itself`, `a_request_outside_this_server_never_sees_shutdown`, `every_never_shares_one_sender_and_none_begins` |
| SRV-17 | A connection from a range in `PROXY_PROTOCOL_FROM` starts with a PROXY protocol header, version 1 or 2, read exactly so the request after it is left whole, within `HTTP_REQUEST_HEADER_READ_TIMEOUT_SECONDS`. The client it names is the connection's address, which `TRUSTED_PROXIES` then applies to. A header naming no client, `UNKNOWN` or `LOCAL`, keeps the peer's address. A connection from those ranges with no header, a bad one, a version 1 line over 107 bytes, or a version 2 header over 4096 bytes after its fixed part, is closed. A connection from anywhere else is served with no header read, so a header it sends is not believed. A bad list reads from none, and refuses to boot in production. The internal port, `INTERNAL_PORT`, takes no PROXY header from anyone, as probes and scrapes reach it directly. | `a_balancers_proxy_header_names_the_client`, `a_balancer_connection_without_a_proxy_header_is_closed`, `a_proxy_header_from_anyone_else_is_not_believed`, `a_v1_header_names_the_client_and_leaves_the_request`, `a_v2_header_names_the_client_and_leaves_the_request`, `a_v2_header_names_an_ipv6_client_too`, `a_header_that_names_no_client_keeps_the_peer`, `a_missing_long_or_bad_header_is_refused`, `proxy_protocol_ranges_are_read_and_a_bad_list_reads_from_none`, `the_internal_port_takes_no_proxy_header_where_the_main_port_needs_one`, `no_bytes_make_it_panic_or_read_past_its_limit`, `a_header_either_version_writes_names_its_client_and_no_more_is_read` |
| SRV-18 | `axa::tls::install_provider` installs aws-lc-rs as the process's one rustls crypto provider, unless one is installed, and is safe to call again. `db::connect`, `AppContext::new`, and `axa-test`'s `boot_test` and `request` call it first, so a client built with reqwest's `rustls-no-provider` works anywhere after boot. The subcrates that open TLS connections on the process's provider install it too. | `the_provider_is_aws_lc_rs_and_installing_it_twice_is_harmless` |
| SRV-19 | A connection that cannot be accepted, such as with no file descriptors left, is logged and tried again after a second, rather than ending the server or spinning. One that its client ended first, aborted, reset, or refused, is passed over at once, so a client that does so holds nobody up. | `a_failed_accept_waits_a_second_and_tries_again`, `a_client_that_leaves_before_it_is_accepted_holds_nobody_up` |
| SRV-20 | A shutdown signal that cannot be handled is logged and never fires, leaving the signal its default action, and slots that were closed would wait for shutdown: neither panics. | `a_signal_that_cannot_be_handled_is_logged_and_never_fires`, `closed_slots_never_yield_a_connection_and_wait_for_shutdown` |
| SRV-22 | A migrations check that panics, while making its future or while it runs, is logged and asked again, so `server::run_once_migrated` goes on waiting. | `a_panicking_migrations_check_retries_until_ready`, `a_migrations_check_that_panics_before_its_future_is_retried` |
| SRV-21 | `AppContext::for_test` is a context in the `test` environment, with the given database handle, the settings `Config::from_lookup` gives an empty `Defaults::database` and no variables, and an empty store, whatever the process environment holds. | `a_test_context_takes_one_call_and_reads_nothing_from_the_process` |
| SRV-23 | With `post-quantum-cryptography`, off by default, a TLS 1.3 connection that takes the process's provider prefers the hybrid `X25519MLKEM768`, and negotiates it with a peer that has it; without the feature, `rustls` 0.23.48 and later still prefer `X25519MLKEM768` on aws-lc-rs, while earlier `rustls` 0.23 releases offer it after `X25519`. `axa::http_client`, `axa::storage`, `axa::redis`, the Redis rate limit, both Diesel crates, mail, the Keycloak key fetch, OpenTelemetry export, Postgres Toasty, sqlx, and SQL Server with `Encrypt=strict` agree on it. SQL Server below `strict` stays on TLS 1.2, which has no hybrid. Every cryptographic crate in the build is named in `help/post-quantum-cryptography`. | `with_post_quantum_cryptography_a_handshake_takes_the_hybrid_group`, `the_http_client_agrees_the_hybrid`, `s3_storage_agrees_the_hybrid`, `the_redis_cache_agrees_the_hybrid`, `the_redis_rate_limit_agrees_the_hybrid`, `postgres_diesel_agrees_the_hybrid`, `mysql_diesel_agrees_the_hybrid`, `postgres_toasty_agrees_the_hybrid`, `mail_agrees_the_hybrid`, `the_keycloak_key_fetch_agrees_the_hybrid`, `opentelemetry_export_agrees_the_hybrid`, `sql_server_with_strict_encryption_agrees_the_hybrid`, `sql_server_without_strict_encryption_stays_on_tls_12`, `sqlx_agrees_the_hybrid`, `every_cryptographic_crate_is_in_the_inventory` |
| SRV-24 | The TLS and the certificate checks of every connection run on aws-lc-rs, which builds AWS-LC, so a C compiler is needed. `ring` is built only with the `keycloak` and `paseto` features, whose `jsonwebtoken` and `rusty_paseto` check and make token signatures with it, and the `postgres-toasty` feature, whose driver names it, though its connections use the installed provider. The `mssql` feature does not build it: `mssql` 4 moved to aws-lc-rs. No sqlx feature built asks for it. `deny.toml` refuses any other dependent. | CI's `cargo tree` checks, `cargo deny check bans` |
| SRV-25 | `axa::tls::install_counting_provider`, called first in `main` in place of `install_provider`, installs the same provider with each key exchange passed on unchanged and counted once it completes. `axa::tls::key_exchanges` tells how many completed on each group, so a hybrid that is lost shows. It answers `false`, and counts nothing, when a provider is installed already. It counts the connections that take the process's provider, which those of sqlx and `axa-postgres-diesel` do not, as each names aws-lc-rs itself. Nothing calls it but the service. | `each_group_agreed_is_counted_and_a_lost_hybrid_shows`, `a_counted_group_answers_every_question_as_the_group_itself_does`, `a_service_that_counts_first_sees_the_group_of_each_connection`, `a_counted_group_is_as_approved_as_the_group_itself` |

### 4.12 SeaORM support

`axa-postgres-seaorm` lets a project keep SeaORM while it leaves Loco. It stays available
after the Main X Index services move to sqlx, for other projects making the same
move.

| Id | Requirement | Test |
|---|---|---|
| SEA-1 | Table names are pluralised snake case. | `table_names_are_pluralised_snake_case` |
| SEA-2 | `create_table` adds `created_at` and `updated_at`. | `schema_helpers_against_postgres` |
| SEA-3 | Foreign keys are named `fk-<table>-<column>-to-<parent>`, and a `?` suffix makes one optional. | `schema_helpers_against_postgres` |
| SEA-4 | Each `ColType` makes the column it names: its Postgres type, `NOT NULL` or `NULL`, and `UNIQUE`, a primary key, or a default where it says so. `JsonBinary` is `jsonb`, and `TimestampWithTimeZone` is `timestamp with time zone`. | `each_column_type_makes_the_column_it_names` |

### 4.13 Subcrates

Each subcrate is optional, is enabled by a feature of `axa`, and is re-exported
under that feature's name. Each can also be used alone. Their requirements are
stated here and proved by their own tests. There are two exceptions.
`axa-environment` (ENV-6) and `axa-problem` are always included, and `axa::problem`
always exists, as `axa::Error` answers with it. The `problem` feature adds nothing,
and stays so that a service naming it still builds.

Paging is `axa-cursor-pagination`, the `cursor-pagination` feature, as
`axa::cursor_pagination`. Offset paging is gone (P-10): its total could count rows a
record policy hides, an offset is a scan, and the position was the caller's.
`axa-offset-pagination`, and `axa-pagination` before it, stay on crates.io for services
still on Axa 0.8 or earlier, and are not published again. `axa` 0.9 has no
`offset-pagination` or `pagination` feature, and no `axa::offset_pagination` or
`axa::pagination`. PAG-1, PAG-2, PAG-3, PAG-5, and PAG-6 went with them.

| Id | Crate | Requirement | Test |
|---|---|---|---|
| SQX-1 | `axa-postgres-sqlx` | Pool settings reach sqlx. | `pool_settings_reach_the_options` |
| SQX-2 | `axa-postgres-sqlx` | Migrations apply, and reverting takes back exactly the requested steps. | `pooling_and_migrations_against_postgres` |
| SQX-3 | `axa-postgres-sqlx` | Services booting together all migrate. | `services_booting_together_all_migrate` |
| SQX-4 | `axa-postgres-sqlx` | A table or type name reaches SQL only through `quote_identifier`, which refuses anything but lowercase ASCII letters, digits, and underscores. | `unsafe_identifiers_are_refused`, `quote_all_fails_on_any_bad_name` |
| SQX-5 | `axa-postgres-sqlx` | Recreating a test database keeps its extensions. | `recreating_keeps_extensions` |
| SQX-6 | `axa-postgres-sqlx` | Status works on a database that was never migrated. | `status_on_a_fresh_database_shows_nothing_applied` |
| SQX-7 | `axa-postgres-sqlx` | `Db` lets one function take the pool or an open transaction, in a future that can be spawned. | `one_function_serves_the_pool_and_a_transaction` |
| SQX-8 | `axa-postgres-sqlx` | `begin_with` opens a transaction with each `(name, value)` set by `set_config($1, $2, true)`, bound, so it holds for that transaction and is gone after it commits or rolls back, on the same pooled connection. | `a_setting_lasts_for_its_transaction_and_never_reaches_the_next` |
| SQX-9 | `axa-postgres-sqlx` | `begin_with` sets only a custom setting, two or more dotted parts of lower-case letters, digits, and underscores, such as `app.tenant`, and refuses any other name, such as `role` or `search_path`, with `InvalidArgument` before anything is sent. | `only_custom_settings_can_be_set`, `a_refused_setting_name_fails_before_anything_is_sent` |
| SQX-10 | `axa-postgres-sqlx` | `row_security` reports whether the pool's role is a superuser or has `BYPASSRLS`, and each named table that is missing or lacks row-level security or `FORCE ROW LEVEL SECURITY`, so `holds` is true only when every policy applies to the role. | `row_security_holds_only_for_a_role_without_bypass_on_a_forced_table` |
| SQX-11 | `axa-postgres-sqlx` | `sqlx` `0.9.1+` retries a stale plan outside a transaction itself; one returned to the caller (such as inside a transaction) makes `is_stale_plan` true for SQLSTATE `0A000` with "cached plan must not change result type", and `note_stale_plan` records it, so that a pool from `connect` retires, when next acquired, every connection opened at or before then, and the next attempt prepares the statement afresh. | `a_stale_plan_retires_the_connection_and_the_next_attempt_works`, `a_connection_is_retired_only_if_opened_by_the_last_stale_plan`, `an_idle_connection_from_before_a_stale_plan_is_retired_when_pinged` |
| SQX-12 | `axa-postgres-sqlx` | `statement_timeout_ms`, `application_name`, and `read_only` in `PoolConfig` reach every connection `connect` opens, as libpq's `options` and `application_name` in the URL. The URL's own `application_name` wins, its own `options` beside a setting here is refused, however either name is percent-encoded, and an application name Postgres would change is refused. | `every_connection_starts_with_the_session_settings`, `session_settings_become_connection_parameters`, `a_url_that_sets_them_already_is_kept_or_refused`, `a_parameter_name_is_compared_once_decoded` |
| SQX-13 | `axa-postgres-sqlx` | `run_background` runs each `Background` migration not yet recorded in `axa_background_migrations`, its statements one at a time outside any transaction, so `CREATE INDEX CONCURRENTLY` works, and records it once they have all run. A second run runs nothing, and `pending_background` names what has not run. It runs them with no `statement_timeout`, whatever the pool's; `migrate` has the pool's. | `background_migrations_run_outside_a_transaction_once_each`, `a_background_migration_outlasts_the_statement_timeout` |
| SQX-14 | `axa-postgres-sqlx` | One process at a time holds `BACKGROUND_LOCK`, a session advisory lock, while it runs them: another answers `None` and runs nothing. A failure stops the run, leaves that migration unrecorded to run again, and frees the lock. A name empty, over 200 characters, with a control character, or used twice is refused before anything runs. | `a_process_finding_the_lock_held_runs_nothing`, `a_failed_background_migration_is_left_to_run_again_and_frees_the_lock`, `a_background_migration_named_twice_or_badly_is_refused` |
| SQX-15 | `axa-postgres-sqlx` | `dangerously_recreate` drops every table, view, and enum type in `public` but those an extension owns, and migrates from the first migration. | `recreating_drops_views_and_types_and_keeps_what_an_extension_owns` |
| ENV-D | `axa-environment` | A command that destroys data may run only in development or test, and only when confirmed. | `data_is_destroyed_only_in_development_or_test_and_only_when_confirmed` |
| PAG-4 | `axa-cursor-pagination` | `LIKE` wildcards are escaped, backslash first. | `like_wildcards_are_neutralised`, `backslash_is_escaped_first` |
| PAG-7 | `axa-cursor-pagination` | A collection read MUST NOT take `?offset=`, and MUST NOT send `X-Total-Count`. | `there_is_no_offset_parameter`, `a_response_carries_no_total` |
| PAG-8 | `axa-cursor-pagination` | A page is chosen by an opaque `?cursor=`. The response MUST carry the next page as a `Link` header with `rel="next"`, and the last page MUST carry none. The body is a bare JSON array. | `the_next_page_is_a_link_and_the_last_page_has_none`, `a_cursor_round_trips_to_the_next_page`, `a_body_is_a_bare_json_array_of_the_page` |
| PAG-9 | `axa-cursor-pagination` | A limit that is zero, not a number, given twice, or above the endpoint's maximum MUST be refused with `422`, never clamped or replaced by the default. Only a missing limit uses the default. | `a_bad_limit_is_refused_not_clamped`, `a_missing_limit_uses_the_default_and_the_first_page_starts_at_zero` |
| PAG-10 | `axa-cursor-pagination` | A response MUST NOT send a total, because a total would count rows the caller's record policy hides. | `a_response_carries_no_total` |
| PAG-11 | `axa-cursor-pagination` | A cursor MUST be signed by the service, so that a caller cannot make one up or edit one. A cursor that is malformed, carries a bad signature, is given twice, or belongs to another query MUST be refused with `422`. A cursor belongs to the path and every query parameter but `cursor` and `limit`, in any order, so the limit may change between pages. | `a_made_up_cursor_is_refused`, `an_edited_cursor_is_refused`, `a_cursor_from_another_query_is_refused`, `a_cursor_signed_by_another_key_is_refused`, `the_filters_may_come_in_any_order_and_the_limit_may_change` |
| PAG-12 | `axa-cursor-pagination` | A key is at least 32 bytes, its `Debug` never shows it, and `CursorKey::with_previous` accepts older keys during key rotation while issuing new cursors under the primary key. | `a_short_key_is_refused_and_a_key_is_never_shown`, `cursor_key_rotation_accepts_previous_keys_and_signs_with_primary` |
| PAG-13 | `axa-cursor-pagination` | `CursorPage::bounds` asks for one row more than the page, so that `split` can tell whether more follow, and refuses an offset or limit overflow as `PageError::BadCursor`. | `bounds_fetch_one_more_row`, `a_cursor_past_what_sql_holds_is_refused` |
| PAG-14 | `axa-cursor-pagination` | A refusal quotes nothing the caller sent, and as `axa::Error` it is a `422` problem with the `code` `unprocessable_entity`. | `an_error_quotes_nothing_the_caller_sent`, `a_bad_page_is_a_422_problem_that_quotes_nothing` |
| PAG-15 | `axa-cursor-pagination` | `CursorPage::new_in` signs a cursor over a context, such as the tenant, as well, so a cursor made in one context is refused as `BadCursor` in any other, and in none. An empty context is `CursorPage::new`, whose cursors are as before (TN-8). | `a_cursor_made_in_one_context_is_refused_in_another` |
| PAG-16 | `axa-cursor-pagination` | `CursorPage::next_link_at` signs a next link at any offset past the page's own, for its path, filters, and context, in the cursor format `next_link` makes, and gives none for an offset at or before its own, or one whose page would not fit SQL. | `a_next_link_may_start_at_any_offset_past_the_page`, `a_page_keeps_its_key_out_of_its_debug_text_and_compares_by_what_it_signs` |
| PAG-17 | `axa-cursor-pagination` | `CursorPage::fill` reads in batches of the page and one row more, keeping the rows `keep` accepts, until the page is full, the list ends, or its budget is spent. The next page starts right after the last row returned. There is a link when a kept row follows the full page, and none when the list ends. Following the links shows each kept row once, in order. With every row kept it is one read of `bounds`. | `with_every_row_kept_fill_is_one_read_and_the_usual_next_link`, `fill_reads_on_past_hidden_rows_and_the_next_page_starts_after_the_last_returned`, `fill_ends_without_a_link_when_no_row_the_caller_sees_follows`, `following_filled_pages_shows_each_visible_row_once_in_order` |
| PAG-18 | `axa-cursor-pagination` | `fill` reads no more than `max_scan` rows, raised to one batch, and a page that spends it ends with a link from where the reading stopped, so every link moves past the page. | `a_spent_budget_ends_the_page_with_a_link_from_where_the_reading_stopped`, `following_filled_pages_shows_each_visible_row_once_in_order` |
| PST-1 | `axa-paseto-auth` | Every path is protected unless listed as public. | `an_unlisted_path_is_protected_too` |
| PST-8 | `axa-paseto-auth` | Enforcement is on unless a service turns it off, and turning it off logs a warning. | `enforcement_is_on_unless_turned_off`, `a_refusal_leaves_one_audit_line_and_an_allowed_request_none` |
| PST-2 | `axa-paseto-auth` | A public prefix matches whole path segments only, and an empty one matches nothing. `axa-keycloak-auth` does the same. | `prefixes_match_whole_segments_only`, `an_empty_prefix_opens_nothing` |
| PST-3 | `axa-paseto-auth` | A missing, forged, expired, or empty-subject token is a `401`. | `a_missing_token_is_a_401`, `a_token_signed_by_another_key_is_a_401`, `an_expired_token_is_a_401`, `an_empty_or_whitespace_subject_is_refused` |
| PST-4 | `axa-paseto-auth` | Under the default policy any valid token reads, and every mutation needs an explicit allow. | `any_valid_token_may_read`, `no_attributes_means_no_mutation`, `write_access_writes_but_cannot_delete_or_merge`, `admin_access_may_delete_and_merge` |
| PST-5 | `axa-paseto-auth` | A trailing slash cannot downgrade a destructive action. | `a_trailing_slash_cannot_downgrade_a_destructive_post`, `a_trailing_slash_does_not_reach_a_destructive_route_with_write_access` |
| PST-6 | `axa-paseto-auth` | `AuthUser` verifies even with enforcement off, and fails closed without the middleware. | `auth_user_verifies_even_with_enforcement_off`, `auth_user_fails_closed_without_the_middleware` |
| PST-7 | `axa-paseto-auth` | An edited policy applies to the next request. | `an_edited_policy_applies_to_the_next_request` |
| PST-9 | `axa-paseto-auth` | A refused caller learns nothing about why. A refusal is a problem. A `401`'s `detail` is always `invalid token` and a `403`'s is always `forbidden`, its `code` says no more than its status, and the reason goes to the log. | `a_refusal_tells_the_caller_nothing_about_why`, `a_rejection_answers_with_the_problem_media_type` |
| PST-10 | `axa-paseto-auth` | `parse_bool` does not read an unknown word as off. | `on_off_settings_parse` |
| PST-11 | `axa-paseto-auth` | A decision carrying an obligation the service has not declared is a `403`. A handler reads a declared one through `Allowed`, which is refused where nothing was decided. | `an_obligation_nobody_carries_out_is_refused`, `a_handler_reads_the_obligations_the_service_declared`, `allowed_is_refused_where_nothing_was_decided` |
| PST-12 | `axa-paseto-auth` | A `401` carries `WWW-Authenticate: Bearer`, as RFC 9110 requires, with no `error` parameter, so the challenge says no more than the status. A `403` carries none. | `a_401_carries_a_bearer_challenge_and_a_403_does_not` |
| PST-13 | `axa-paseto-auth` | `Tenant` is exactly one value of the guard's tenant attribute, `tenant` unless `GuardConfig::tenant_attribute` names another, read only from a token the guard verified and the policy allowed. | `a_tenant_is_exactly_one_valid_id_from_the_verified_token`, `the_guard_can_name_the_tenant_attribute` |
| PST-14 | `axa-paseto-auth` | With no verified, allowed caller, as on a public path or with no middleware, `Tenant` is a `401` with `WWW-Authenticate: Bearer`. A token with no tenant, more than one, or one that is not a tenant id is a `403`, code `no_tenant`, quoting none of the token's values, with an `auth_refused` audit line. | `with_no_verified_caller_there_is_no_tenant`, `a_tenant_is_exactly_one_valid_id_from_the_verified_token`, `a_refusal_leaves_one_audit_line_and_an_allowed_request_none` |
| PST-15 | `axa-paseto-auth` | A tenant id is lower-case ASCII letters, digits, and hyphens, 1 to 63 characters, not starting or ending with a hyphen, as a DNS label is. | `a_tenant_id_is_a_dns_label_in_lower_case` |
| PST-16 | `axa-paseto-auth` | `Tenant::from_extensions` finds the tenant the extractor finds, from a request's extensions, for code inside the guard such as a limit's key, and writes no audit line. With no verified, allowed caller it is `Unauthenticated`. | `from_extensions_finds_the_tenant_the_extractor_finds` |
| PST-17 | The guard records the tenant it verified, as PST-13 reads it, on the current span's `tenant` field, which records nothing where the span has none. A token with no tenant leaves the field empty and the request goes on. | `the_guard_records_the_tenant_only_where_the_span_asks` |
| PST-18 | `refuse_suspended`, inside the guard, refuses a verified caller whose tenant the service's `SuspendedCheck` says is suspended, from its next request, as `403`, code `tenant_suspended`, with an audit line naming the subject and tenant and not the email. A request with no tenant passes on, for `Tenant` to refuse (TN-11). | `a_suspended_tenant_is_refused_from_its_next_request`, `a_refusal_leaves_one_audit_line_and_an_allowed_request_none` |
| PST-19 | `axa-paseto-auth` | `Guard::authorize` and `Guard::enforce` decide one request outside the middleware as the middleware does, `401` and `403` alike, and `authorize` gives back what was allowed, or `None` for a public path. | `enforce_and_authorize_decide_as_the_middleware_does` |
| DSL-1 | `axa-postgres-diesel` | No C database library is linked. | `cargo tree` shows no `pq-sys`, `libpq`, or `openssl`, checked in CI |
| DSL-2 | `axa-postgres-diesel` | Migrations apply, and reverting takes back exactly the requested steps. | `pooling_and_migrations_against_postgres` |
| DSL-3 | `axa-postgres-diesel` | A name reaches SQL only through `quote_identifier`. | `unsafe_identifiers_are_refused`, `quote_all_fails_on_any_bad_name` |
| DSL-5 | `axa-postgres-diesel` | A pool that is all in use answers with an error within `wait_timeout`, rather than waiting for ever. | `a_pool_that_is_all_in_use_answers_with_an_error_in_time` |
| DSL-4 | `axa-postgres-diesel` | Recreating a test database keeps its extensions and what they own, and drops every other table, view, and enum type in `public`. | `recreating_keeps_extensions`, `recreating_drops_views_and_types_and_keeps_what_an_extension_owns` |
| DSL-6 | `axa-postgres-diesel` | `set_local` sets each setting for the rest of the open transaction, as SQX-8 says, and refuses, before sending anything, a connection with no transaction open with `NotInTransaction`, and any name SQX-9 refuses. `row_security` reports as SQX-10 says. | `settings_last_for_their_transaction_and_row_security_is_checked`, `only_custom_settings_can_be_set` |
| DSL-7 | `axa-postgres-diesel` | The session settings, as SQX-12 says. | `every_connection_starts_with_the_session_settings`, `session_settings_become_connection_parameters`, `a_url_that_sets_them_already_is_kept_or_refused`, `a_parameter_name_is_compared_once_decoded` |
| DSL-8 | `axa-postgres-diesel` | `is_stale_plan` is Postgres's "cached plan must not change result type", read from the message as Diesel passes on no SQLSTATE, and `note_stale_plan` records it, so that a pool from `connect` or `pool_with_tls` retires, before handing it out again, every connection opened at or before then. | `a_stale_plan_retires_the_connection_and_the_next_attempt_works`, `a_connection_is_retired_only_if_opened_by_the_last_stale_plan` |
| DSL-9 | `axa-postgres-diesel` | An `sslmode` of `verify-ca` or `verify-full` reaches `tokio-postgres`, which reads neither, as `require`. Nothing is checked less: the crate's TLS settings check the certificate's chain and host name for every TLS connection. | `a_strict_sslmode_reaches_the_driver_as_the_strictest_it_reads` |
| TRA-1 | `axa-tera-templates` | HTML templates escape values unless a template says `safe`. | `html_templates_escape_values`, `safe_turns_escaping_off` |
| TRA-2 | `axa-tera-templates` | A missing variable or template is an error, not blank output. | `a_missing_variable_is_an_error_rather_than_blank`, `a_missing_template_is_an_error` |
| TRA-3 | `axa-tera-templates` | A failed render is HTML, and shows the visitor nothing from the template. | `a_failed_render_shows_nothing_to_the_visitor` |
| TRA-4 | `axa-tera-templates` | A template syntax error is found when templates load. | `a_syntax_error_is_found_at_boot` |
| TRA-5 | `axa-tera-templates` | A page sends its own `content-security-policy`, which beats `axa`'s production default, so its stylesheets and images load. | `a_page_can_load_its_own_files_in_production`, `json_keeps_the_strict_policy` |
| TRA-6 | `axa-tera-templates` | `from_glob` loads each file a glob matches, named by its path below the glob's fixed part, and fails on one that does not parse, and on a glob that matches no file, as when the directory is missing. An `Error` says what Tera said, and keeps Tera's error as its source. | `a_glob_loads_each_file_by_its_path_and_finds_a_syntax_error_too`, `a_glob_that_matches_no_file_is_refused`, `an_error_says_what_tera_said_and_keeps_it_as_its_source` |
| MAU-1 | `axa-maud-templates` | Values spliced into `html!` are escaped in text and attributes, unless wrapped in `PreEscaped`. | `values_are_escaped_in_text_and_attributes`, `pre_escaped_turns_escaping_off` |
| MAU-2 | `axa-maud-templates` | A `Page` answers as HTML with `PAGE_CSP`, which beats `axa`'s production default, so its stylesheets and images load. | `a_page_is_html_with_its_own_policy`, `a_maud_page_can_load_its_own_files_in_production`, `json_keeps_the_strict_policy_beside_maud` |
| MAU-3 | `axa-maud-templates` | A handler's error, through `?` into `Error`, answers a generic `500` in HTML, and shows the visitor nothing of it. | `a_failed_page_shows_nothing_to_the_visitor`, `an_error_can_be_a_message` |
| MJT-1 | `axa-minijinja-templates` | HTML templates, named `.html`, `.htm`, or `.xml`, alone or before `.j2`, `.jinja`, or `.jinja2`, escape values unless a template says `safe`. Other names are not escaped. | `html_templates_escape_values`, `safe_turns_escaping_off`, `other_extensions_are_not_escaped` |
| MJT-2 | `axa-minijinja-templates` | Printing, looping over, or reading a field of an undefined value, or rendering a missing template, is an error, not blank output. Testing an undefined value is false, and `default` replaces it. Data that is not a map is an error. | `a_missing_value_is_an_error_rather_than_blank`, `a_missing_value_can_be_tested_or_defaulted`, `a_missing_template_is_an_error`, `data_must_be_a_map` |
| MJT-3 | `axa-minijinja-templates` | A failed render is HTML, and shows the visitor nothing from the template. | `a_failed_render_shows_nothing_to_the_visitor` |
| MJT-4 | `axa-minijinja-templates` | Every template is read and parsed when templates load, so a syntax error anywhere, a symlink in the template tree, or an unreadable directory fails at boot. `from_dir` names each file by its path inside the directory, with `/` between parts, and skips a file or folder whose name starts with a dot. An `Error` says what MiniJinja said, and keeps MiniJinja's error, and through it the file system's, as its source. | `a_syntax_error_is_found_at_boot`, `a_syntax_error_in_a_directory_is_found_at_boot`, `symlinks_in_a_directory_are_refused`, `a_directory_loads_by_relative_name_and_skips_dot_files`, `an_error_says_what_minijinja_said_and_keeps_its_cause` |
| MJT-5 | `axa-minijinja-templates` | A page sends its own `content-security-policy`, which beats `axa`'s production default, so its stylesheets and images load. | `the_html_response_has_the_html_media_type_and_page_policy`, `a_minijinja_page_can_load_its_own_files_in_production`, `json_keeps_the_strict_policy_beside_minijinja` |
| KCK-1 | `axa-keycloak-auth` | A missing, expired, forged, or unsigned token, or one with the wrong issuer or audience, is a `401`. | `bad_tokens_are_401s`, `a_changed_payload_fails_the_signature_check`, `an_unsigned_token_is_a_401` |
| KCK-2 | `axa-keycloak-auth` | A token with an unverified email is a `401`. | `bad_tokens_are_401s` |
| KCK-3 | `axa-keycloak-auth` | A role grants nothing unless the role map names it. | `mapped_roles_decide_what_a_caller_may_do`, `an_unmapped_role_grants_nothing` |
| KCK-4 | `axa-keycloak-auth` | A refused caller learns nothing about why: a missing header, one that is not a bearer token, and a route without the middleware are each `invalid token`, as a bad token is. A refusal is a problem, written here because of KCK-9. A `403` does not name the rule, which goes to the log. | `a_refusal_tells_the_caller_nothing_about_why`, `a_forbidden_caller_is_not_told_which_rule_refused_them`, `a_rejection_answers_with_the_problem_media_type` |
| KCK-5 | `axa-keycloak-auth` | An unreachable realm refuses every token, and a request waits about five seconds at most for the realm's keys. | `an_unreachable_realm_refuses_every_token` |
| KCK-6 | `axa-keycloak-auth` | A PASETO is accepted only through a verifier the service supplies, and then under the same policy, with a blank subject refused whatever the verifier says. | `a_paseto_is_refused_unless_the_guard_accepts_them`, `with_paseto_both_kinds_of_token_work_under_one_policy`, `a_paseto_with_a_blank_subject_is_refused` |
| KCK-7 | `axa-keycloak-auth` | A half-finished configuration is an error, never Keycloak silently off. | `a_half_configuration_is_an_error_rather_than_off`, `no_url_means_keycloak_is_off` |
| KCK-8 | `axa-keycloak-auth` | `AuthUser` verifies even with enforcement off, and fails closed without the middleware. | `with_enforcement_off_no_token_is_needed_except_by_auth_user`, `auth_user_fails_closed_without_the_middleware` |
| KCK-9 | `axa-keycloak-auth` | It depends on neither `authentication-verifier` nor any other `axa` crate, and states the source of each copy. | `no_dependency_on_what_this_crate_was_copied_from` |
| KCK-10 | `axa-keycloak-auth` | Only an access token passes: one with no audience, a `typ` other than `Bearer`, or an `nbf` or `iat` in the future is a `401`. | `only_a_current_access_token_for_this_audience_passes` |
| KCK-11 | `axa-keycloak-auth` | A decision carrying an obligation the service has not declared is a `403`. A handler reads a declared one through `Allowed`, which is refused where nothing was decided. | `an_obligation_nobody_carries_out_is_refused`, `a_handler_reads_the_obligations_the_service_declared`, `allowed_is_refused_where_nothing_was_decided` |
| KCK-12 | `axa-keycloak-auth` | `KeycloakVerifier::ready` fails until the realm's keys have been fetched. | `ready_says_whether_tokens_can_be_verified` |
| KCK-13 | `axa-keycloak-auth` | A `401` carries `WWW-Authenticate: Bearer`, as RFC 9110 requires, with no `error` parameter, so the challenge says no more than the status. A `403` carries none. | `a_401_carries_a_bearer_challenge_and_a_403_does_not` |
| KCK-14 | `axa-keycloak-auth` | `Tenant` is exactly one value of the guard's tenant attribute, from the attributes the role map gave a verified, allowed caller, and is otherwise as PST-13 and PST-14. | `a_tenant_is_exactly_one_valid_id_from_the_mapped_roles`, `the_guard_can_name_the_tenant_attribute` |
| KCK-15 | `axa-keycloak-auth` | A tenant id follows PST-15. | `a_tenant_id_is_a_dns_label_in_lower_case` |
| KCK-16 | `axa-keycloak-auth` | `Tenant::from_extensions` follows PST-16. | `from_extensions_finds_the_tenant_the_extractor_finds` |
| KCK-17 | The guard records the tenant as PST-17 says. | `the_guard_records_the_tenant_only_where_the_span_asks` |
| KCK-18 | `refuse_suspended` follows PST-18. | `a_suspended_tenant_is_refused_from_its_next_request` |
| KCK-19 | `axa-keycloak-auth` | `Guard::authorize` and `Guard::enforce` decide one request outside the middleware as the middleware does, `401` and `403` alike, and `authorize` gives back what was allowed, or `None` for a public path or with enforcement off. A guard's `Debug` text holds none of its keys. | `authorize_and_enforce_decide_as_the_middleware_does`, `a_guard_shows_its_config_and_nothing_of_its_keys` |
| KCK-20 | `axa-keycloak-auth` | A `Tenant` taken with no guard before it, so with no verified caller, is a `401` with `WWW-Authenticate: Bearer`. A `Tenant` reads as its id through `AsRef<str>`, and a `SuspendedCheck` shows nothing of its closure. | `a_tenant_with_no_caller_is_a_401_and_one_with_a_caller_reads_as_text` |
| KCK-21 | `axa-keycloak-auth` | `settings_from_lookup` reads `<PREFIX>_KEYCLOAK_URL`, `_REALM`, `_AUDIENCES`, `_ROLE_MAP` or `_ROLE_MAP_FILE`, and `_REQUIRE_VERIFIED_EMAIL`. With no URL, or a blank one, Keycloak is off. A URL with no realm, no audience, or a role map that is not JSON fails closed, and so does a role map file that cannot be read, naming the variable and the path. The file wins over the variable. A verifier's `Debug` text shows its issuer and audiences, and not its role map. | `from_env_is_none_when_unconfigured_or_blank`, `from_env_reads_every_variable`, `from_env_fails_closed_on_a_half_configured_realm`, `a_role_map_file_is_read_in_place_of_the_variable_and_one_missing_fails_closed`, `settings_come_from_the_process_and_incomplete_ones_are_refused` |
| KCK-22 | `axa-keycloak-auth` | `ReloadablePolicy::reload_from` makes the policy in a file the active one, and keeps the last good one when the file cannot be read or is not a policy. `watch_file` polls the file and reloads it each time its contents change, but not for what was there at boot, and a change that does not parse is logged with where it failed, never the file's text, and keeps the last good policy. | `a_policy_reloads_from_its_file_and_a_bad_one_keeps_the_last`, `a_watched_file_reloads_when_it_changes_and_not_before` |
| KCK-23 | `axa-keycloak-auth` | The realm's discovery document and keys are fetched over `https` alone, whatever address the document names, unless the configured URL is loopback, following no redirect, in 30 seconds at most. | `keys_are_never_fetched_over_plain_http_from_another_machine`, `a_redirect_from_the_realm_is_not_followed` |
| KCK-24 | `axa-keycloak-auth` | A Keycloak URL holding a user or password is refused, and an error quotes none, nor the URL's query. | `a_url_with_a_user_or_password_is_refused_and_never_quoted` |
| RDS-7 | `axa-redis-cache` | A log line holds neither a key, which can name a person, nor a stored value. | `an_unreadable_entry_is_logged_without_its_key_or_value`, `a_failed_cache_write_is_logged_without_its_key_or_value`, `a_failed_read_is_logged_without_its_key` (Redis tests, the connection cut and Redis stalled) |
| RDS-1 | `axa-redis-cache` | Every entry expires. A TTL below one millisecond is refused, and one past what Redis takes is held to the longest it does, about 146 million years. | `a_huge_ttl_is_the_longest_redis_takes`, `a_huge_ttl_is_stored`, `a_zero_ttl_is_refused`, `a_zero_ttl_stores_nothing`, `entries_expire`, `the_default_ttl_applies` |
| RDS-2 | `axa-redis-cache` | Prefixes keep services apart. | `prefixes_keep_services_apart` |
| RDS-3 | `axa-redis-cache` | An unreadable entry is a miss, not a failure. | `an_unreadable_value_is_a_miss`, `a_changed_type_reads_as_a_miss` |
| RDS-4 | `axa-redis-cache` | `get_or_load` loads what the cache does not hold and keeps it, so the next call loads nothing. Calls that miss at the same time each load. A failed load stores nothing. | `get_or_load_loads_once`, `a_failed_load_stores_nothing` |
| RDS-5 | `axa-redis-cache` | Neither an outage nor a frozen Redis fails `get_or_load`. Every call has a time limit, and an outage costs a request one limit, not the client's own retries. A Redis that is down at boot does not stop the service: `connect` waits for no answer, each attempt to reach Redis is bounded by the same limit, and `ping` fails until Redis answers. | `an_outage_does_not_fail_get_or_load`, `a_frozen_redis_does_not_hold_a_request_up`, `every_call_is_bounded_while_the_client_reconnects`, `a_redis_that_is_down_at_boot_does_not_stop_the_service` |
| RDS-6 | `axa-redis-cache` | `Cache::memory` behaves like Redis in one process, and holds at most 32 MB, and starts again when its byte tally does not add up. A TTL past what an `Instant` holds is held for as long as the cache holds anything. | `the_memory_cache_stores_like_redis`, `clones_of_a_memory_cache_share_it`, `the_memory_cache_refuses_a_zero_ttl`, `the_memory_cache_loads_on_a_miss_only`, `an_expired_entry_is_gone_and_its_bytes_are_returned`, `replacing_an_entry_counts_only_the_new_one`, `the_memory_cache_never_holds_more_than_its_limit`, `stale_entries_go_before_live_ones`, `an_entry_of_exactly_the_limit_and_a_cache_filled_to_it_are_kept`, `the_limits_are_those_the_spec_names`, `a_tally_that_does_not_add_up_clears_the_cache`, `a_ttl_past_what_an_instant_holds_is_held_for_as_long_as_the_cache_holds_anything` |
| RDS-8 | `axa-redis-cache` | `for_tenant` gives a cache whose every read, write, and delete is under `prefix#tenant:`, which no unscoped key, `prefix:` and anything after, and no other tenant's key can equal. | `a_tenants_cache_sees_only_that_tenants_keys`, `no_key_of_the_service_is_ever_a_tenants`, `tenants_keep_their_keys_apart_in_redis` |
| RDS-9 | `axa-redis-cache` | `for_tenant` refuses, with `TenantScope`, a tenant that is not a tenant id as PST-15 says, a cache that is already a tenant's, and a cache with no prefix. | `a_tenants_cache_needs_a_tenant_id_a_prefix_and_no_tenant_yet` |
| RDS-10 | `axa-redis-cache` | Neither a `CacheConfig` nor a `Cache` shows a password in its `Debug` text. A config shows its URL with whatever comes before `@` as `REDACTED`, though it hold a `/`, `?`, or `#` unescaped, and any user, password, token, or key in the query, as `pass` in a `unix:` URL is, and a cache shows its prefix, tenant, and default TTL, and nothing of its connection. | `settings_never_show_the_password_in_their_url`, `a_cache_shows_its_prefix_tenant_and_ttl_and_nothing_of_its_connection` |
| OAP-1 | `axa-openapi-docs` | The document and the page are served at their paths. | `the_document_is_served_as_json`, `the_page_is_served_as_html` |
| OAP-2 | `axa-openapi-docs` | Swagger UI is one exact version, and every remote file carries an integrity hash. | `the_page_pins_an_exact_version_with_integrity_hashes` |
| OAP-3 | `axa-openapi-docs` | A title or URL cannot inject markup. | `the_title_cannot_inject_markup`, `the_spec_url_cannot_break_out_of_the_script` |
| OAP-4 | `axa-openapi-docs` | Bearer authentication is declared and required, keeping other components. | `bearer_auth_is_declared_and_required`, `bearer_auth_keeps_other_components` |
| OAP-5 | `axa-openapi-docs` | Parameter names do not distinguish routes. | `parameter_names_do_not_change_a_shape`, `agreement_is_empty_whatever_the_parameters_are_called` |
| OAP-6 | `axa-openapi-docs` | `drift` reports a mounted route the document lacks, and a documented operation with no route. | `a_mounted_route_missing_from_the_document_is_reported`, `a_documented_operation_with_no_route_is_reported`, `a_document_with_no_paths_reports_every_route` |
| OAP-7 | `axa-openapi-docs` | A path kept out on purpose, and a path item's members that are not HTTP methods, such as `summary` or an `x-` extension, are not reported. | `a_path_kept_out_on_purpose_is_not_reported`, `a_path_items_other_members_are_not_operations` |
| OAP-8 | `axa-openapi-docs` | `dangling_refs` reports a local `$ref` to nothing, and leaves references to other files alone. | `a_reference_that_resolves_is_not_reported`, `a_reference_to_nothing_is_reported_wherever_it_is`, `a_reference_to_another_file_is_left_alone` |
| OAP-9 | `axa-openapi-docs` | The Swagger UI page sets its own `content-security-policy`, so the production default does not blank it. | `the_page_sets_a_policy_that_lets_it_load` |
| OAP-10 | `axa-openapi-docs` | The page names its language and its title, holds the viewer in a `main` landmark, and tells a reader whose browser runs no scripts where the document is. That is a link only for a path on this host or an `http` or `https` URL, and escaped text otherwise. | `the_page_has_a_language_a_landmark_and_a_way_in_without_scripts`, `only_a_path_or_a_web_url_becomes_a_link` |
| SOR-1 | `axa-postgres-seaorm` | Pool settings reach `SeaORM`. | `pool_settings_reach_the_options` |
| SOR-2 | `axa-postgres-seaorm` | `query::condition()` builds the same conditions as Loco's, all of which must hold. | `eq_and_ne_compare_values`, `several_conditions_must_all_hold` |
| SOR-3 | `axa` | With `sea-orm`, validation failures become a `DbErr` with Loco's compact JSON text, so snapshots do not change. | `the_database_error_is_compact_json` |
| SOR-4 | `axa-postgres-seaorm` | Migrations apply, revert the requested steps, and list what is pending. `truncate` empties tables, refusing an unsafe name, and a duplicate is a unique violation. `dangerously_recreate` rebuilds from the first migration, dropping what `Migrator::fresh` does: tables, the views on them, and enum types. | `migrations_apply_revert_and_list_what_is_pending`, `truncate_empties_tables_and_a_duplicate_is_a_unique_violation`, `dangerously_recreate_rebuilds_from_the_first_migration` |
| SOR-5 | `axa-postgres-seaorm` | `begin_with` gives a `DatabaseTransaction` with each setting as SQX-8 says, and refuses any name SQX-9 refuses, with `DbErr::Custom`, before beginning. `row_security` reports as SQX-10 says. | `settings_last_for_their_transaction_and_row_security_is_checked`, `only_custom_settings_can_be_set` |
| SOR-6 | `axa-postgres-seaorm` | The session settings, as SQX-12 says. | `every_connection_starts_with_the_session_settings`, `session_settings_become_connection_parameters`, `a_url_that_sets_them_already_is_kept_or_refused`, `a_parameter_name_is_compared_once_decoded` |
| SOR-7 | `axa-postgres-seaorm` | The stale plans of SQX-11, through `SeaORM`'s `DbErr`, with the same retiring on acquire. | `a_stale_plan_retires_the_connection_and_the_next_attempt_works`, `a_connection_is_retired_only_if_opened_by_the_last_stale_plan` |
| TOA-1 | `axa-postgres-toasty` | `connect` checks that the database answers, and fails on one that does not. | `connect_checks_the_database_answers` |
| TOA-2 | `axa-postgres-toasty` | Migrations apply once, and `pending` names the rest. A row read back in a shape it does not have, such as a table name that is not text or a migration id that is not a number, is an error, not skipped. | `migrations_apply_once_and_pending_names_the_rest`, `rows_of_the_wrong_shape_are_errors_and_not_skipped` |
| TOA-3 | `axa-postgres-toasty` | `truncate` empties tables and refuses an unsafe name, a duplicate is a unique violation, and `dangerously_recreate` drops every table, view, and enum type in `public` but those an extension owns, and rebuilds from the first migration. | `truncate_empties_tables_and_refuses_unsafe_names`, `a_duplicate_is_a_unique_violation`, `dangerously_recreate_rebuilds_from_the_first_migration`, `recreating_drops_views_and_types_and_keeps_what_an_extension_owns` |
| TOA-4 | `axa-postgres-toasty` | `begin_with` gives a Toasty `Transaction`, on one connection, with each setting as SQX-8 says, and refuses any name SQX-9 refuses before beginning. `row_security` reports as SQX-10 says. | `settings_last_for_their_transaction_and_row_security_is_checked`, `only_custom_settings_can_be_set` |
| TOA-5 | `axa-postgres-toasty` | The session settings, as SQX-12 says. | `every_connection_starts_with_the_session_settings`, `session_settings_become_connection_parameters`, `a_url_that_sets_them_already_is_kept_or_refused`, `a_parameter_name_is_compared_once_decoded` |
| TOA-6 | `axa-postgres-toasty` | `is_stale_plan` is SQLSTATE `0A000` with "cached plan must not change result type". A pool from `connect` records each one itself, retires the connection it happened on at once, and retires each other connection opened at or before then when it is next pinged or after its next operation, as Toasty's pool has no hook to retire one before handing it out. | `a_stale_plan_retires_the_connection_and_the_next_attempt_works`, `a_connection_is_retired_only_if_opened_by_the_last_stale_plan` |
| TOA-7 | `axa-postgres-toasty` | The pool's driver, which sets each connection up, hands Toasty's calls on to Toasty's own: its URL is the one it was given, and `push_schema` makes the models' tables. | `the_pool_hands_its_drivers_schema_and_url_on` |
| SES-1 | `axa-web-session` | `production` refuses a key under 64 bytes, rather than letting the session crate panic on it, and refuses two identical keys, compared as the keys used: only the first 64 bytes of each count. | `a_short_key_is_refused_not_a_panic`, `the_two_keys_must_differ`, `keys_that_differ_only_past_what_is_used_are_the_same_key` |
| SES-2 | `axa-web-session` | Production cookies are `Secure`, `HttpOnly`, `SameSite=Lax`, and signed. Only `development` is unsigned. | `a_production_cookie_is_secure_and_signed`, `a_development_cookie_is_neither_secure_nor_signed` |
| SES-3 | `axa-web-session` | A live session's identifier without its signature, or with a changed one, reads nothing. | `a_real_id_with_no_signature_reads_nothing`, `a_changed_signature_reads_nothing`, `an_unsigned_cookie_can_be_forged_in_development` |
| SES-4 | `axa-web-session` | A session survives between requests, `renew` changes its identifier and keeps its data, and `sign_out` ends it, with a request dropped part way before it or without. | `a_session_survives_between_requests`, `renew_changes_the_id_and_keeps_the_data`, `destroy_ends_the_session`, `a_dropped_request_does_not_stop_a_later_sign_out`, `a_sign_out_beside_dropped_and_running_requests_deletes_the_row` |
| SES-5 | `axa-web-session` | Keys are never printed. | `debug_output_hides_the_keys` |
| SES-6 | `axa-web-session` | A session is not tied to the client's IP, so a phone changing networks keeps it. | `a_session_survives_a_new_ip_address` |
| SES-7 | `axa-web-session` | An anonymous visitor keeps no cookie, as they are sent only a deletion, and has no stored data and no row, unless a service asks for every visitor to be stored. | `an_anonymous_visitor_keeps_no_cookie_and_nothing_is_stored`, `anonymous_visitors_add_no_rows`, `every_visitor_can_be_stored_when_a_service_asks` |
| SES-8 | `axa-web-session` | In Postgres, session data is encrypted at rest and survives a restart of the store. | `postgres_sessions_are_encrypted_and_survive_a_restart`, `a_production_row_shows_nothing_of_its_session` |
| SES-9 | `axa-web-session` | `sign_in` makes an identifier from before it worthless, keeps the session stored, and replaces the form token. | `sign_in_makes_an_identifier_from_before_it_worthless`, `sign_in_replaces_the_form_token` |
| SES-10 | `axa-web-session` | A form token is stable within a session, passes only for that session, and a session with none refuses every post. | `a_form_token_is_stable_and_only_it_passes`, `a_form_token_belongs_to_one_session`, `a_session_with_no_token_refuses_every_post`, `only_the_same_text_is_the_same` |
| SES-11 | `axa-web-session` | `layer` ends a session at `sign_in_lifetime` after `sign_in`, a week by default, however busy it has been, and the next request is an anonymous visitor's without generating throwaway fresh IDs. A sign-in time up to 30 seconds ahead of the clock is another replica's, and is accepted; one further ahead ends the session. Signing in again starts afresh. In opt-in mode, `layer` ensures anonymous requests cannot persist a session via unsigned `store` cookies (including percent-encoded names like `%73tore=true`, blocking unauthenticated session-store exhaustion), while preserving custom sessions persisted with `persist` (and existing development session cookies) across `Session::renew`. | `a_busy_session_ends_at_its_sign_in_lifetime`, `the_sign_in_lifetime_is_a_week_by_default`, `unsigned_store_cookie_cannot_force_session_persistence`, `custom_persisted_session_and_dev_cookie_survive_renew_without_leaking`, `a_sign_in_time_ahead_of_the_clock_is_allowed_for_skew_and_no_more`, `a_visitor_with_an_old_cookie_is_stored_only_when_every_visitor_is` |
| SES-12 | `axa-web-session` | A store makes its Postgres table unless `create_table(false)`, and then makes none. A table made from `postgres_table_sql` holds sessions as the store's own does. | `a_store_told_not_to_creates_no_table_and_works_in_one_made_from_the_sql` |
| SES-13 | `axa-web-session` | `cookie_name` names the cookie and `table_name` the table. A lifetime too long for `axum_session` is refused by `config` with `LifetimeTooLong`, not a panic. The sign-in deadline layer and its service show their lifetime and nothing of the service inside. | `the_cookie_and_table_take_their_names_from_the_options`, `a_lifetime_too_long_to_keep_is_refused_not_a_panic`, `the_deadline_and_its_service_show_the_lifetime_and_nothing_else` |
| SES-14 | `axa-web-session` | With a database, no session stays in memory between requests, nor the cookie that named it: one signed out or changed on one replica is signed out or changed on every one. A request still running when its session is signed out elsewhere does not write it back. `layer` shows no cookie and no session in its `Debug` text. | `signing_out_on_one_replica_signs_out_on_all`, `a_change_on_one_replica_is_seen_on_all`, `a_request_running_at_sign_out_does_not_bring_the_session_back`, `the_layer_shows_no_cookie_or_session`, `a_cookie_is_forgotten_when_the_last_request_that_sent_it_ends` |
| SES-15 | `axa-web-session` | A session whose row cannot be read is read once more, and if that fails is a `503` with `Retry-After`, its row and cookie left as they were, never replaced with an empty session. A sign-out whose row cannot be deleted is a `503` too. A row from before this rule is still read. | `a_session_that_cannot_be_read_is_kept`, `a_sign_out_the_database_refuses_says_so`, `a_row_with_no_mark_is_still_read` |
| PRB-1 | `axa-problem` | Responses follow RFC 9457 and use `application/problem+json`. | `defaults_follow_the_rfc`, `responses_use_the_problem_media_type` |
| PRB-2 | `axa-problem` | An extension cannot overwrite a standard member. | `reserved_names_cannot_be_overwritten_by_extensions` |
| PRM-1 | `axa-prometheus-metrics` | Metrics render in the text exposition format, with its media type. | `counters_render_in_the_exposition_format`, `the_response_uses_the_exposition_media_type` |
| PRM-2 | `axa-prometheus-metrics` | `RequestMetrics` records each request's duration by method, route template, and status, never by path. A request matching no route is `unmatched`, and a method outside the standard ones is `other`, so no client can add a label. A request with no answer here is recorded with the status `cancelled`, as when its client hung up or an outer timeout cut it off, or `panic`. | `requests_are_measured_by_route_template_not_path`, `registering_twice_in_one_registry_fails`, `each_standard_method_is_its_own_label`, `a_request_with_no_answer_is_counted_too` |
| PRM-3 | `axa-prometheus-metrics` | With the `tokio` feature, `runtime::TokioMetrics` reads the runtime at each scrape: workers, alive tasks, and global queue depth as gauges, and worker parks and busy seconds as counters. `task(name)` gives one monitor per `'static` name, so tasks of one name add up under one `task` label, and a second scrape reports the same totals rather than adding them again. | `the_runtime_is_read_at_each_scrape`, `tasks_of_one_name_add_up_under_one_label`, `registering_twice_in_one_registry_fails` |
| VER-1 | `axa-accepts-version-negotiation` | No header means the current version, and a bare major is an alias. | `no_header_means_the_current_version`, `a_bare_major_is_an_alias` |
| VER-2 | `axa-accepts-version-negotiation` | An unsupported version, or duplicate or non-ASCII `Accepts-version` header, on an `/api` path, as the client sent it, so under `Router::nest` too, is a `406` problem, with the `code` `unsupported_api_version` and the bounded `requested` and `supported` extension members. | `an_unsupported_version_is_a_406`, `duplicate_or_non_ascii_version_headers_are_refused`, `a_layer_inside_a_nested_router_sees_the_whole_path` |
| VER-4 | `axa-accepts-version-negotiation` | A service can state its own versions, and a current version it does not support is a mistake found at boot, as `CurrentNotSupported`, never a panic. | `a_service_can_serve_its_own_versions`, `a_current_version_that_is_not_supported_is_a_mistake` |
| VER-3 | `axa-accepts-version-negotiation` | Paths outside `/api` ignore the header. | `paths_outside_api_ignore_the_header` |
| VER-5 | `axa-accepts-version-negotiation` | Every answer on an `/api` path, the `406` too, names `accepts-version` in `Vary`, beside what is there already, unless that is `*` or already names it. | `a_versioned_answer_varies_on_the_version_asked_for` |
| RAT-1 | `axa-request-rate-limit` | A key gets exactly its limit in a window, and a refusal is not counted. | `the_limit_is_exact_and_a_refusal_is_not_counted` |
| RAT-2 | `axa-request-rate-limit` | A refusal is a `429` problem with `Retry-After`, rounded up, and every response counted carries the `RateLimit-*` headers. | `a_refusal_says_how_long_to_wait`, `the_wait_is_rounded_up_and_never_too_short` |
| RAT-3 | `axa-request-rate-limit` | The health probes are neither refused nor counted. | `the_probes_are_never_refused_or_counted` |
| RAT-4 | `axa-request-rate-limit` | The client is the address `axa` resolved, so a forged `X-Forwarded-For` buys no fresh limit, and clients behind a trusted proxy are counted apart. | `a_forged_header_does_not_buy_a_fresh_limit`, `a_header_from_an_untrusted_peer_is_ignored`, `clients_behind_one_proxy_get_a_limit_each` |
| RAT-5 | `axa-request-rate-limit` | An IPv6 client counts by its `/64`, and an IPv4 client counts the same in either form. | `one_ipv6_subscriber_counts_once`, `an_ipv4_client_counts_the_same_however_it_arrives` |
| RAT-6 | `axa-request-rate-limit` | Memory is bounded, at `MAX_KEYS` plus the keys with a limit of their own. Past `MAX_KEYS`, under the default `WhenFull::Share`, new keys share one limit, a held key keeps its own, and a full table is scanned at most once a window. | `a_full_table_shares_one_limit_and_never_grows`, `a_table_full_of_live_keys_is_not_scanned_for_each_new_key` |
| RAT-7 | `axa-request-rate-limit` | A key is held only as a keyed hash, and the first request after two windows drops it. | `a_key_is_held_only_as_a_hash`, `old_keys_are_dropped_within_two_windows` |
| RAT-8 | `axa-request-rate-limit` | `lock_out_failures` counts only `401`s, per client, and locks out only that client. | `failures_lock_a_client_out_and_only_that_client`, `success_never_counts_towards_a_lockout` |
| RAT-9 | `axa-request-rate-limit` | A refusal from inside the stack gets the standard headers. | `a_refusal_gets_the_standard_headers` |
| RAT-10 | `axa-request-rate-limit` | `by_key` counts by the key a service's function takes from the request. A request with no key is not counted and gets no `RateLimit-*` headers, and the probes are neither refused nor counted. | `a_keyed_limit_counts_by_the_key_it_takes`, `a_request_with_no_key_is_not_counted`, `keyed_probes_are_never_refused_or_counted` |
| RAT-11 | `axa-request-rate-limit` | With the table full, `WhenFull` decides for a key not held: `Share`, the default, `Allow`, or `Refuse`. `Verdict::overflowed` says so, a held key keeps its own limit, and the table never grows. | `a_full_table_shares_by_default_and_says_so`, `a_full_table_can_let_new_keys_through`, `a_full_table_can_refuse_new_keys` |
| RAT-12 | `axa-request-rate-limit` | `Verdict::first_refusal` is true once per key per window, and again in the next window. A peek never takes it, a lockout's refusal does, and keys that overflowed share one. A full table that refuses says so again in a new window. | `the_first_refusal_in_a_window_is_marked_once`, `a_window_that_ends_between_sweeps_clears_the_refusal`, `a_peek_never_takes_the_first_refusal`, `overflowed_keys_share_one_first_refusal`, `a_lockout_marks_its_first_refusal_and_carries_its_verdict`, `a_full_table_that_refuses_reports_its_first_refusal_again_each_window` |
| RAT-13 | `axa-request-rate-limit` | Every response from `by_client`, `by_key`, and `lock_out_failures` carries its `Verdict` as a response extension, refused or not. Where limiters are stacked, a refusal keeps the verdict and the headers of the one that refused. The crate drives no hook. | `every_response_carries_its_verdict`, `a_lockout_marks_its_first_refusal_and_carries_its_verdict`, `an_outer_limiter_leaves_an_inner_refusal_as_it_was`, `an_outer_shared_limiter_leaves_an_inner_refusal_as_it_was` |
| RAT-14 | `axa-request-rate-limit` | `set_limit_for` gives one key its own limit from its next request, with no restart, and `clear_limit_for` takes it back. Such a key is always held, at most `MAX_OVERRIDES` are, past that a new one is refused and none dropped, and each is held only as a keyed hash. A keyed limiter sets and clears them on the limiter beneath it. | `a_key_can_have_a_limit_of_its_own_with_no_restart`, `a_key_with_its_own_limit_is_held_when_the_table_is_full`, `too_many_own_limits_are_refused_and_none_is_dropped`, `an_own_limit_is_held_only_as_a_hash`, `a_keyed_limiter_sets_and_clears_own_limits_on_the_limiter_beneath` |
| RAT-15 | `axa-request-rate-limit` | Once per limiter, `by_client` warns when the first `SHARED_ALLOWANCE_SAMPLE` (100) requests it counts all came from one private or loopback address, saying `TRUSTED_PROXIES` must list a proxy. It does not warn for mixed or public clients, and the warning never holds the address. | `one_private_client_is_warned_about_once_and_never_named`, `a_loopback_client_is_warned_about_too`, `mixed_clients_are_not_warned_about`, `a_public_client_is_not_warned_about` |
| RAT-16 | `axa-request-rate-limit` | A limit keyed by `(tenant, class)` with `by_key` counts each tenant and class apart, from the same client: one tenant's burst leaves another tenant, and its own other class, their limits (TN-7). | `a_limit_per_tenant_and_class_keeps_tenants_and_classes_apart` |
| RAT-17 | `axa-request-rate-limit` | With `postgres` or `redis`, a `SharedLimiter` counts each request in one statement in a store every replica shares, so replicas on one store give a key one limit: an upsert on an `UNLOGGED` table on Postgres, on the database's clock, and an atomic `INCR` with `EXPIRE NX` on Redis. `Store::connect_redis` installs `aws_lc_rs` for TLS so `rediss://` URLs connect lazily. The first request past the limit in a window is its first refusal, and a new window counts afresh. On Postgres a statement that waited for its row counts in the window open when it got it, so it never resets a later one. | `postgres_replicas_share_one_limit_and_store_no_address`, `redis_replicas_share_one_limit_and_a_window_ends`, `redis_tls_store_installs_provider_for_rediss_urls`, `a_count_that_waited_for_its_row_does_not_reset_the_next_window` |
| RAT-18 | `axa-request-rate-limit` | The store holds a key only as an HMAC-SHA256 keyed by a secret of at least 32 bytes, never a client's address, with integers fed in fixed width and order, so every replica, from any Rust release or machine, counts a key under one hash. `Store::purge` deletes the counts of windows that have ended, each by its own limit's window, so a purge never resets a longer limit sharing the store. | `postgres_replicas_share_one_limit_and_store_no_address`, `a_purge_keeps_a_longer_limit_s_open_window`, `a_short_secret_or_a_bad_name_is_refused`, `a_key_is_counted_under_one_hash_on_every_build`, `every_integer_is_fed_in_fixed_width_little_endian_order` |
| RAT-19 | `axa-request-rate-limit` | The service chooses what a store outage does: `WhenDown::Allow` lets a request through uncounted and logs a warning, and `WhenDown::Refuse` answers `503`, code `rate_limit_unavailable`, with `Retry-After`. A store that has not answered within `COUNT_TIMEOUT`, one second, is down, whatever its client's own limits. | `the_service_chooses_what_a_store_outage_does`, `a_store_that_does_not_answer_holds_a_request_a_second` |
| OTL-1 | `axa-opentelemetry` | Export is off until an endpoint is set, and off leaves requests working with no header. | `export_is_off_until_an_endpoint_is_set`, `off_means_no_layers_no_header_and_the_request_still_works` |
| OTL-2 | `axa-opentelemetry` | A span and the request metric reach a real collector, with the service's name and version. | `a_request_reaches_the_collector_as_a_span_and_a_metric` |
| OTL-3 | `axa-opentelemetry` | Plain `http` is for loopback, unless a clear yes allows it. An invalid endpoint is refused, and an error never quotes the endpoint. | `plain_http_is_for_loopback`, `plain_http_to_another_host_is_refused`, `plain_http_to_another_host_can_be_allowed`, `anything_but_a_clear_yes_keeps_insecure_refused`, `a_bad_endpoint_is_refused`, `an_error_never_quotes_the_endpoint`, `start_refuses_cleartext_to_another_host` |
| OTL-4 | `axa-opentelemetry` | An `https` endpoint trusts the system's roots. | `an_https_endpoint_builds_with_roots_to_trust`, `an_https_endpoint_completes_a_handshake_with_a_root_the_system_trusts` |
| OTL-5 | `axa-opentelemetry` | A collector that is down never holds up a request. | `a_collector_that_is_down_stops_nothing` |
| OTL-6 | `axa-opentelemetry` | A metric's attributes are the method, status, and route template. Each of the nine standard methods is its own value, an unknown method is `_OTHER`, and a path's value never appears. The duration histogram's bounds are the HTTP semantic conventions', from 0.005 to 10 seconds. | `an_unknown_method_cannot_create_a_series`, `each_standard_method_is_its_own_attribute`, `a_request_reaches_the_collector_as_a_span_and_a_metric` |
| OTL-7 | `axa-opentelemetry` | The middleware adds to the request span `axa` opens, and puts its `traceparent` on the response. A server error marks the span. | `the_middleware_joins_the_request_span_axa_opens`, `a_server_error_marks_the_span` |
| OTL-9 | `axa-opentelemetry` | A panic and a cancelled request are counted, with `error.type` saying which. | `a_panic_and_a_cancelled_request_are_still_counted` |
| OTL-8 | `axa-opentelemetry` | `DIAGNOSTIC_DIRECTIVES` are valid filter directives. | `the_diagnostic_directives_are_valid` |
| AUD-1 | `axa-paseto-auth`, `axa-keycloak-auth` | A refused request writes one `auth_refused` line at `warn`, with status, action, and the client's address when known, inside the request's span. An allowed request writes none. | `a_refusal_leaves_one_audit_line_and_an_allowed_request_none` |
| AUD-2 | `axa-paseto-auth`, `axa-keycloak-auth` | The line never holds the token or email. A policy refusal names the subject's id and the reason. | `a_refusal_leaves_one_audit_line_and_an_allowed_request_none` |
| TRC-1 | `axa-tracing` | `Redacted` hides its value in `Display` and `Debug`, and so in a log line. | `redacted_hides_its_value_in_a_log_line` |
| TRC-2 | `axa-tracing` | `SlowSpans` reports a span at or past its threshold, inside that span so that it carries its fields, and tells busy time from idle time. A quick span is not reported. | `a_slow_span_is_reported_with_its_fields`, `a_quick_span_is_not_reported`, `busy_and_idle_time_are_told_apart` |
| TRC-3 | `axa-tracing` | `track` makes the request id readable anywhere the request runs, cleaned by `axa`'s rule, or minted when nothing usable remains. Outside a request there is none. | `a_handler_can_read_the_request_id`, `a_callers_id_is_cleaned_as_axa_cleans_it`, `an_id_is_minted_when_nothing_usable_remains`, `there_is_no_request_id_outside_a_request` |
| TRC-4 | `axa-tracing` | `propagate` adds the id to a call to a peer, and keeps a value already there. | `propagate_sends_the_id_and_keeps_one_already_set` |
| TRC-5 | `axa-tracing` | `spawn` keeps the request id and the span in the new task, and works outside a request. | `a_spawned_task_keeps_the_request_id`, `a_spawned_task_keeps_the_span`, `spawn_works_outside_a_request` |
| TRC-6 | `axa-tracing` | `Watch::watch` tells a future that blocked a runtime thread from one that only waited. | `a_blocking_future_is_reported`, `a_future_that_only_waits_is_slow_but_not_blocking`, `a_quick_future_is_not_reported` |
| TRC-7 | `axa-tracing` | A task that wakes late is reported with a snapshot of the runtime, and none of this needs `tokio_unstable`. An interval too large to wait for stops the monitor with an error logged. | `a_stalled_runtime_is_reported`, `a_snapshot_describes_the_runtime`, `an_interval_too_large_to_wait_for_stops_the_monitor_with_an_error` |
| TRC-8 | `axa-tracing` | `log_panics` logs where a panic happened, and never its text. | `a_panic_is_logged_without_its_text` |
| TST-1 | `axa-test` | `boot_test` hands back a service's failure to boot for tests. | `a_failed_boot_is_handed_back` |
| TST-2 | `axa-test` | A request test on a service that cannot boot fails, and its body never runs. | `a_request_test_on_a_service_that_cannot_boot_fails` |
| TST-3 | `axa-test` | `isolation::assert_hidden` sends each probe with another tenant's headers and fails, naming every wrong one, when a probe of a resource answers other than `404`, a `403` among them, or a list fails or shows the owner's text. `Probe::post`, `put`, and `patch` send their body as `application/json`, so a handler that reads JSON answers them as it would a client. | `routes_that_keep_tenants_apart_pass`, `a_403_tells_another_tenant_the_id_exists`, `a_list_that_shows_another_tenants_id_fails`, `the_owner_is_not_another_tenant`, `a_write_probe_sends_its_body_as_json`, `a_list_that_fails_is_a_fault_too` |
| TST-4 | `axa-test` | With the `paseto` feature, `paseto::TestKeys` signs PASETO tokens with the attributes a test names, with the subject and email a test names, which a verifier from the same keys accepts through `axa-paseto-auth`'s guard, and which a token from another key, for another audience, or past its expiry is not. | `a_test_token_reaches_the_handler_with_its_tenant`, `another_tenant_sees_nothing_of_acmes`, `tokens_the_guard_must_refuse_are_refused`, `a_test_token_carries_the_subject_and_email_it_is_given`, `test_keys_show_their_id_and_nothing_of_the_seed` |
| TST-5 | `axa-test` | With the `postgres-sqlx` feature, `postgres::TestDatabase::new` gives each call a database of its own, cloned from a template its migrator migrated once, under a name the migrations decide, so each sees none of the others' rows. Many starting at once build the template once. | `each_test_gets_a_migrated_database_of_its_own`, `many_tests_starting_together_share_one_template`, `a_template_name_follows_the_migrations` |
| TST-6 | `axa-test` | `close` drops the database and waits. A guard dropped without it, panicking or not, has its database dropped on a thread of its own, without blocking the test's runtime. `new` sweeps clones over two minutes old that no session is using. | `the_database_is_dropped_by_close_or_with_the_guard_even_on_a_panic`, `a_clone_name_says_when_it_was_made` |
| TST-7 | `axa-test` | A migration that fails leaves no template, finished or partial. A changed migration gets another template, and `drop_templates` drops every template but the one it keeps. | `a_failed_migration_leaves_no_template`, `changed_migrations_get_another_template_and_old_ones_can_be_dropped` |
| TST-8 | `axa-test` | `logs::capture` keeps, as JSON lines, what this thread logs at `DEBUG` and above until its `Logs` is dropped, a request through `TestServer` included. `assert_absent` fails a test whose logs hold a given text, naming the line and not repeating the text. `contains` and `assert_absent` find a text in the message, a field, or any span around the line, and whether it was logged with `%`, `?`, or as a value, whatever escapes that put in it. | `logs_are_captured_for_the_test_and_a_secret_can_be_checked_absent`, `a_request_through_the_test_server_is_captured`, `a_secret_in_the_logs_fails_the_test_without_repeating_it`, `capture_ends_when_the_logs_are_dropped`, `a_secret_is_found_however_it_was_logged` |
| TST-9 | `axa-test` | With the `mail` feature, `mail::outbox` finds the outbox of the memory `Mailer` a service keeps in its store, and fails a test whose mailer has none, or that has no mailer, rather than send real mail. `sent_to` picks a recipient's messages, ignoring the case of the address. | `the_outbox_of_the_services_memory_mailer_shows_what_it_sent`, `a_mailer_that_would_send_real_mail_fails_the_test`, `no_mailer_in_the_store_fails_the_test` |
| TST-10 | `axa-test` | With the `openapi` feature, `openapi::Conformance` passes a response only when its request's path matches a documented path, the one with the most literal segments winning, the operation documents its status, exactly, by range such as `2XX`, or as `default`, a body is sent only where one is documented, its content type is documented for that status, exactly or by wildcard, and a JSON body, `application/json` or `+json`, is valid against the schema there under JSON Schema 2020-12 with formats checked. Response `$ref`s and schema `$ref`s inside the document are followed, their percent-encoding undone, and nothing is fetched. A `$ref` that leads nowhere, loops, or has a bad escape cannot be read, and is a mismatch. Each mismatch is named, a schema's by where in the body it is. A document that is not OpenAPI 3.1 is refused. | `a_documented_answer_conforms`, `a_body_outside_its_schema_is_named_by_where_it_is_wrong`, `an_undocumented_status_path_method_or_type_does_not_conform`, `a_real_response_is_checked_by_its_request`, `a_real_response_that_does_not_conform_fails_the_test`, `an_openapi_3_0_document_is_refused`, `a_ref_is_decoded_and_one_that_leads_nowhere_or_in_a_loop_cannot_be_read` |
| TST-11 | `axa-test` | `boot_test_with` and `request_with` boot a service through `TestApp::boot_test_with` with the settings a test names and no others, so a test sets no process environment. A service that does not implement it is refused, rather than booted with settings other than the test's. `boot_test`, `boot_test_with`, `request`, and `request_with` install the TLS provider of SRV-18 first, even for a boot that fails. | `a_test_boots_with_the_settings_it_names_and_no_others`, `a_service_that_cannot_boot_from_settings_says_so_rather_than_ignore_them`, `booting_a_test_with_settings_installs_the_tls_provider_first`, `the_provider_is_installed_even_for_a_boot_that_fails_before_any_context` |
| TST-12 | `axa-test` | `own_process!()`, first in a test, runs the rest of it alone in a fresh process of the same binary, sync or async, and fails it unless that run passed exactly one test. A test named by no test fails. | `a_test_in_its_own_process_sets_state_read_once`, `another_in_its_own_process_sets_it_again`, `an_async_test_runs_in_its_own_process_too`, `a_name_that_matches_no_test_fails`, `a_test_is_named_below_its_crate_and_past_any_closure` |
| WHK-1 | `axa-webhooks` | `Signer` signs `{id}.{timestamp}.{body}` to Standard Webhooks, `v1,` and base64 for HMAC-SHA256 and `v1a,` for Ed25519, matching its published test vector, and lists one signature for each of its keys. It refuses an id that is not 1 to 256 bytes of visible ASCII, or that holds a `.`, which separates the parts of what is signed. | `it_matches_the_standard_webhooks_test_vector`, `while_a_key_rotates_either_key_verifies`, `an_id_that_is_not_visible_ascii_cannot_be_signed` |
| WHK-2 | `axa-webhooks` | `Verifier` accepts a delivery when any listed signature, of up to 16, is one of its keys' for that id, timestamp, and body, comparing an HMAC in constant time and an Ed25519 signature strictly, and refuses any change to them. A signature of an unknown version, or one that does not decode, is passed over, and one version's signature is never checked as another's. | `a_delivery_verifies_with_either_kind_of_key`, `any_change_to_what_was_signed_is_refused`, `an_unknown_version_or_undecodable_signature_is_passed_over` |
| WHK-3 | `axa-webhooks` | A timestamp further from now than the tolerance, five minutes by default, either way, is refused, and a missing or malformed header is refused before any signature is checked. | `a_timestamp_outside_the_window_is_refused_either_way`, `malformed_headers_are_refused_before_any_signature_is_checked` |
| WHK-4 | `axa-webhooks` | Keys parse from `whsec_`, `whsk_`, and `whpk_` only, at the lengths each has, a `whsk_` key's public half must match it, and no key's `Debug` text holds it. | `keys_parse_strictly_and_never_print` |
| WHK-5 | `axa-webhooks` | The `Verified` extractor runs the handler only for a verified delivery, with its body as signed, and otherwise answers a problem quoting nothing sent: `400` `webhook_headers_invalid`, `401` `webhook_signature_invalid`, `401` `webhook_timestamp_out_of_range`, or `413` `webhook_body_too_large`. | `the_extractor_runs_the_handler_only_for_a_verified_delivery`, `an_oversized_body_is_a_413_problem` |
| WHK-6 | `axa-webhooks` | A verifier with no key, from `Verifier::without_keys`, refuses every delivery, before reading any header, with `500` `webhook_verifier_missing`, as the fault is the service's. | `a_verifier_without_keys_refuses_every_delivery` |
| WHK-7 | `axa` | With the `webhooks` feature, `Verified` works with `AppContext` as the state, taking the `Verifier` from `shared_store`. With none there, or one with no key, it refuses every delivery as WHK-6 says and logs an error. | `verified_takes_its_verifier_from_the_shared_store_and_fails_closed` |

### 4.14 Databases

Eleven crates reach a database, one for each database and library, each behind the
feature of its own name: `<database>-<library>`, such as `postgres-sqlx` or
`mysql-diesel`. Each has the same shape, so a service moves from one library or database
to another by changing names, not structure.

| | sqlx | SeaORM | Diesel | Toasty |
|---|---|---|---|---|
| Postgres | `axa-postgres-sqlx` | `axa-postgres-seaorm` | `axa-postgres-diesel` | `axa-postgres-toasty` |
| MySQL | `axa-mysql-sqlx` | `axa-mysql-seaorm` | `axa-mysql-diesel` | `axa-mysql-toasty` |
| SQLite | `axa-sqlite-sqlx` | `axa-sqlite-seaorm` | `axa-sqlite-diesel` | none: Toasty's SQLite driver needs a newer `libsqlite3-sys` than sqlx allows, and Cargo links one |

| Item | sqlx | SeaORM | Diesel | Toasty |
|---|---|---|---|---|
| `Pool`, the handle a service holds | `PgPool`, `MySqlPool`, or `SqlitePool` | `DatabaseConnection` | a `deadpool` pool | `toasty::Db` |
| `Error` | `sqlx::Error` | `DbErr` | its own | `toasty::Error` |
| `PoolConfig::new(uri)`, its `Debug` text without the URL | yes | yes | yes | yes |
| `connect`, `ping` | yes | yes | yes | yes, with the models |
| `migrate`, `pending` | yes | yes, for a `Migrator` type | yes | yes, for a `MigrationSet` |
| `revert` | yes | yes | yes | no: Toasty migrations go forward only |
| `truncate`, `dangerously_recreate` | yes | yes | yes | yes |
| `is_unique_violation`, `quote_identifier` | yes | yes | yes | yes |

What each database cannot do in that shape is in its crate's documentation and section
4.21: MySQL has no `TRUNCATE ... CASCADE` and commits each DDL statement as it runs, so a
failed migration stays part applied, and SQLite has no network, so no TLS. A MySQL URL
asks for TLS with sqlx's `ssl-mode`, which every MySQL crate reads, and a SQLite URL is
`sqlite://path`, made only with `?mode=rwc`. With `sqlx` `0.9.1`, the SQLite crates require `libsqlite3-sys` `0.40`, retiring
`RUSTSEC-2026-0459`; `axa-sqlite-sqlx`, `axa-sqlite-seaorm`, and `axa-sqlite-diesel`
require `sqlx` `0.9.1+` / `libsqlite3-sys` `0.40` (`SLO-15`) and ship on crates.io
starting in `0.26.0`. `axa-sqlite-job-queue` requires `sqlx` `0.9.1+` from `0.3.2` and
documents the historical advisory note (SQJ-6).

| Id | Requirement | Test |
|---|---|---|
| DB-1 | `AppContext::db` is the `Pool` of the database feature that is on, and `()` with none. With more than one on, Postgres wins, then MySQL, then SQLite, and for each, sqlx, because it is not an ORM, then SeaORM, Diesel, and Toasty. `build.rs` names the winner as `cfg(axa_db = ...)`, and the libraries built as `cfg(has_sqlx)` and the like. | `cargo clippy --all-targets` with each database feature alone and with all of them, in CI |
| DB-2 | `db::connect` opens that `Pool` from `config::Database`, and each crate's `PoolConfig` is built from it with `From`. Toasty's also takes the models. | `cargo clippy --all-targets` with each database feature alone, in CI |
| DB-3 | `/_health/ready` asks `AppContext::db` as `database`, whichever it is. | `readiness_fails_when_the_database_does_not_answer`, `readiness_names_the_database` |
| DB-4 | A violated unique or foreign key constraint answers `409`, and a check or not-null one `422`, through each library on each database, and no database's own text reaches the client. | `a_violated_constraint_through_sqlx_is_the_callers_mistake`, `a_violated_constraint_through_sea_orm_is_the_callers_mistake`, `a_violated_constraint_through_diesel_is_the_callers_mistake`, `a_violated_constraint_through_toasty_is_the_callers_mistake`, `a_violated_constraint_through_mysql_sqlx_is_the_callers_mistake`, `a_violated_constraint_through_mysql_toasty_is_the_callers_mistake`, `a_violated_constraint_through_sqlite_sqlx_is_the_callers_mistake`, `a_violated_constraint_through_sqlite_seaorm_is_the_callers_mistake`, `a_violated_constraint_through_sqlite_diesel_is_the_callers_mistake` |
| DB-5 | `axa::model` and `axa::validation` are the same for every database, and come with any database feature. `ModelError` has a variant for each database's error, and `?` turns a Diesel query's error or a Diesel crate's own into its Diesel variant. `wrap`, `to_msg`, and `msg` keep the text they are given. | `model_errors_answer_as_problems`, `a_validation_failure_keeps_its_field_errors`, `each_constructor_keeps_the_text_it_was_given`, `a_diesel_query_error_is_the_diesel_variant`, `a_diesel_crates_own_error_is_the_diesel_variant_with_its_text` |
| DB-6 | Each crate's `pending` names the migrations not yet applied, and is empty once `migrate` has run. | `status_on_a_fresh_database_shows_nothing_applied`, `migrations_apply_revert_and_list_what_is_pending`, `migrations_apply_once_and_pending_names_the_rest` |
| DB-7 | A database that cannot serve for now answers `503` with the `code` `unavailable` and `Retry-After`, through each library on each database: a pool with no free connection, a connection lost, or a read-only, shutting-down, busy, or full server, read from Postgres's codes, MySQL's error numbers, and SQLite's result codes. It quotes none of the driver's text. Any other database failure is still a `500`. Diesel has no kind for a lost connection or a server shutting down, so these are read from the server's SQLSTATE where Diesel hands it on, or else from the driver's own fixed words. | `a_sqlx_pool_with_no_connection_is_unavailable`, `a_sea_orm_pool_with_no_connection_is_unavailable`, `a_read_only_diesel_database_is_unavailable`, `a_read_only_toasty_database_is_unavailable`, `a_read_only_database_is_unavailable_not_a_failure`, `mysql_read_only_and_lost_connections_are_unavailable`, `sqlite_busy_locked_read_only_and_full_are_unavailable`, `a_violated_constraint_through_mysql_sqlx_is_the_callers_mistake`, `a_violated_constraint_through_sqlite_sqlx_is_the_callers_mistake`, `a_connection_diesel_has_no_kind_for_losing_is_unavailable` |
| DB-8 | In production, `DB_URL` must demand TLS in its own database's spelling: Postgres's `sslmode` of `require`, `verify-ca`, or `verify-full`, or MySQL's `ssl-mode` of `REQUIRED`, `VERIFY_CA`, or `VERIFY_IDENTITY`, unless it stays on this machine or `DB_ALLOW_INSECURE` is set. A SQLite URL is a file on this machine. A database this does not know fails closed. With `DB_URL` unset, development uses a local database of the kind `AppContext::db` holds. | `production_asks_each_database_for_its_own_tls_setting`, `production_refuses_a_database_url_that_could_go_in_the_clear`, `the_local_database_is_the_database_the_context_holds_and_names_no_framework` |
| DB-9 | `axa::db::require_row_security`, with any Postgres database feature, fails in a production-like environment when row-level security does not hold (SQX-10), naming the role and the tables, and in development and test warns and goes on. | `production_refuses_what_row_level_security_cannot_hold_and_development_warns`, `the_row_security_problem_names_the_role_and_each_table` |
| DB-10 | With any Postgres library, a stale plan (SQX-11, SOR-7, DSL-8, TOA-6) is recorded when it becomes an `axa::Error` and answers `503` with `Retry-After` and code `unavailable`, as a retry succeeds. | `a_stale_plan_is_a_503_to_try_again`, `a_stale_plan_through_seaorm_is_a_503_to_try_again`, `a_stale_plan_through_diesel_is_a_503_to_try_again`, `a_stale_plan_through_toasty_is_a_503_to_try_again` |
| DB-11 | In each Postgres and MySQL crate, processes that call `migrate` or `revert` together take turns, under a lock that is the server's: an advisory lock in Postgres, and a named one for each database in MySQL. It is held on a connection of its own, which the pool or the server must have room for, and goes when that connection closes, so a process that dies holds up no other. | `services_booting_together_all_migrate` in each crate |

### 4.15 Conditional requests

`axa::conditional` follows RFC 9110. Comparing costs nothing, so it is in the standard
stack, and it changes an answer only where a handler set an `ETag` and the caller sent
`If-None-Match`. Hashing a body costs time and suits only some routes, so a route or
router opts in. Most routes that want a tag have a timestamp in the body and need a tag
of their own, and some services send `no-store` on every `/api` answer, which a hash
cannot help. It is a module and not a subcrate because `apply` calls it.

| Id | Requirement | Test |
|---|---|---|
| CND-1 | The standard stack answers `304` to a `GET` or `HEAD` holding the `ETag` of its answer, whoever set that tag. The comparison is weak, reads a list over any number of header lines with commas inside tags allowed, and `*` alone matches any success, tagged or not. | `a_caller_holding_the_tag_gets_a_304_with_no_body`, `a_caller_with_an_old_tag_or_none_gets_the_whole_answer`, `lists_and_weak_tags_compare_weakly`, `two_header_lines_read_as_one_list`, `a_star_matches_an_answer_with_no_tag`, `a_head_is_compared_like_a_get`, `weak_comparison_ignores_who_is_weak`, `a_list_is_read_with_commas_inside_tags_and_empty_members`, `a_list_can_run_over_several_header_lines`, `a_star_stands_for_anything_but_only_alone`, `bytes_outside_ascii_are_compared_as_bytes` |
| CND-2 | An `If-None-Match` that cannot be read holds nothing, so the caller gets the whole answer. | `what_is_not_a_tag_matches_nothing`, `lists_and_weak_tags_compare_weakly` |
| CND-3 | A `304` has no body and no header describing one, `content-length` included, and keeps every other header the answer had, so `etag`, `cache-control`, `vary`, `expires`, `content-location`, `set-cookie`, and a count header survive. | `a_304_keeps_what_the_200_said_and_nothing_about_a_body`, `a_304_is_sent_with_no_body_on_a_real_connection` |
| CND-4 | The comparison sits outside compression, so a `304` has the `vary` its `200` would have had, and inside everything else, so it gets the request id, security headers, and CORS headers. | `a_304_has_the_vary_compression_would_have_added`, `a_304_gets_everything_the_stack_adds` |
| CND-5 | Only a `2xx` to a `GET` or `HEAD` is compared. A write has done its work by then and is never touched. | `only_a_success_is_compared`, `a_write_is_never_answered_with_a_304` |
| CND-6 | A `304` is made from the answer the caller was about to get. Nothing is stored and nothing short-circuits, so a refused caller gets the refusal whatever they hold, wherever the auth layer sits, and a tag covers what this caller may see. | `a_caller_who_is_refused_gets_the_refusal_whatever_they_hold`, `a_tag_covers_what_this_caller_may_see` |
| CND-7 | The comparison reads the tag on the outgoing answer, so a layer inside it that removes the tag, as paging does on a partial page, means no `304`. | `a_layer_that_takes_the_tag_away_means_no_304` |
| CND-8 | `conditional::etag`, added to a router or a route, gives a `GET`'s `200` a weak tag from a hash of its body, the same on every replica. It covers what passes through it, so outside paging it covers the page. | `an_answer_gets_a_weak_tag_from_its_body_and_then_a_304`, `a_changed_body_has_a_new_tag`, `a_hash_covers_only_a_gets_200`, `one_route_can_opt_in_alone`, `a_hash_outside_paging_covers_the_page`, `a_digest_is_the_same_each_time_and_differs_by_content` |
| CND-9 | `conditional::etag` leaves alone an answer with an `ETag`, with `no-store`, with an empty body, or already encoded. A handler's own tag still works on a `no-store` answer. A `HEAD` gets no generated tag, as RFC 9110 allows. | `a_handlers_own_tag_is_left_alone`, `no_store_gets_no_generated_tag_and_a_handlers_tag_still_works`, `no_store_is_read_as_a_directive`, `an_empty_answer_gets_no_tag`, `an_already_encoded_answer_is_not_hashed`, `a_head_gets_no_generated_tag_and_keeps_its_length` |
| CND-10 | `conditional::etag` hashes plain bytes, inside compression, so the tag is weak and the same for every encoding, and a tag held from one encoding matches on another. A handler's strong tag is left alone when compressed. | `the_tag_is_the_same_whichever_encoding_is_asked_for`, `a_handlers_strong_tag_is_left_alone_when_its_answer_is_compressed` |
| CND-11 | `conditional::etag` reads only a body of exact known size, up to `MAX_BODY` (8 MB), which is nearly always in memory already. A stream and server-sent events pass through unread, and a larger body untagged. A body that fails while being read is the generic `500`. | `a_stream_is_never_buffered`, `server_sent_events_reach_the_caller_as_they_are_sent`, `a_body_at_the_limit_is_tagged_and_one_past_it_is_not`, `a_body_that_fails_is_a_generic_500` |
| CND-12 | A timestamp or request id in a body changes the hash each time, so a caller never matches and gets the whole answer, which gains nothing and harms nothing. A handler can leave it out with its own tag. | `a_timestamp_in_the_body_never_matches_and_does_no_harm`, `a_handler_can_leave_a_timestamp_out_of_its_tag` |
| CND-13 | `ETag` builds a weak or strong tag from text, refusing what a tag cannot hold, or from a value's JSON, where `ETag::weak_of` gives what `conditional::etag` gives the same JSON. | `a_tag_holds_only_what_a_tag_can_hold`, `weak_of_gives_the_tag_the_layer_gives_the_same_json` |
| CND-14 | `conditional::if_match` passes a write with the current tag or `*`, or with no `If-Match`. It compares strongly, so a weak tag on either side fails. Anything else, including what cannot be read, is a `412` problem with the `code` `precondition_failed`. | `a_write_with_the_current_tag_goes_through`, `a_stale_write_is_a_412_problem_and_writes_nothing`, `a_weak_current_tag_never_passes_if_match`, `strong_comparison_refuses_any_weak_tag` |
| CND-15 | `conditional::require_if_match` does the same, and a missing `If-Match` is a `428` problem with the `code` `precondition_required`. `conditional::if_match_holds` gives the answer alone, for a service with its own refusal. | `if_match_is_optional_unless_required`, `a_service_can_give_its_own_answer_to_a_stale_write` |
| CND-16 | With origins listed, CORS exposes `etag`, so a page can read a tag to send back. | `a_page_on_a_listed_origin_can_read_the_tag` |

`If-Modified-Since`, `If-Unmodified-Since`, `If-Range`, and `If-None-Match` on a write are
not handled: no service sends them or sets `Last-Modified`, and on a write it would need
checking before the work, in the handler.

### 4.16 Idempotency keys

`axa-idempotency-key` runs a write once per caller and `Idempotency-Key`. A retry gets the
first answer. It is one layer, and a service adds it after `into_router`, before its
guards, and before `axa::middleware::apply`, so that the layer sits inside compression
and inside whatever refuses a caller. [Where the layer goes](../help/idempotency-keys/index.md)
says why. The crate holds no trait for a service to implement: a closure given to
`Idempotency::new` names the caller, and a service calls `sweep`, `forget`, and
`forget_caller` when it chooses. Nothing runs by itself.

The table is `axa_idempotency`. The crate does not own a service's schema, so a service
runs `SETUP_STATEMENTS` in a migration, and `check` tells it at boot if that was missed.

A run that ends without an answer, by a crash, a hang-up, a panic, or a timeout, may
have done its work, so by default its claim holds the key for the key's whole `ttl`
(P-10). A service that would rather run the write again after a crash says so with
`rerun_abandoned_after`, which names what it allows.

The guarantee has one known gap: the answer is stored after the handler commits, in a
separate transaction, so a crash between the two leaves the key held and no answer to
replay. A retry is told to wait until the claim's lease ends, and with
`rerun_abandoned_after` it then runs the handler again. A handler that must not repeat
needs a unique constraint of its own.

The Postgres tests need `AXA_TEST_DB_URL`.

| Id | Requirement | Test |
|---|---|---|
| IDM-1 | A request with no key that `required` does not name, or a `GET`, `HEAD`, `OPTIONS`, or `TRACE`, runs as if the layer were not there, reaches no store, and leaves no row. | `with_no_key_nothing_is_kept_and_every_request_runs`, `a_method_that_changes_nothing_ignores_its_key`, `the_store_being_down_stops_the_request_before_it_runs` |
| IDM-2 | The same key and request after a finished `2xx` or `3xx` gets the first status, body, and the headers in `KEPT_HEADERS`, each as many times as it was sent, with `Idempotent-Replayed: true`, and runs nothing. A `set-cookie` is not kept. | `a_retry_gets_the_first_answer_and_runs_nothing`, `a_redirect_is_kept_as_the_write_it_answers`, `an_empty_answer_replays_as_an_empty_answer`, `a_replay_hands_out_no_cookie`, `only_the_listed_headers_are_kept`, `a_replay_is_the_first_answer_and_says_so`, `an_empty_answer_has_a_known_size_and_is_kept`, `a_header_sent_twice_is_kept_and_replayed_twice` |
| IDM-3 | The same key with a different method, path, query, or body is a `422` with the `code` `idempotency_key_reused`, whether the first finished or not, and runs nothing. The path is the one the client sent, under `Router::nest` too. The request is compared by a SHA-256 hash that also marks where each part ends. | `the_same_key_on_a_different_request_is_refused`, `a_duplicate_while_the_first_runs_is_told_to_wait`, `the_fingerprint_sees_every_part_and_where_each_ends`, `what_a_key_holds_decides_the_answer`, `under_a_nested_router_the_whole_path_tells_two_requests_apart` |
| IDM-4 | Of any number of requests with one key, on any number of replicas, exactly one runs. A duplicate while it runs is a `409` with the `code` `idempotency_in_progress`, and its `Retry-After` is the seconds the first has run so far, rounded up, at least 1 and at most the seconds left on its lease. | `of_many_requests_at_once_on_two_replicas_exactly_one_runs`, `a_duplicate_while_the_first_runs_is_told_to_wait`, `a_duplicate_of_a_long_run_is_told_to_wait_longer_and_never_past_its_lease`, `a_duplicate_waits_as_long_as_the_first_has_run_and_no_longer_than_its_lease`, `obeying_the_wait_asks_about_a_lost_run_a_handful_of_times_a_day` |
| IDM-5 | A key belongs to one caller. Two callers with one key run separately, and neither can read the other's answer. | `one_key_is_two_keys_for_two_callers` |
| IDM-6 | A keyed request with no caller, or an empty one, is a `401` with the `code` `idempotency_no_caller`, runs nothing, and leaves no row. | `with_no_caller_a_keyed_request_is_refused_and_does_not_run` |
| IDM-7 | Mounted as stated, a guard refuses a caller before a replay can answer it. | `a_guard_outside_the_layer_refuses_before_a_replay_can_answer` |
| IDM-8 | A `4xx` or `5xx` frees the key, so a retry under it runs, and a refusal from the standard stack does too. | `a_failure_releases_the_key_so_a_retry_runs`, `a_failure_is_released_and_a_success_or_redirect_is_kept`, `the_service_body_limit_still_applies_and_its_refusal_frees_the_key` |
| IDM-9 | Where a service chose a lease with `rerun_abandoned_after`, a claim whose run stopped reporting in, by a crash, a hang-up, a panic, or the stack's timeout, can be taken over by the same request once that lease ends, and by exactly one such request. | `a_claim_abandoned_by_a_crash_is_taken_over_by_the_same_request`, `of_many_retries_of_an_abandoned_claim_exactly_one_takes_it`, `a_cancelled_run_stops_reporting_in_and_its_key_comes_free`, `a_panic_is_answered_and_its_key_comes_free_after_the_lease`, `a_request_the_stack_cuts_off_frees_its_key_after_the_lease` |
| IDM-10 | A different request cannot take over an abandoned claim, as the lost run may have done its work. | `a_different_request_cannot_take_over_an_abandoned_claim` |
| IDM-11 | A run reports in every third of its lease through response-body collection and store settlement, so that it can run and stream for as long as it needs without being taken for lost. The lease is the `ttl` unless a service chose a shorter one. | `a_run_that_reports_in_outlives_its_lease`, `a_slow_response_body_keeps_its_lease_until_settled` |
| IDM-12 | A run that lost its claim cannot overwrite the answer of the run that took over. | `a_run_that_lost_its_claim_cannot_overwrite_the_next_runs_answer` |
| IDM-13 | Mounted as stated, the plain body is stored, and each replay is compressed or not as its caller asked. | `inside_compression_the_plain_body_is_stored_and_each_caller_gets_what_it_asked_for` |
| IDM-14 | An answer with a `content-encoding` is never stored, wherever the layer sits. The caller gets it, and a retry is a `409` with the `code` `idempotency_answer_not_kept`. | `outside_compression_a_compressed_answer_is_never_stored_or_replayed`, `an_answer_a_handler_compressed_is_sent_and_not_kept`, `what_cannot_be_replayed_is_not_kept` |
| IDM-15 | An answer of unknown size is a stream, and one over `max_response_bytes`, 1 MiB by default, is too large. Either is passed on without being read, nothing of it is stored, and a retry is the `409` of IDM-14, because the write ran. An answer that fails while it is read to be kept is a `500`, code `internal_server_error`, nothing of it is stored, and a retry is that `409` too. | `a_stream_is_passed_on_and_not_kept`, `an_answer_over_the_limit_is_sent_and_not_kept`, `what_cannot_be_replayed_is_not_kept`, `an_answer_that_breaks_while_kept_is_a_500_and_is_not_repeated` |
| IDM-16 | A keyed request over `max_request_bytes`, 1 MiB by default, is a `413` with the `code` `idempotency_body_too_large`, and runs nothing. One whose body cannot be read is a `400` with the `code` `idempotency_body_unreadable`. The limit does not apply to a request with no key. | `a_body_over_the_limit_is_refused_before_it_runs` |
| IDM-17 | A key must be one header value of 1 to 255 visible ASCII characters. Anything else is a `400` with the `code` `idempotency_key_invalid`, and runs nothing. A key is never trimmed or cut. | `a_key_that_is_not_one_clean_value_is_refused`, `a_key_is_one_value_of_visible_ascii_within_the_limit`, `a_key_is_never_cut_so_two_keys_cannot_become_one` |
| IDM-18 | A store that cannot be reached is a `503` with the `code` `idempotency_unavailable` and no `detail`, and the request does not run. | `the_store_being_down_stops_the_request_before_it_runs` |
| IDM-19 | A store that fails after the work still gives the caller its answer, and logs an error. The claim is then left to its lease, as in IDM-31. | `the_store_failing_after_the_work_still_answers_the_caller` |
| IDM-20 | A key lives for `ttl`, 24 hours by default, from when its run finished. Past that an answer is never replayed, swept or not, and any request may use the key. | `an_expired_answer_is_not_replayed_and_the_key_runs_afresh`, `an_expired_answer_is_never_replayed` |
| IDM-21 | `sweep` deletes what has expired, and leaves a live key and a run still reporting in. | `a_sweep_deletes_what_has_expired_and_nothing_else` |
| IDM-22 | `forget` frees one finished key of one caller, for a job that failed after its `202`, and leaves a run in progress alone. | `forget_lets_a_retry_run_once_a_job_has_failed`, `forget_leaves_a_run_in_progress_alone` |
| IDM-23 | `forget_caller` deletes all that is held for one caller and nothing else. | `erasing_a_caller_deletes_what_is_held_for_them_and_for_nobody_else` |
| IDM-24 | Of a request, a row holds the caller, the key, and a hash. Its path, query, and body are not stored. | `the_row_holds_no_request_and_a_copy_of_the_answer` |
| IDM-25 | No log line or `Debug` text holds a key, a caller, or a body. | `a_log_line_holds_no_key_caller_or_body`, `the_debug_text_holds_only_settings` |
| IDM-26 | Every refusal is a problem with its `code`, and with the standard stack it gets the standard headers. | `a_refusal_gets_the_standard_headers`, `a_duplicate_while_the_first_runs_is_told_to_wait` |
| IDM-27 | `SETUP_STATEMENTS` alone make a working table, and each is safe to repeat. `setup` runs them under an advisory lock, so services booting together all succeed. `check` fails when the table is missing. | `the_setup_statements_alone_make_a_working_table`, `services_booting_together_all_set_up`, `check_finds_a_missing_table` |
| IDM-28 | `only` narrows what is covered, and cannot widen it to a method that changes nothing. | `only_narrows_what_is_covered_and_cannot_widen_it` |
| IDM-29 | A row that cannot be read as an answer is not guessed at. It is the `503` of IDM-18, and the request does not run. | `a_row_that_cannot_be_read_is_not_guessed_at` |
| IDM-30 | `required` refuses a covered request with no key with a `400` and the `code` `idempotency_key_required`, runs nothing, and leaves no row. A key stays optional by default, and `required` cannot widen what is covered. | `a_required_key_refuses_a_request_without_one`, `a_required_key_cannot_widen_what_is_covered` |
| IDM-31 | By default a claim's lease is the key's `ttl`, so a run that stopped reporting in holds its key for a whole `ttl` from when it last did, and the write never runs twice under one key. Until then a retry is the `409` of IDM-4. After it the key is free, as an expired key is. | `the_lease_is_the_ttl_unless_a_shorter_one_is_chosen`, `by_default_a_lost_run_holds_its_key_for_the_whole_ttl`, `by_default_a_panic_holds_its_key_and_a_retry_is_told_to_wait` |
| IDM-32 | A shorter lease is only ever passed, as `rerun_abandoned_after`. One under 60 ms, which the heartbeat cannot keep, or longer than the `ttl`, is refused at boot with a `ConfigError`, in whichever order the two are set, and so is a `ttl` under 60 ms or past Postgres's interval bound (`i32::MAX` seconds). | `a_lease_longer_than_the_ttl_is_refused`, `a_ttl_shorter_than_its_lease_is_refused`, `a_lease_the_heartbeat_cannot_keep_is_refused`, `a_ttl_the_heartbeat_cannot_keep_is_refused` |

### 4.17 Outbox

`axa-transactional-outbox` keeps each event as a record, written in the caller's transaction, and a
relay decides whether it may go, publishes it, and records what happened. A decision, a
publisher, and a record are closures passed to `Outbox::run`, or a service runs its own
loop on `claim` and `delivered`, so there is no trait to implement and no broker client
here. Delivery is at least once: a consumer must dedupe on `event_id`, which
`inbox::seen` does.

`axa_outbox_events`, `axa_outbox_attempts`, `axa_outbox_payloads`, and `axa_inbox` are
records (P-7), and are only ever inserted into. `axa_outbox_owed`, which the database
derives from the attempts, and `axa_outbox_leases`, where a relay reports in, are working
state, and change only as OBX-39 allows. An event's state is its latest attempt: `claimed`, `delivered`,
`refused`, `rejected`, `failed`, `lost`, `abandoned`, `returned`, `released`, `erased`,
or `imported`.

These tests need `AXA_TEST_DB_URL`, except where the name is in `src/`.

| Id | Requirement | Test |
|---|---|---|
| OBX-1 | An event commits or rolls back with the caller's transaction, through sqlx or SeaORM. Writing takes a transaction and not a pool, so that the type refuses the mistake. A repeated `event_id` fails the write. | `an_event_rolls_back_with_its_transaction`, `an_event_commits_with_its_transaction`, `a_seaorm_transaction_carries_an_event_too`, `a_repeated_event_id_fails_the_write`, `each_event_gets_its_own_id` |
| OBX-2 | A crash after the commit loses nothing, and neither does a relay killed mid-batch. | `an_event_committed_before_a_crash_is_still_published`, `a_relay_killed_mid_batch_loses_nothing` |
| OBX-3 | An event is `delivered` only after its publisher answers `Ok`. An event caught between the broker and the ack is published again, and that is the one duplicate a crash leaves. | `a_failed_publish_is_not_delivered`, `a_relay_killed_mid_batch_loses_nothing` |
| OBX-4 | Each event is claimed by one relay at a time, using `FOR UPDATE SKIP LOCKED`, so several relays publish each event once in the normal case. | `several_relays_publish_each_event_once`, `two_claims_at_once_share_nothing` |
| OBX-5 | A lost claim is found from its attempts: a `claimed` attempt with no later one, whose lease has not been heard from for `stale_minutes`. Recovery appends a `lost` attempt, charged, or `abandoned` with no attempts left, and edits no record. Every `claim` does this first. A relay reports in every `heartbeat_interval`, across a whole batch, so a live one is not taken for lost. A claim whose decisions took longer than a `heartbeat_interval` reports in once more when it is made, as its lease is dated from when its transaction began. | `a_claim_not_heard_from_comes_back`, `an_event_that_keeps_killing_relays_is_abandoned`, `a_slow_publish_that_reports_in_is_not_taken_for_lost`, `a_sub_millisecond_heartbeat_interval_connects_and_reports_in`, `a_batch_of_quick_publishes_reports_in_too`, `a_claim_after_slow_decisions_is_dated_from_when_it_was_made` |
| OBX-6 | A relay given up on cannot change an event's later state by failing or returning it. | `a_late_failure_changes_nothing`, `a_late_return_changes_nothing` |
| OBX-7 | An event the broker refuses holds up no other key. After `max_attempts` it is `failed`, keeping its payload, and frees its key. Putting it back is `release(tx, event_id, by, reason)`, a `released` attempt naming who and why. A refusal by the service's decision is `refused`, and nothing puts it back (OBX-25). | `a_poison_event_does_not_hold_up_other_keys`, `an_event_out_of_attempts_is_kept_and_frees_its_key`, `a_failed_event_can_be_released_by_a_named_person` |
| OBX-8 | Events with one topic and key go out in `id` order, across relays, through retries and recovery. A retry or a hold holds back only its own key. A key's order assumes each transaction changes the same row before writing, and does not hold across an event that ended as `failed`. | `a_key_goes_out_in_order_across_relays`, `one_topic_and_key_is_one_line`, `a_retry_holds_back_only_its_own_key`, `a_recovered_event_goes_before_those_behind_it` |
| OBX-9 | A publisher that says the broker is unavailable charges no event. The round stops, the rest of the batch goes back, and the relay waits twice as long each time, up to a minute. The events go out once the broker is back. The event being tried waits `retry_backoff`, so the next round tries another, and a refusal called an outage holds up only its own key. | `an_outage_charges_nothing_and_stops_the_round`, `the_events_go_out_once_the_broker_is_back`, `a_refusal_called_an_outage_holds_up_only_its_key`, `an_outage_waits_longer_each_time_up_to_a_minute` |
| OBX-10 | A rejected event waits `retry_backoff`, doubling each time up to an hour. What is kept is a reason, a code (OBX-32). Free error text is never stored. | `a_retry_waits_for_its_backoff`, `each_retry_waits_twice_as_long_up_to_a_limit`, `a_long_reason_is_kept_as_a_code` |
| OBX-11 | A publisher that panics (synchronously before returning a future or asynchronously inside it) has rejected that event, and the loop carries on. | `a_publisher_that_panics_fails_that_event_and_the_loop_carries_on`, `a_synchronous_publisher_panic_fails_that_event_and_the_loop_carries_on` |
| OBX-12 | A publish past `publish_timeout` is charged an attempt and stops the round as an outage does, as a hang can be either; a stalled heartbeat never blocks the publish deadline. | `a_publish_past_its_limit_is_charged_and_stops_the_round`, `a_stalled_heartbeat_does_not_block_publish_timeout` |
| OBX-13 | Removed in 0.2.0. Nothing is swept (OBX-30). | `nothing_is_swept` |
| OBX-14 | A log line holds no payload, key, reason, or publisher's error text, and the `Debug` text of `Event`, `Claimed`, and `Attempt` leaves out the payload and the key. An `Outbox`'s names its relay and options, and nothing of its pool. | `no_log_line_holds_a_payload_a_key_or_a_failure_text`, `debug_text_leaves_out_the_payload_and_the_key`, `a_missing_trigger_stops_the_relay` |
| OBX-15 | Relays booting together all connect, and `Outbox::connect_existing` changes no schema. A migration runs `SETUP_STATEMENTS`. | `relays_booting_together_all_connect`, `connecting_to_existing_tables_changes_no_schema` |
| OBX-16 | Events already delivered do not slow a claim or `stats`: a claim reads only what is owed, and `stats` only that and the last hour of outcomes. | `what_is_owed_is_found_without_reading_delivered_events` |
| OBX-17 | On shutdown a publish in progress finishes and the rest of the batch goes back, charged nothing. A relay started beside `server::run` and stopped after it survives a real `SIGTERM`, and the process exits with success. A relay whose sender is gone stops rather than spins, and one whose database fails keeps trying and still stops. A relay notices a gone sender wherever it checks for shutdown, before each event of a batch as well as between rounds, so with a backlog it finishes the publish in progress, gives the rest back charged nothing, and claims no more. Giving back or reporting in for no events touches nothing. | `a_publish_in_progress_finishes_and_the_rest_go_back`, `a_relay_with_a_backlog_stops_when_its_sender_goes`, `a_relay_whose_database_fails_keeps_trying_and_still_stops`, `giving_back_or_reporting_for_no_events_touches_nothing`, `sigterm_lets_a_publish_in_progress_finish_beside_a_server`, `a_relay_stops_while_waiting_for_work`, `a_relay_nobody_can_stop_stops` |
| OBX-18 | `Outbox::stats` says what is owed, held, and failed, and how long the oldest of each has waited (OBX-24). | `stats_count_every_outcome` |
| OBX-19 | A service can do all of this from its own loop, with `claim`, `publishing`, `delivered`, `failed`, `refused`, `returned`, and `heartbeat`. Each outcome takes the caller's transaction (OBX-28). | `a_service_can_drive_the_outbox_from_its_own_loop` |
| OBX-20 | Options that cannot work are refused before connecting. | `options_that_cannot_work_are_refused`, `refused_options_stop_a_connect_before_it_reaches_the_network`, `the_default_options_are_valid` |
| OBX-21 | The crate depends on no broker client. | `this_crate_depends_on_no_broker_client` |
| OBX-22 | `connect_existing` refuses to start unless every table, its indexes, the fingerprint function in both its forms, with a tenant and without, and every trigger are present, the guards of OBX-39 included, with the refusing triggers set to fire always. `connect` creates all of them. There is no option to run without the triggers. | `a_missing_trigger_stops_the_relay`, `connect_makes_the_triggers` |
| OBX-23 | Events and attempts are only ever inserted. `UPDATE`, `DELETE`, and `TRUNCATE` on either, and on payloads, are refused by the database, whoever sends them and with `session_replication_role` set to `replica`, apart from the one erasure (OBX-30). | `the_tables_refuse_every_change` |
| OBX-24 | An event's state is read from its latest attempt, and never stored on the event. `stats` counts `pending`, `claimed`, `held`, and `failed`, of which `tampered`, and `delivered` and `refused` in the last hour, with the age of the oldest pending, held, and failed. | `state_is_read_from_the_attempts`, `stats_count_every_outcome` |
| OBX-25 | `Refuse(reason)` is final. The event is never claimed again, `release` refuses it, and it frees its key as `delivered` does. | `a_refusal_is_final`, `a_refusal_cannot_be_released`, `a_refusal_frees_its_key` |
| OBX-26 | `Hold` writes no attempt, charges nothing, does not grow the backoff, and leaves the event to be decided again after `hold_interval`, for as long as the hold lasts. A held event holds back its own key, and no other. A hold has no limit and changes no state: `stats` gives the count and the age of the longest hold. | `a_hold_charges_nothing`, `a_hold_lasts_as_long_as_it_is_given`, `a_hold_holds_back_only_its_key` |
| OBX-27 | `Outbox::run` takes a decision closure, run before the publisher in the claim's transaction, answering `Deliver`, `Refuse(reason)`, or `Hold`. It is required. A service with no rule passes `decide::deliver_all`, which says so in its own code. A refused event never reaches the publisher. A decision that fails leaves its event as it was, to be decided again after `hold_interval`. | `a_refused_event_never_reaches_the_publisher`, `a_failed_decision_leaves_the_event_as_it_was`, and the `compile_fail` example on `Outbox::run` |
| OBX-28 | `Outbox::run` takes a record closure, run after each outcome is written, in that outcome's transaction, before it commits. It is required. A service with nothing to audit passes `record::nothing`. If it fails, the outcome rolls back, the event stays claimed to be recovered, and the rest of the batch goes back. Every outcome method of a service's own loop takes the caller's transaction, and there is no form that takes a pool. | `an_outcome_and_its_audit_commit_together`, `a_failed_record_rolls_back_the_outcome` |
| OBX-29 | Every attempt names its relay and its claim, and an outcome must match the claim it ends, never an event's id alone. A relay given up on still cannot write a later outcome over the relay that took over (OBX-6). Its late success is kept as an attempt of its own, so a duplicate delivery is on record, not merged into another. | `each_attempt_names_its_relay_and_claim`, `a_late_success_is_kept_as_its_own_attempt`, `an_outcome_must_match_its_claim` |
| OBX-30 | Nothing is swept, and there is no `retention_days`. A payload lives in `axa_outbox_payloads`, and one that must go is erased with `erase(tx, event_id, by, reason)`: it appends an `erased` attempt, then sets the payload to null in the caller's transaction. The trigger allows that one change, and only once the event has an `erased` attempt, which a temporary table named `axa_outbox_attempts` cannot stand in for. An erased event is no longer owed, so it is never claimed, checked, or published. Its fingerprint stays, and is never read again. An event being published is not erased (OBX-42). | `nothing_is_swept`, `an_erasure_blanks_only_the_payload_and_is_kept`, `nothing_else_can_blank_a_payload`, `an_erased_event_is_not_published_and_is_not_tampered`, `a_temporary_table_cannot_stand_in_for_the_attempts` |
| OBX-31 | A fingerprint, SHA-256 over the event's id, topic, kind, key, and stored payload, is made by the database at write and checked before the decision. An event that no longer matches is `failed: tampered`, never published, and counted in `stats`. When the service's record of that failure itself fails, the event waits as after a failed decision. | `a_changed_row_is_never_published`, `a_changed_row_whose_record_fails_waits_and_is_not_published`, `a_sealed_payload_moved_to_another_event_is_tampered` |
| OBX-32 | A reason is at most 200 characters with no line breaks, because it is a code and not content. A longer one is kept as `reason_too_long`, and one with a line break as `reason_not_a_code`, logged without its text. The table refuses either. `release` and `erase` refuse a `by` or `reason` that is not a code. | `a_reason_is_a_short_code`, `a_long_reason_is_kept_as_a_code`, `a_failed_event_can_be_released_by_a_named_person` |
| OBX-33 | A payload over `max_payload_bytes`, 64 KiB by default, is refused at write, so the caller's transaction fails rather than storing a large copy of personal data. | `a_large_payload_fails_the_write`, `a_large_payload_or_a_denied_field_is_refused_before_any_write`, `a_refusal_says_what_it_refused`, `an_outcome_displays_as_its_name` |
| OBX-34 | With the `encryption` feature, a `Writer` given `Keys` seals each payload with XChaCha20-Poly1305 and a random nonce, and stores only the sealed form. The key comes from the service, is at least 32 bytes, its `Debug` text leaves it out, and its key material is wiped from memory when it is dropped. A sealed payload names its key's id, so older keys still open it, and is bound to its event's id, so it does not open on another. A relay without the key leaves a sealed event as it was, charging and writing nothing. A claim reads at most eight batch-sized pages of such events; `Outbox::run` yields and continues past page 8 without stall backoff, and starts from the oldest again once a claim stops short of that (or after `Outbox::opening`), so they cannot keep a later event from being published. | `a_sealed_payload_is_stored_encrypted_and_published_plain`, `a_relay_without_the_key_leaves_sealed_events_alone`, `pages_of_unopened_events_do_not_stall_later_ones`, `a_relay_without_the_key_reaches_page_nine_via_run`, `a_sealed_payload_moved_to_another_event_is_tampered`, `a_sealed_payload_opens_only_for_its_event_and_with_its_key`, `an_older_key_still_opens_what_it_sealed`, `each_seal_has_its_own_nonce`, `a_short_secret_is_refused`, `debug_text_leaves_out_the_key`, `a_blob_too_short_or_of_a_newer_format_has_no_key` |
| OBX-35 | `WriteOptions::deny` names fields, empty by default, and a write refuses a payload with any of them as an object key at any depth, so the caller's transaction fails. | `a_denied_field_fails_the_write`, `a_denied_field_is_found_at_any_depth` |
| OBX-36 | `inbox::seen(tx, event_id)` notes an event in the consumer's transaction and says whether it was noted before, so a consumer applies each event once. A note rolled back is not seen. `axa_inbox` is a record, and refuses every change. | `the_inbox_says_what_was_seen`, `a_rolled_back_note_is_not_seen`, `the_inbox_refuses_every_change` |
| OBX-37 | A topic given `Order::None` in `topic_order` has no order per key, so one stuck event holds back nothing. Every other topic keeps OBX-8. | `a_topic_with_no_order_is_not_held_back`, `the_unordered_topics_are_those_given_none` |
| OBX-38 | `IMPORT_STATEMENTS` copy each 0.1.0 `axa_outbox` row into the record with a fingerprint and one attempt for its state, keeping its order, its payload, and its count of attempts, and none of its error text. They are safe to run twice, and leave `axa_outbox` as it was. | `the_old_table_imports_with_its_states` |
| OBX-39 | `axa_outbox_owed` changes only as the record does. Its guard, set to fire always, refuses `INSERT`, `DELETE`, and `TRUNCATE` except from within a trigger, as the record's own are, and an `UPDATE` from outside one unless it changes only a hold, `held_since` and `recheck_at`, to no later than a day ahead, or marks a claimed event as being sent (OBX-42), so a hold set by hand delays an event by at most a day and shows in `stats`. `hold_interval` is at most a day. `axa_outbox_leases` refuses a lease heard from in the future, or moved to another claim or relay. A lease changed otherwise, or deleted, can at worst bring its claim's recovery early, which is a `lost` or `abandoned` attempt on record. One kept fresh by hand keeps a claim alive as its relay would, and the event shows in `stats` as claimed, with a rising `oldest`. `REBUILD_OWED_STATEMENTS` make `axa_outbox_owed` again from the record, without its holds. `axa_outbox_owe` and `axa_outbox_follow` run `SECURITY DEFINER SET search_path = pg_catalog`, target `TG_TABLE_SCHEMA.axa_outbox_owed` via `pg_catalog.format` so non-`public` schemas work without caller `search_path` lookup, reject `pg_temp%` schemas, and verify `TG_TABLE_NAME` against `axa_outbox_events` and `axa_outbox_attempts`. | `the_owed_table_changes_only_with_the_record`, `a_changed_lease_can_only_bring_a_recovery_which_is_recorded`, `rebuilding_owed_restores_it_from_the_record`, `connect_makes_the_triggers`, `a_missing_trigger_stops_the_relay`, `options_that_cannot_work_are_refused`, `outbox_works_in_a_named_schema` |
| OBX-40 | `axa-transactional-outbox` | An event written with `Event::for_tenant` keeps its tenant, checked as a tenant id by the writer and by the table, and a claim hands it to the relay in `Claimed::tenant`. Events keep their order per tenant, topic, and key, so one tenant's event never holds back another tenant's on the same key. A tenant that is not a tenant id is refused with `Refused::NotATenant` (TN-10). | `a_tenant_goes_with_its_event_and_keeps_a_line_of_its_own` |
| OBX-41 | `axa-transactional-outbox` | The fingerprint covers the tenant, so an event whose tenant was changed is `failed` as `tampered`, and an event with no tenant keeps the fingerprint it had before tenants. | `a_changed_tenant_is_tampered_and_an_event_with_none_keeps_its_fingerprint` |
| OBX-42 | `axa-transactional-outbox` | Before it publishes an event, a relay commits that publishing has started, `sending_since` on its `axa_outbox_owed` row, and publishes only if the event is still claimed by that claim and not erased. `Outbox::run` does this itself, and a service's own loop calls `Outbox::publishing` for each event. Until the next attempt, `erase` writes nothing and fails with `Refused::InFlight`, using a savepoint so an outer `REPEATABLE READ`/`SERIALIZABLE` transaction stays usable. A publish and an erasure of one event go one at a time, so an erasure that is not yet committed holds a publish back. A successful `erase` means that no relay will start publishing the event and none is known to be, not that the broker never had it: it may have been delivered, or a failed or timed-out publish may have reached the broker. A relay that died mid-publish keeps its event unerasable until its claim is recovered, and one that stalled past `stale_minutes` may still be publishing after that. No update from outside the triggers moves or removes the mark. | `an_event_being_published_is_not_erased_until_its_outcome`, `a_loop_of_its_own_marks_a_publish_that_an_erasure_waits_out`, `a_publish_waits_for_an_erasure_and_then_does_not_start`, `erase_under_repeatable_read_leaves_the_transaction_usable` |
| OBX-43 | `axa-transactional-outbox` | One event that fails holds up no other. Each lost claim is recovered in a savepoint of its own: one whose record fails stays claimed, is logged, and is tried again after `hold_interval`, while the rest are recovered and the claim goes on. When the mark that a publish has started cannot be written, no event of the batch is published, all of it goes back charged nothing, and the event it failed for waits `retry_backoff`. | `a_recovery_that_cannot_be_recorded_holds_up_no_other_event`, `a_batch_goes_back_when_a_publish_cannot_be_marked` |

### 4.18 Worker pool, job status, and schedules

`axa-postgres-job-queue` holds the queue's engine: its tables and SQL, the job loops, and what is
below. It does not depend on `axa`, so its handlers are closures over JSON, its error is
its own, and `axa::queue` adapts both. These tests need `AXA_TEST_DB_URL`, except
where the name is in `src/`.

Every time in the API, in `run_at`, `first_at`, `JobInfo`, `ScheduleInfo`, and `Act`, is
`Timestamp`, re-exported `jiff::Timestamp`, an instant in UTC, read and bound through
`jiff-sqlx`. The crate depends on no `chrono`, and `croner` is built with no time-library
feature: the crate gives it a wall clock in UTC of its own, as `croner`'s `jiff` support is
for an older `jiff`.

`axa_queue` and `axa_schedule` are working state, and change as jobs run. `axa_job_acts`
is a record (P-7) of what a person did to a job, and is only ever inserted into.

| Id | Requirement | Test |
|---|---|---|
| WRK-1 | A process runs at most `workers` jobs at once. | `a_process_runs_no_more_jobs_at_once_than_its_loops` |
| WRK-2 | `limit` caps one job type in a process, at least one, and other types keep the remaining loops. A limit is per process, not across replicas. A limit above `Semaphore::MAX_PERMITS`, `usize::MAX` included, is held to it rather than panicking. | `a_limit_holds_one_job_type_and_the_rest_keep_the_loops`, `a_limit_is_held_between_one_and_the_most_a_semaphore_allows` |
| WRK-3 | Any number of processes run each job once. | `two_processes_run_each_job_once` |
| WRK-4 | Jobs in progress finish at shutdown. Dropping `run` at a time limit stops its jobs too, and leaves them for stale recovery, which marks each for review unless it is safe to repeat (WRK-45). | `jobs_in_flight_finish_at_shutdown_and_dropping_the_run_stops_them` |
| WRK-5 | A job delayed by `run_in` or `run_at` is not claimed before its time, on the database's clock. | `a_delayed_job_is_not_claimed_before_its_time` |
| WRK-6 | A ready job with a higher priority is claimed first, and equal priorities oldest first. | `a_higher_priority_runs_first` |
| WRK-7 | `job` gives a job's state, attempts, priority, time limit, times, and last error, never its arguments, and `None` for no such job. A kept error is at most 1024 bytes. | `a_job_status_follows_it_and_leaves_out_its_arguments`, `a_long_error_is_cut_on_a_character_boundary` |
| WRK-8 | `cancel(tx, id, by, reason)` stops only a job still queued, once, and a cancelled job never runs. Cancelling while loops claim either cancels a job or lets it run, never both. On MySQL, a cancel that meets a claim can fail with a deadlock, `40001`, which the caller rolls back and tries again. | `a_cancelled_job_never_runs_and_a_running_one_cannot_be_cancelled`, `cancelling_while_loops_claim_runs_each_job_or_cancels_it_never_both` |
| WRK-9 | `retry(tx, id, by, reason)` queues a failed job, or one in review, for one more try, and a run given up on (including a late `mark_lost` after an operator release) still cannot write over it, nor over a retry that is not yet committed when the run gives up. | `a_failed_job_retried_gets_one_more_try_and_a_lost_run_cannot_overwrite_it`, `a_late_mark_lost_does_not_overwrite_an_operator_released_job`, `a_lost_run_waits_for_a_retry_being_made_and_leaves_it_alone` |
| WRK-10 | `enqueue_all` queues a batch whole or not at all, and `enqueue_all_on` rolls back with its transaction. | `a_batch_is_queued_whole_or_not_at_all` |
| WRK-11 | A job has no time limit unless it is given one. Past its limit a run is stopped and fails with `timed out after` and the limit. | `a_job_has_no_time_limit_unless_it_is_given_one` |
| WRK-12 | A run whose claim is taken, or that cannot report in, is stopped: a heartbeat waits at most `heartbeat_interval` and runs beside the job, and a run unheard for `stale_minutes` less two heartbeats stops before another worker may take it. A `heartbeat_interval` under 20 ms or over a quarter of `stale_minutes`, a `stale_minutes` under one, and `workers` that do not fit a `u32` are refused with `Error::OutOfRange` when the queue is made, not held to a limit. Its job is then marked `needs_review` with the reason. So is one that finishes and finds its claim gone. Stale recovery, retention, and attempts never touch it, and only `retry` releases it, kept as a `released` act (P-8). A mark the database refuses is tried again until it is written, through a graceful shutdown too. A process forced to exit before then leaves the job `running`, and stale recovery marks it for review, or, for a job safe to repeat, treats it as WRK-45 says. | `a_run_that_loses_its_claim_is_stopped_and_waits_for_review`, `a_run_that_finishes_after_losing_its_claim_waits_for_review`, `a_heartbeat_that_hangs_stops_the_job_before_another_worker_may_take_it`, `a_run_that_cannot_report_in_is_given_up_two_heartbeats_before_stale`, `the_time_to_give_up_is_two_heartbeats_before_the_stale_time`, `options_out_of_range_are_refused`, `a_shutdown_does_not_give_up_marking_a_lost_job_for_review` |
| WRK-13 | `counts` says how many jobs are in each state, and how long the oldest ready one has waited. | `a_delayed_job_is_not_claimed_before_its_time`, `a_run_that_loses_its_claim_is_stopped_and_waits_for_review` |
| WRK-14 | `connect_existing` fails on tables without the `priority`, `timeout_ms`, and `safe_to_repeat` columns, the `axa_schedule` table, or the `axa_job_acts` table and its triggers, set to fire always, and changes no schema. `connect` makes them all. There is no option to run without the triggers. | `connecting_to_tables_without_the_new_columns_fails_and_changes_nothing`, `a_missing_or_turned_off_acts_trigger_stops_the_queue` |
| WRK-15 | Across any number of processes ticking at once, each due time of a schedule is queued once, as an ordinary job. | `replicas_ticking_together_queue_each_due_time_once`, `a_scheduled_job_is_an_ordinary_job_and_shutdown_stops_the_ticks` |
| WRK-16 | Times missed while every process was down queue one job, and the schedule keeps its place on the grid of its first time. | `missed_times_queue_one_job_and_the_schedule_keeps_its_place` |
| WRK-17 | A due time is skipped while the schedule's last job is queued or running, and is not skipped after it completed, failed, was cancelled, or went to review. | `a_due_time_is_skipped_while_the_last_job_has_not_finished` |
| WRK-18 | Due times count from the first, not from when a job ran, so they do not drift. | `due_times_count_from_the_first_and_do_not_drift` |
| WRK-19 | `first_at` applies only when the schedule's row is made. | `a_first_time_applies_only_when_the_row_is_made` |
| WRK-20 | Shutdown stops the ticks. | `a_scheduled_job_is_an_ordinary_job_and_shutdown_stops_the_ticks` |
| WRK-21 | A schedule no live process has seen for `stale_minutes` is archived, once, never deleted, and queues nothing. Its queued job still runs, `schedules` lists it, and a schedule of that name in code restores the same row, keeping its place. | `a_schedule_gone_from_code_is_archived_kept_and_restored_when_it_returns` |
| WRK-22 | A schedule with no name, a name over 200 characters, a name used twice, or an interval under a second is refused at boot with an `Error::Schedule`, never a panic, and a delay on a schedule's job is ignored. So is a job that could not be queued: one with a key or a tenant that is not one, or no attempts. | `a_schedule_under_a_second_is_refused_at_boot`, `a_schedule_with_no_name_is_refused_at_boot`, `a_schedule_added_twice_is_refused_at_boot`, `a_schedule_ignores_a_delay_on_its_job`, `a_schedule_whose_job_cannot_be_queued_is_refused_at_boot` |
| WRK-23 | The `Debug` text of `NewJob` and `Schedule` leaves out a job's arguments. | `the_debug_text_leaves_out_arguments` |
| WRK-24 | A person's `cancel`, `retry` of a failed job, and `retry` of a job in review each append one act to `axa_job_acts`: `cancelled`, `retried`, or `released`, with the job's id, name, and attempts, `by`, `reason`, and the time. An act that does not apply answers `false`, changes nothing, and keeps no act. `Queue::acts` gives a job's acts, oldest first. | `each_act_is_kept_with_who_and_why_and_a_refused_one_is_not`, `a_run_that_loses_its_claim_is_stopped_and_waits_for_review` |
| WRK-25 | An act and its change to the job are one statement, in the caller's transaction, so they and the service's own audit row commit or roll back together (P-9). `cancel` and `retry` take a transaction and not a pool, and there is no form that takes a pool. | `an_act_commits_with_its_change_and_the_callers_audit` |
| WRK-26 | `by` and `reason` are codes: 1 to 200 characters with no line breaks. Anything else is refused with `Error::NotACode` before anything is written, and the table refuses it too. | `an_act_needs_a_short_code_for_who_and_why`, `a_by_or_reason_that_is_not_a_code_is_refused` |
| WRK-27 | Acts are only ever inserted. `UPDATE`, `DELETE`, and `TRUNCATE` on `axa_job_acts` are refused by the database, whoever sends them and with `session_replication_role` set to `replica`. | `the_acts_table_refuses_every_change` |
| WRK-28 | An act names its job by id, with no foreign key, so retention deletes the job's row and keeps its acts, and `Queue::acts` still reads them. | `acts_are_kept_when_their_job_is_swept` |
| WRK-29 | A job queued with `NewJob::tenant` keeps its tenant in a nullable `tenant` column, shown in `JobInfo`, and a handler registered with `handle_with_tenant` gets it, or `None`, beside the arguments. A handler registered with `handle` never runs a tenant's job, which fails saying to use `handle_with_tenant`. Claiming stays fair across jobs, not tenants (TN-5). | `a_job_carries_its_tenant_to_a_handler_that_takes_one` |
| WRK-30 | A tenant that is not a tenant id, as PST-15 has it, is refused with `Error::NotATenant` before anything is written, and the table's check refuses one whatever writes it. `check` fails on a table with no `tenant` column. | `a_tenant_that_is_not_a_tenant_id_is_refused` |
| WRK-31 | While a job of the same name, tenant, and `NewJob::unique` key is queued or running, enqueuing another adds nothing and answers that job's id, and the first job's arguments stand. Another name, tenant, or key, or no key, is another job. Once the job completes, fails, is cancelled, or goes to review, the key is free. | `a_job_with_a_key_is_queued_once_while_it_is_queued_or_running` |
| WRK-32 | The key holds against a job queued in a transaction not yet committed: a second enqueue of the key waits, then answers that job once it commits, or queues its own once it rolls back. A unique index holds it, so it holds across replicas. | `a_key_holds_against_a_job_in_a_transaction_not_yet_committed` |
| WRK-33 | `retry` leaves a failed job alone, answering `false` and keeping no act, while another job of its key is queued or running. One being queued in a transaction not yet committed is waited for, and if it commits, the answer is `false` and the caller's transaction is still usable. | `a_failed_job_is_not_retried_while_another_of_its_key_is_queued`, `a_retry_that_loses_its_key_to_a_job_being_queued_leaves_the_transaction_usable` |
| WRK-34 | A key is a code, as WRK-26 has it. Any other is refused with `Error::NotACode`, `what` being `unique key`, before anything is written, and the table refuses it too. `check` fails without the `unique_key` column or the unique index. | `a_key_that_is_not_a_code_is_refused` |
| WRK-35 | `Schedule::cron(name, pattern, job)` queues a job at each time the cron pattern names, as `croner` reads it, in UTC on the database's clock. Its first time is the pattern's next after the row is made, and `schedules` gives its pattern and no interval. A year-limited cron schedule commits its final occurrence, sets `ended_at`, and lets sibling schedules keep ticking. | `a_cron_schedule_first_runs_at_its_patterns_next_time`, `a_cron_schedule_names_its_next_times_in_utc`, `a_cron_schedule_counts_in_utc_across_a_month_end_and_a_clock_change`, `an_exhausted_cron_schedule_commits_its_final_job_ends_and_can_reactivate` |
| WRK-36 | Times a cron schedule missed while every process was down queue one job, and its next time is the pattern's next after now. A due time is skipped while its last job is queued or running, and the schedule moves on to its next. | `a_cron_schedule_queues_once_for_missed_times_and_skips_while_busy` |
| WRK-37 | Across any number of processes ticking at once, each due time of a cron schedule is queued once. | `replicas_ticking_a_cron_schedule_queue_each_due_time_once` |
| WRK-38 | A schedule whose pattern changed, or that changed from an interval to a pattern (or from an exhausted cron pattern to a live schedule), takes its next time from the new pattern and clears `ended_at`. | `a_changed_pattern_takes_its_next_time_from_the_new_one`, `an_exhausted_cron_schedule_commits_its_final_job_ends_and_can_reactivate` |
| WRK-39 | A cron pattern that does not parse, or can never match, such as the 30th of February, is refused at boot with an `Error::Schedule`. One that matched before and names no time to come has ended (WRK-35), and is not refused: a warning names the schedule, and it queues nothing but a last time that came due while no process ran. | `a_bad_cron_pattern_is_refused_at_boot`, `a_cron_pattern_that_can_never_match_is_refused_at_boot`, `a_cron_pattern_that_has_run_out_is_taken_at_boot`, `a_service_boots_with_a_cron_schedule_that_has_run_out` |
| WRK-40 | A job retried after a failure waits its doubling backoff, capped at an hour, spread at random over the upper half of it, in integers, so the waits of jobs that failed together differ. | `a_retry_waits_a_jittered_backoff_or_the_delay_the_job_chose`, `a_jittered_wait_is_between_half_and_the_whole_and_one_that_does_not_fit_has_none` |
| WRK-41 | A handler whose error is `RetryAfter`, or a `BackgroundWorker` whose error is `axa::Error::RetryAfter`, is tried again after the delay it chose, which is from a second to an hour, in place of the backoff, keeping its reason as the error. A delay outside that is refused: `RetryAfter::new` returns `Error::OutOfRange`. It still counts as an attempt. | `a_retry_waits_a_jittered_backoff_or_the_delay_the_job_chose`, `a_retry_after_error_carries_its_delay_and_others_none`, `a_delay_out_of_range_is_refused`, `a_job_that_asks_for_a_delay_is_tried_again_after_it`, `a_worker_that_asks_for_a_delay_is_tried_again_after_it` |
| WRK-42 | In the Postgres queue, a job queued is announced on `NOTIFY axa_queue` when its transaction commits, once per statement, and `run` listens on one connection, so an idle loop starts it at once rather than at its next poll, a notice that comes while a loop is finding nothing included. Polling stays, for a job whose time comes, and while the listener is down, which it opens again after a poll interval. | `a_queued_job_wakes_an_idle_loop_before_its_next_poll`, `a_wake_during_a_round_that_found_nothing_is_not_lost`, `a_listener_whose_connection_is_dropped_listens_again` |
| WRK-43 | A job whose handler panics (synchronously before returning a future or asynchronously inside either `handle` or `handle_with_tenant`) fails, keeping `the job panicked` and none of the panic's own text, and its loop goes on to the next job, as QUE-12 says of `axa::queue`. `enqueue_limited` keeps its limit on the job, `handled` names the handlers, and `ping` asks the database. | `a_job_that_panics_fails_and_its_loop_carries_on`, `a_synchronous_panic_in_handle_or_handle_with_tenant_fails_and_loop_carries_on` |
| WRK-44 | An `Error` keeps what caused it: a database or encoding error is its `source`, with the same text, and no other has one. A `Queue`'s `Debug` text counts its handlers, limits, and schedules, and shows its options, never its pool. A `NewJob` and a `Schedule` say their names. | `an_error_keeps_what_caused_it_and_only_a_database_or_encoding_error_has_a_source`, `a_queue_shows_how_much_it_holds_and_its_options_and_never_its_pool`, `a_job_and_a_schedule_say_their_names_and_a_failure_its_text` |
| WRK-45 | A job not heard from for `stale_minutes` may have done part or all of its work, or still be running, so stale recovery marks it `needs_review`, `abandoned by its worker`, and only `retry` releases it. A job queued with `NewJob::safe_to_repeat` is instead queued again if it has attempts left, and otherwise fails. Attempts alone never rerun a lost job. A job queued before the column existed did not say so. | `a_lost_job_waits_for_review_unless_it_is_safe_to_repeat`, `a_stale_job_with_tries_left_is_queued_again_and_one_without_fails`, `a_table_from_before_the_declaration_gains_it_and_its_jobs_wait_for_review` |
| WRK-46 | A queue whose every shutdown sender is dropped stops as if told to, though the last value sent was `false`: its job loops take no new job, and its job loops, schedule ticks, housekeeping, and the Postgres listener end a wait between rounds at once rather than polling with no delay, with any number of `workers`, `0` included. A job already running finishes, as WRK-4 has it. | `a_queue_whose_sender_is_gone_stops`, `the_maintenance_loop_stops_when_its_sender_is_gone` |
| WRK-47 | What a run came to, `completed`, `failed`, or a retry, is written until the database takes it, as a mark for review is (WRK-12), so a database that is busy or away for a while does not leave a finished job to be taken for lost. Each try has at least five seconds, and the waits between them double from 20 ms to `heartbeat_interval`. A try whose answer never came is read back from the row, and is not taken for a lost claim. Only a closed pool ends the tries, with an error. A NUL in an error's text is kept as U+FFFD, as Postgres cannot store one. | `a_result_the_database_refuses_is_written_once_it_takes_it`, `a_result_written_but_not_heard_of_is_not_taken_for_a_lost_claim`, `a_row_read_back_says_whether_a_result_was_written`, `a_job_error_with_a_nul_in_it_is_kept`, `a_run_whose_pool_is_closed_ends_with_the_error`, `a_result_is_read_back_from_the_row_only_after_a_try_that_failed` |
| WRK-48 | A schedule that cannot be ticked holds up no other. `tick_schedules` gives each its turn, logs each failure with the schedule's name, and answers the first; one that failed stays due. | `a_schedule_that_fails_holds_up_no_other` |
| WRK-49 | A job loop that finds, once its claim is made, that the process has been told to stop gives the job back, queued, and does not start it. It keeps its `attempts`, and its `max_attempts` goes up by one, so it loses no try. `run_one`, which hears of no shutdown, runs what it claims. | `a_job_claimed_as_the_process_stops_is_given_back` |
| WRK-50 | `connect` changes nothing, and waits for no lock on the queue's tables, where the same setup was made before and its tables, triggers, and indexes are there: a hash of `SETUP_STATEMENTS` is kept as a comment on `axa_queue_notify()`. Otherwise it waits at most half a second for a lock, lets the queue's claims through for a second, and tries again, logging each time, so that a transaction left open cannot stop the queue through a replica that is booting. | `a_booting_replica_does_not_stop_the_queue`, `a_dropped_index_is_made_again_at_boot` |
| WRK-51 | Stale recovery reads the running jobs through an index of their own, `axa_queue_running`, not the whole table with every finished job kept for `retention_days`. No index has `updated_at`, so a heartbeat stays a heap-only update and writes to no index. On a million rows, stale recovery fell from 176 ms to under 1 ms a statement, and 3,982 of 4,000 heartbeats were heap-only, against 1 with an index on `status, updated_at`. Purging still reads the table, once each `maintenance_interval`. | `stale_recovery_has_an_index_that_a_heartbeat_does_not_write_to` |
| WRK-52 | A database that fails every statement for a while ends no loop. The job loops, the schedule ticks, and housekeeping each log the failure and try again at their next turn, and work resumes once the database answers. | `a_queue_outlasts_a_database_that_refuses_it_for_a_while` |

### 4.19 MySQL job queue

`axa-mysql-job-queue` is the MySQL twin of `axa-postgres-job-queue`, with the same API,
tables, and states, on MySQL 8.4 or later. It does not depend on `axa`, and is not yet a
feature of it. Its tests, in `tests/mysql.rs`, need `AXA_TEST_MYSQL_URL`, and have the
names of the tests in section 4.18 except where a row below names its own.

| Id | Requirement | Test |
|---|---|---|
| MYQ-1 | It meets WRK-1 to WRK-13, WRK-15 to WRK-24, WRK-26, WRK-28 to WRK-41, WRK-43 to WRK-49, and WRK-52, each by the tests named there. | As named in section 4.18 |
| MYQ-2 | `connect_existing` fails on a missing or out-of-date `axa_queue` or `axa_schedule`, or a missing `axa_job_acts` or one of its two triggers, and changes no schema. `connect` makes them all, one process at a time under a named lock. Either fails when `axa_queue_unique` is not a unique index on the whole of `name` and `unique_slot`, in either order, and nothing else: setup goes by the name and does not replace it, as keys may be queued twice already. | `connecting_to_tables_missing_or_out_of_date_fails_and_changes_nothing`, `a_missing_acts_trigger_stops_the_queue`, `a_unique_index_of_another_shape_is_refused_at_boot` |
| MYQ-3 | An act locks its job, changes it, and keeps the act, all in the caller's transaction, so they and the service's own audit row commit or roll back together (P-9). There is no form that takes a pool. | `an_act_commits_with_its_change_and_the_callers_audit` |
| MYQ-4 | `UPDATE` and `DELETE` on `axa_job_acts` are refused by the database, whoever sends them. MySQL has no trigger for `TRUNCATE`, which needs the `DROP` privilege, so a service's role is given no `DROP` on it. | `the_acts_table_refuses_every_change` |
| MYQ-5 | Names are compared byte for byte (`utf8mb4_0900_bin`, `NO PAD`), and every time is UTC on the database's clock, whatever the session's `time_zone`. A time crosses to and from Rust as microseconds since the Unix epoch, by `TIMESTAMPDIFF(MICROSECOND, '1970-01-01 00:00:00', ...)` and `CAST('1970-01-01' AS DATETIME(6)) + INTERVAL ? MICROSECOND`, which no `time_zone` changes, so the crate depends on no `chrono`; `jiff-sqlx` has no MySQL support. The queue's own transactions run at `READ COMMITTED`, so a claim holds no gap locks, and neither does a sweep of stale or finished jobs, which would hold up a job queued meanwhile. Tables made by 0.5.0 or earlier are on `utf8mb4_bin`, which pads with spaces, so unique keys `invoice` and `invoice ` named one job: `UPGRADE_COLLATION`, one of `SETUP_STATEMENTS` and safe to repeat, converts every text column of the three tables, the generated `unique_slot` and its index included, and `check`, so `connect_existing`, refuses a text column on any other collation. | `two_processes_run_each_job_once`, `a_delayed_job_is_not_claimed_before_its_time`, `a_jobs_due_time_is_the_same_in_two_session_time_zones`, `an_upgraded_installation_compares_keys_byte_for_byte_after_its_migration`, `a_sweep_that_waits_holds_up_no_new_job` |
| MYQ-7 | MySQL has no partial index and no `RETURNING`. A virtual `unique_slot`, the tenant and key while the job is queued or running and `NULL` otherwise, carries a unique index with the name, and setup adds the columns and the index each where `information_schema` shows none. So `enqueue_on` takes a connection, `&mut transaction` or a pool's, and runs a unique job's insert and its locking read of the id in a transaction of its own, or a savepoint in the caller's. | `a_key_holds_against_a_job_in_a_transaction_not_yet_committed`, `a_key_that_is_not_a_code_is_refused` |
| MYQ-6 | MySQL has no `ADD COLUMN IF NOT EXISTS`, so setup adds the `tenant` column only where `information_schema` shows none, in one string run on one connection, and is safe to repeat on a table made by 0.1.0. | `a_job_carries_its_tenant_to_a_handler_that_takes_one`, on the table setup makes first and then adds the column to |

### 4.20 SQLite job queue

`axa-sqlite-job-queue` is the SQLite twin of `axa-postgres-job-queue`, with the same API,
tables, and states, on a file, for a service on one machine. It does not depend on `axa`,
and is not yet a feature of it. Its tests, in `tests/sqlite.rs`, each make a database file
of their own, so they run in `cargo test` with no server, and have the names of the tests
in section 4.18 except where a row below names its own.

| Id | Requirement | Test |
|---|---|---|
| SQJ-1 | It meets WRK-1 to WRK-13, WRK-15 to WRK-24, WRK-26, WRK-28 to WRK-41, WRK-43 to WRK-49, and WRK-52, each by the tests named there, but for those of WRK-9, WRK-33, and WRK-47 that need two writers at once, which SQLite has not. | As named in section 4.18 |
| SQJ-2 | `connect_existing` fails on a missing or out-of-date `axa_queue` or `axa_schedule`, or a missing `axa_job_acts` or one of its two triggers, and changes no schema. `connect` makes them all, in one `BEGIN IMMEDIATE` transaction, and adds `safe_to_repeat` / `ended_at` where missing, which `SETUP_STATEMENTS` cannot: a migration runs `ADD_SAFE_TO_REPEAT` or `ADD_SCHEDULE_ENDED` once. Tables made by 0.3.0 or earlier lack the checks that refuse a NUL character in a tenant id, a unique key, and an act's `by` and `reason`, and `check`, so `connect_existing`, refuses them. `connect` rebuilds `axa_queue` and `axa_job_acts` in its transaction, and a migration runs `ADD_NUL_CHECKS` once, in one transaction: both keep their rows, the acts their ids with the next id above every earlier one, and the indexes and append-only triggers are made again. A row already holding a NUL character fails the rebuild, which then changes nothing. | `connecting_to_tables_missing_or_out_of_date_fails_and_changes_nothing`, `a_missing_acts_trigger_stops_the_queue`, `an_exhausted_cron_schedule_commits_its_final_job_ends_and_can_reactivate`, `an_upgraded_file_gains_the_nul_checks_and_keeps_its_rows_acts_and_triggers`, `connect_upgrades_a_file_of_the_former_schema_in_its_setup` |
| SQJ-3 | An act changes its job and keeps the act in the caller's transaction, so they and the service's own audit row commit or roll back together (P-9). There is no form that takes a pool. | `an_act_commits_with_its_change_and_the_callers_audit` |
| SQJ-4 | `UPDATE` and `DELETE` on `axa_job_acts` are refused by the database, whoever sends them. | `the_acts_table_refuses_every_change` |
| SQJ-5 | A claim is one statement, and a schedule's tick and setup run in `BEGIN IMMEDIATE` transactions, so processes on one file take turns and each job and due time goes out once. | `two_processes_run_each_job_once`, `replicas_ticking_together_queue_each_due_time_once` |
| SQJ-6 | Its README documents that `0.2.0`–`0.3.1` built `libsqlite3-sys` `0.37` (`RUSTSEC-2026-0459`) under `sqlx` `0.9.0`, whereas builds on `sqlx` `0.9.1+` resolve `libsqlite3-sys` `0.40` with the fix, and that the queue must open only database files the service creates and owns. | The release checklist |
| SQJ-7 | Times are kept as microseconds since the Unix epoch, and cross to Rust as `jiff::Timestamp` with no `jiff-sqlx` and no `chrono`. | `a_delayed_job_is_not_claimed_before_its_time` |
| SQJ-8 | The connections of an in-memory database are never closed for being idle or old, as the database goes with the last one. A file's are, as for any pool. | `an_in_memory_queue_keeps_its_connections_and_a_file_does_not` |

### 4.21 MySQL and SQLite database crates

The MySQL and SQLite crates of section 4.14, each with the shape of its Postgres sibling.
The MySQL tests need `AXA_TEST_MYSQL_URL`, and the SQLite tests make a file of their own,
so they run in `cargo test`.

| Id | Crate | Requirement | Test |
|---|---|---|---|
| MYX-1 | `axa-mysql-sqlx` | `PoolConfig`'s `Debug` text leaves out the URL, which can carry a password, and its settings reach the sqlx pool options. | `debug_text_leaves_out_the_connection_string`, `pool_settings_reach_the_options` |
| MYX-2 | `axa-mysql-sqlx` | `quote_identifier` quotes a plain lower-case identifier with backticks and refuses anything else, so a name cannot carry SQL. | `identifiers_are_quoted_with_backticks`, `unsafe_identifiers_are_refused`, `quote_all_fails_on_any_bad_name` |
| MYX-3 | `axa-mysql-sqlx` | TLS is asked for with the URL's `ssl-mode`, one of `DISABLED`, `PREFERRED`, `REQUIRED`, `VERIFY_CA`, `VERIFY_IDENTITY`, and any other value is refused. | `ssl_mode_is_read_from_the_url` |
| MYX-4 | `axa-mysql-sqlx` | `is_unique_violation` is true for a duplicate under a unique constraint, and false for any other database error or an error not from the database. | `pooling_and_migrations_against_mysql`, `errors_that_are_not_from_the_database_are_not_unique_violations` |
| MYX-5 | `axa-mysql-sqlx` | `connect` and `ping` reach the database; `migrate` applies every migration and changes nothing a second time; `status` lists them oldest first. | `pooling_and_migrations_against_mysql` |
| MYX-6 | `axa-mysql-sqlx` | `revert` reverts the newest `steps` migrations, and all of them when `steps` is past the start; `pending` then names the reverted ones in order. | `pooling_and_migrations_against_mysql` |
| MYX-7 | `axa-mysql-sqlx` | `pending` names every migration on a database never migrated, in order, and is empty once `migrate` has run. | `status_on_a_fresh_database_shows_nothing_applied` |
| MYX-8 | `axa-mysql-sqlx` | Services migrating together all succeed, taking turns under sqlx's lock. | `services_booting_together_all_migrate` |
| MYX-9 | `axa-mysql-sqlx` | `truncate` empties each table, a referenced one included, restarts its `AUTO_INCREMENT`, and leaves foreign key checks on afterwards, after a statement that failed too. | `truncating_empties_referenced_tables_and_restores_foreign_key_checks` |
| MYX-10 | `axa-mysql-sqlx` | `truncate` refuses a name that is not a plain identifier before anything is emptied, and is no error when given no tables. | `truncating_empties_referenced_tables_and_restores_foreign_key_checks` |
| MYX-11 | `axa-mysql-sqlx` | `dangerously_recreate` drops every table and view in `DATABASE()`, those no migration made included, and migrates from the first migration. | `pooling_and_migrations_against_mysql`, `recreating_drops_views_and_tables_outside_the_migrations`, `status_on_a_fresh_database_shows_nothing_applied` |
| MYX-12 | `axa-mysql-sqlx` | `dangerously_recreate` is refused when the URL names no database. | `recreating_without_a_database_is_refused` |
| MYX-13 | `axa-mysql-sqlx` | A migration that fails after a DDL statement keeps that statement's change, as MySQL commits DDL as it goes, is not counted as applied, and stops `migrate` as dirty until the database is recreated. | `a_migration_that_fails_after_ddl_is_left_dirty` |
| MYX-14 | `axa-mysql-sqlx` | `Db` lets one function take the pool or the caller's transaction, in a future that can be spawned. | `one_function_serves_the_pool_and_a_transaction` |
| MYX-15 | `axa-mysql-sqlx` | `statement_timeout_ms` and `read_only` in `PoolConfig` reach every connection `connect` opens, as one `SET SESSION` of `max_execution_time`, which stops only a read-only `SELECT`, and `transaction_read_only`, so a write is refused. Neither sets anything at its default. MySQL has no application name a session can set. | `session_settings_become_one_set_statement`, `every_connection_starts_with_the_session_settings` |
| MYO-1 | `axa-mysql-seaorm` | `PoolConfig`'s `Debug` text leaves out the URL, which can carry a password, and its settings reach `SeaORM`'s options. | `debug_text_leaves_out_the_connection_string`, `pool_settings_reach_the_options`, `the_default_timeouts_suit_a_real_database` |
| MYO-2 | `axa-mysql-seaorm` | `connect` refuses a URL that does not start with `mysql://`, without quoting it. | `connect_refuses_a_url_that_is_not_mysql` |
| MYO-3 | `axa-mysql-seaorm` | `connect` opens a pool that `ping` answers, and `ssl-mode` in the URL asks for TLS: `REQUIRED` gets an encrypted session and `DISABLED` does not. | `connect_and_ping_and_ssl_mode_asks_for_tls` |
| MYO-4 | `axa-mysql-seaorm` | `quote_identifier` puts a plain lower-case identifier in backticks and refuses anything else. | `identifiers_are_quoted_and_unsafe_ones_refused` |
| MYO-5 | `axa-mysql-seaorm` | `migrate` applies every migration, `pending` names those not applied in order and is empty after `migrate`, and `revert` undoes the last `steps`. | `migrations_apply_revert_and_list_what_is_pending` |
| MYO-6 | `axa-mysql-seaorm` | `is_unique_violation` is true for a duplicate under a unique constraint, and false for a foreign key failure or an error not from the database. | `a_duplicate_is_a_unique_violation`, `errors_that_are_not_from_the_database_are_not_unique_violations` |
| MYO-7 | `axa-mysql-seaorm` | `truncate` refuses a name that is not a plain identifier before anything is emptied. | `truncate_refuses_an_unsafe_name_before_emptying_anything` |
| MYO-8 | `axa-mysql-seaorm` | `truncate` empties tables that a foreign key refers to, resets their `AUTO_INCREMENT`, and leaves foreign key checks on afterwards, after a statement that failed too. | `truncate_empties_referenced_tables_resets_ids_and_restores_checks` |
| MYO-9 | `axa-mysql-seaorm` | `dangerously_recreate` drops every table and view in `DATABASE()`, including ones no migration made and ones a foreign key refers to, applies every migration from the first, and leaves foreign key checks on. | `dangerously_recreate_rebuilds_from_the_first_migration` |
| MYO-10 | `axa-mysql-seaorm` | `dangerously_recreate` refuses a connection with no database selected. | `dangerously_recreate_refuses_a_connection_with_no_database` |
| MYO-11 | `axa-mysql-seaorm` | `schema::create_table` pluralises the table name, adds `created_at` and `updated_at` as `DATETIME` defaulting to the time of the insert in UTC, and keeps a timestamp after 2038, makes JSON `JSON` and a UUID `BINARY(16)`, and gives each reference a `BIGINT` column and a foreign key named `fk-<table>-<column>-to-<parent>`, optional with a `?`. `add_column`, `remove_column`, and `drop_table` change the schema as named. | `schema_helpers_against_mysql`, `table_names_are_pluralised_snake_case`, `reference_columns_are_singular` |
| MYO-12 | `axa-mysql-seaorm` | `query::condition` builds the same conditions as Loco's, rendered for MySQL. | `eq_and_ne_compare_values`, `ordering_comparisons_use_their_operators`, `null_checks_use_is_null`, `membership_lists_every_value`, `contains_wraps_the_text_in_wildcards`, `several_conditions_must_all_hold`, `an_empty_condition_filters_nothing`, `with_accepts_a_seaorm_condition` |
| MYO-13 | `axa-mysql-seaorm` | The session settings, as MYX-15 says, set by sqlx on each connection rather than once by `SeaORM`. | `session_settings_become_one_set_statement`, `every_connection_starts_with_the_session_settings` |
| MYO-14 | `axa-mysql-seaorm` | Each `ColType` makes the column it names in MySQL: a UUID is `binary(16)`, a string `varchar(255)`, `JsonBinary` is `json`, and `TimestampWithTimeZone` is `datetime`, as MySQL keeps no time zone. | `each_column_type_makes_the_column_it_names` |
| MYD-1 | `axa-mysql-diesel` | No C database library or other TLS stack is linked. | `cargo tree -p axa-mysql-diesel -e normal` shows no `mysqlclient-sys`, `openssl`, or `native-tls` |
| MYD-2 | `axa-mysql-diesel` | The `Debug` text of `PoolConfig` leaves the connection string out, and an unreadable URL's error does not quote its password. | `debug_text_leaves_out_the_connection_string`, `url_errors_leave_out_the_password` |
| MYD-3 | `axa-mysql-diesel` | A name reaches SQL only through `quote_identifier`, which quotes with backticks and refuses anything but a plain lower-case identifier. | `identifiers_are_quoted_with_backticks`, `unsafe_identifiers_are_refused`, `quote_all_fails_on_any_bad_name` |
| MYD-4 | `axa-mysql-diesel` | An error that is not from the database is not a unique violation, and a duplicate under a unique constraint is. | `errors_that_are_not_from_the_database_are_not_unique_violations`, `pooling_and_migrations_against_mysql` |
| MYD-5 | `axa-mysql-diesel` | `connect` opens a pool that `ping` proves answers, and an unreachable database is an error. | `pooling_and_migrations_against_mysql`, `an_unreachable_database_is_an_error` |
| MYD-6 | `axa-mysql-diesel` | Migrations apply once, `pending` names those not applied in order, and reverting takes back exactly the requested steps, stopping at the start. | `pooling_and_migrations_against_mysql` |
| MYD-7 | `axa-mysql-diesel` | `truncate` refuses an unsafe name before any table is emptied, empties only the tables named even while another references them, restarts their counters, and turns foreign key checks back on, after a statement that failed too. | `pooling_and_migrations_against_mysql`, `truncating_restarts_counters_and_turns_foreign_key_checks_back_on` |
| MYD-8 | `axa-mysql-diesel` | `dangerously_recreate` drops every table and view in `DATABASE()`, whatever references it, and rebuilds from the first migration. | `pooling_and_migrations_against_mysql`, `recreating_drops_tables_the_migrations_do_not_know` |
| MYD-9 | `axa-mysql-diesel` | A pool that is all in use answers with an error within `wait_timeout`, rather than waiting for ever. | `a_pool_that_is_all_in_use_answers_with_an_error_in_time` |
| MYD-10 | `axa-mysql-diesel` | TLS is set from the URL's `ssl-mode`, read in any case, `PREFERRED` when absent; an unknown or repeated value, and `mysql_async`'s own TLS parameters, are refused; `ssl-ca` names an extra root, and a repeated one is refused too; other parameters reach the driver; connections use TCP unless the URL says `prefer_socket=true`. | `ssl_mode_defaults_to_preferred`, `ssl_mode_is_read_from_the_url_in_any_case`, `an_unknown_ssl_mode_is_refused`, `the_drivers_own_tls_parameters_are_refused`, `ssl_ca_is_read_from_the_url`, `other_parameters_reach_the_driver`, `connections_use_tcp_unless_the_url_says_otherwise`, `each_ssl_mode_sets_the_drivers_tls_to_match` |
| MYD-11 | `axa-mysql-diesel` | Against a server with a self-signed certificate, no `ssl-mode` and `REQUIRED` connect with TLS, `DISABLED` in plain text, and `VERIFY_CA` and `VERIFY_IDENTITY` refuse the certificate. | `with_no_ssl_mode_tls_is_used_when_offered`, `ssl_mode_required_connects_with_tls`, `ssl_mode_disabled_connects_in_plain_text`, `ssl_mode_verify_ca_and_verify_identity_refuse_an_untrusted_server` |
| MYD-12 | `axa-mysql-diesel` | The session settings, as MYX-15 says, run by `mysql_async` on each new connection and after a reset. | `session_settings_become_one_set_statement`, `every_connection_starts_with_the_session_settings` |
| MYT-1 | `axa-mysql-toasty` | `PoolConfig`'s `Debug` text leaves out the URL. | `debug_text_leaves_out_the_connection_string` |
| MYT-2 | `axa-mysql-toasty` | `quote_identifier` puts a plain lower-case identifier in backticks, and refuses anything else. | `identifiers_are_quoted`, `unsafe_identifiers_are_refused` |
| MYT-3 | `axa-mysql-toasty` | An error that is not from the database is not a unique violation, and has no error number or `SQLSTATE`. | `errors_that_are_not_from_the_database_are_not_unique_violations` |
| MYT-4 | `axa-mysql-toasty` | `connect` checks that the database answers, and fails on one that does not. | `connect_checks_the_database_answers` |
| MYT-5 | `axa-mysql-toasty` | Migrations apply once, and `pending` names the rest. A row read back in a shape it does not have, such as a table name that is not text or a migration id that is not a number, is an error, not skipped. | `migrations_apply_once_and_pending_names_the_rest`, `rows_of_the_wrong_shape_are_errors_and_not_skipped` |
| MYT-6 | `axa-mysql-toasty` | `truncate` refuses an unsafe name before anything is emptied, empties tables that a foreign key joins, and leaves foreign key checks on, after a statement that failed too. Once started, it runs to the end even if the caller stops waiting, and the connection it used is closed, as for MYT-8. | `truncate_empties_tables_and_refuses_unsafe_names`, `a_truncate_no_one_waits_for_still_turns_foreign_key_checks_on` |
| MYT-7 | `axa-mysql-toasty` | A duplicate is a unique violation, with error number `1062` and `SQLSTATE` `23000`. | `a_duplicate_is_a_unique_violation` |
| MYT-8 | `axa-mysql-toasty` | `dangerously_recreate` drops every table and view in `DATABASE()`, those no migration makes among them, and rebuilds from the first migration, leaving foreign key checks on. | `dangerously_recreate_rebuilds_from_the_first_migration` |
| MYT-9 | `axa-mysql-toasty` | The URL's `ssl-mode` asks for TLS: `REQUIRED` connects over TLS, and `VERIFY_CA` refuses a certificate no trusted root signs. `connect` installs `aws-lc-rs` as the process's `rustls` provider unless one is installed, so a build that has `ring` too does not panic. | `ssl_mode_in_the_url_asks_for_tls` |
| MYT-10 | `axa-mysql-toasty` | The session settings, as MYX-15 says, set on each connection before its first operation, as Toasty's MySQL driver has no hook for a new connection. | `session_settings_become_one_set_statement`, `every_connection_starts_with_the_session_settings` |
| MYT-11 | `axa-mysql-toasty` | The pool's driver hands Toasty's calls on to Toasty's own, as TOA-7 says. | `the_pool_hands_its_drivers_schema_and_url_on` |
| SLX-1 | `axa-sqlite-sqlx` | `PoolConfig`'s `Debug` text leaves out the URL, and its pool settings reach the sqlx options. | `debug_text_leaves_out_the_connection_string`, `pool_settings_reach_the_options` |
| SLX-2 | `axa-sqlite-sqlx` | A URL not starting with `sqlite:` is refused, and a missing file is not created unless the URL says `?mode=rwc`. | `a_url_that_is_not_sqlite_is_refused`, `a_missing_file_is_not_created_unless_asked` |
| SLX-3 | `axa-sqlite-sqlx` | `connect` and `ping` work, and every connection has `foreign_keys` on, a five-second `busy_timeout`, and WAL for a file. | `every_connection_has_foreign_keys_wal_and_a_busy_timeout` |
| SLX-4 | `axa-sqlite-sqlx` | A `sqlite::memory:` pool is one database shared by its connections, with foreign keys on and SQLite's memory journal. Its connections are never closed for being idle or old, as the database goes with the last one. | `an_in_memory_pool_is_one_database_with_foreign_keys_on`, `an_idle_in_memory_database_keeps_its_tables` |
| SLX-5 | `axa-sqlite-sqlx` | `migrate` applies every migration once, `pending` names those not applied in order and is empty once `migrate` has run, and `revert` undoes the newest `steps`, or all of them. | `migrations_apply_revert_and_list_what_is_pending` |
| SLX-6 | `axa-sqlite-sqlx` | `is_unique_violation` is true for a duplicate under a unique constraint or primary key, and false for a foreign key violation, a missing table, or an error not from the database. | `a_duplicate_is_a_unique_violation_and_other_errors_are_not`, `errors_that_are_not_from_the_database_are_not_unique_violations` |
| SLX-7 | `axa-sqlite-sqlx` | `quote_identifier` double-quotes a plain lower-case identifier and refuses anything else. | `identifiers_are_quoted`, `unsafe_identifiers_are_refused`, `quote_all_fails_on_any_bad_name` |
| SLX-8 | `axa-sqlite-sqlx` | `truncate` empties tables and restarts their autoincrement counters, and an empty list is not an error. | `truncate_empties_tables_and_restarts_their_counters` |
| SLX-9 | `axa-sqlite-sqlx` | `truncate` refuses a name that is not a plain identifier before anything is emptied. | `truncate_refuses_an_unsafe_name_before_emptying_anything` |
| SLX-10 | `axa-sqlite-sqlx` | `truncate` runs in one transaction with foreign keys checked at commit: tables listed together empty in any order, and a table still referenced from one not listed fails and changes nothing. | `truncate_keeps_foreign_keys_whatever_the_order` |
| SLX-11 | `axa-sqlite-sqlx` | `dangerously_recreate` drops every table and view but SQLite's own, virtual tables with their shadow tables among them, with foreign keys off, then migrates from the first migration, and leaves the connection it used with foreign keys on. | `dangerously_recreate_rebuilds_from_the_first_migration` |
| SLX-12 | `axa-sqlite-sqlx` | One function taking `impl Into<Db>` serves the pool and a transaction, in a future that can be spawned. | `one_function_serves_the_pool_and_a_transaction` |
| SLO-1 | `axa-sqlite-seaorm` | `PoolConfig`'s `Debug` text leaves out the connection string, and its pool settings reach `SeaORM`'s options. | `debug_text_leaves_out_the_connection_string`, `pool_settings_reach_the_options`, `the_default_timeouts_suit_a_real_database` |
| SLO-2 | `axa-sqlite-seaorm` | `quote_identifier` puts a plain lower-case identifier in double quotes and refuses anything else. A table name read from `sqlite_schema` is quoted with its double quotes doubled. | `identifiers_are_quoted_and_unsafe_ones_refused`, `any_name_read_from_the_schema_is_quoted_safely` |
| SLO-3 | `axa-sqlite-seaorm` | Every connection of the pool has foreign keys on and the busy timeout, and a file uses WAL. An in-memory database is shared by the pool's connections. Its connections are never closed for being idle or old, as the database goes with the last one. | `every_connection_has_foreign_keys_wal_and_a_busy_timeout`, `an_in_memory_database_is_shared_by_the_pools_connections`, `in_memory_urls_are_told_from_files`, `an_in_memory_database_keeps_its_connections` |
| SLO-4 | `axa-sqlite-seaorm` | `connect` does not make a missing file unless the URL asks with `?mode=rwc`. | `a_missing_file_is_not_made_unless_the_url_asks` |
| SLO-5 | `axa-sqlite-seaorm` | `ping` answers, `pending` names the unapplied migrations in order and is empty once `migrate` has run, and `revert` undoes the last `steps`. | `migrations_apply_revert_and_list_what_is_pending` |
| SLO-6 | `axa-sqlite-seaorm` | A duplicate under a unique constraint or primary key is a unique violation. A foreign key violation, or an error not from the database, is not. | `a_duplicate_is_a_unique_violation`, `errors_that_are_not_from_the_database_are_not_unique_violations` |
| SLO-7 | `axa-sqlite-seaorm` | `truncate` refuses a name that is not a plain identifier before anything is emptied. | `truncate_refuses_an_unsafe_name_before_emptying_anything` |
| SLO-8 | `axa-sqlite-seaorm` | `truncate` empties the tables in one transaction with foreign key checks deferred, so they can be listed in any order, fails and empties nothing while a row elsewhere still refers to one, and starts their `AUTOINCREMENT` again at 1. | `truncate_empties_tables_in_any_order_and_restarts_their_ids` |
| SLO-9 | `axa-sqlite-seaorm` | `dangerously_recreate` drops every table and view but SQLite's own, virtual tables with their shadow tables among them, including ones no migration made, applies every migration from the start, and leaves foreign keys on. | `dangerously_recreate_rebuilds_from_the_first_migration` |
| SLO-10 | `axa-sqlite-seaorm` | Table names are pluralised snake case, and reference columns are `<singular parent>_id`. | `table_names_are_pluralised_snake_case`, `reference_columns_are_singular` |
| SLO-11 | `axa-sqlite-seaorm` | `create_table` adds `created_at` and `updated_at`, required and set to the time of the insert. | `schema_helpers_against_sqlite` |
| SLO-12 | `axa-sqlite-seaorm` | A reference in `create_table` adds a required column whose key cascades on delete, and a `?` suffix makes it nullable with `ON DELETE SET NULL`. SQLite keeps no name for the key. | `schema_helpers_against_sqlite` |
| SLO-13 | `axa-sqlite-seaorm` | `add_column` and `remove_column` add and remove a nullable column. SQLite refuses, with an error, a unique column, and a required column without a default once the table has rows. | `schema_helpers_against_sqlite` |
| SLO-14 | `axa-sqlite-seaorm` | `query::condition` builds the same conditions on SQLite as on Postgres. | `eq_and_ne_compare_values`, `ordering_comparisons_use_their_operators`, `null_checks_use_is_null`, `membership_lists_every_value`, `contains_wraps_the_text_in_wildcards`, `several_conditions_must_all_hold`, `an_empty_condition_filters_nothing`, `with_accepts_a_seaorm_condition` |
| SLO-15 | `axa-sqlite-seaorm` | It is not published while the `libsqlite3-sys` sqlx builds has RUSTSEC-2026-0459. | The release checklist |
| SLO-16 | `axa-sqlite-seaorm` | Each `ColType` makes the column it names in SQLite: `PkAuto` is an `integer` primary key with `AUTOINCREMENT`, and a date, time, UUID, or JSON column is text, under a type name that says which. | `each_column_type_makes_the_column_it_names` |
| SLO-17 | `axa-sqlite-seaorm` | `truncate_table` deletes every row of one entity's table and leaves every other table as it was. | `truncate_table_empties_its_entitys_table_and_leaves_the_rest` |
| SLD-1 | `axa-sqlite-diesel` | `PoolConfig`'s `Debug` text leaves out the URL. | `debug_text_leaves_out_the_url` |
| SLD-2 | `axa-sqlite-diesel` | `quote_identifier` wraps a plain lower-case identifier in double quotes and refuses anything else, and a list with any refused name is refused whole. | `identifiers_are_quoted`, `unsafe_identifiers_are_refused`, `quote_all_fails_on_any_bad_name` |
| SLD-3 | `axa-sqlite-diesel` | An error that is not from the database is not a unique violation, and a violated check constraint is not one either. | `errors_that_are_not_from_the_database_are_not_unique_violations`, `a_duplicate_is_a_unique_violation` |
| SLD-4 | `axa-sqlite-diesel` | A duplicate under a unique constraint is a unique violation. | `a_duplicate_is_a_unique_violation` |
| SLD-5 | `axa-sqlite-diesel` | URLs are `sqlite://path`, `sqlite:path`, or `sqlite::memory:`, handed to SQLite as a `file:` URI with their query parameters; any other URL is refused with `Error::InvalidUri` before anything is opened. | `sqlite_urls_become_file_uris`, `urls_that_are_not_sqlite_are_refused`, `a_url_that_is_not_sqlite_is_refused` |
| SLD-6 | `axa-sqlite-diesel` | `connect` opens a file and `ping` answers; a file that cannot be opened is an error from `connect`. | `connect_and_ping_open_a_file`, `a_file_that_cannot_be_opened_is_an_error` |
| SLD-7 | `axa-sqlite-diesel` | Every connection has foreign keys on and the configured busy timeout, and a file is in WAL mode; memory is not put in WAL. A busy timeout too large for SQLite is capped. | `every_connection_has_foreign_keys_wal_and_a_busy_timeout`, `foreign_keys_are_enforced`, `only_files_get_wal`, `a_huge_busy_timeout_is_capped` |
| SLD-8 | `axa-sqlite-diesel` | `sqlite::memory:` gives each pool one database shared by all its connections, and no other pool's. | `each_memory_url_names_a_database_of_its_own`, `an_in_memory_database_is_shared_by_its_pool_and_no_other` |
| SLD-9 | `axa-sqlite-diesel` | `migrate` applies what is pending and returns how many ran, nothing the second time; `pending` names the unapplied migrations in order, and is empty once `migrate` has run. | `migrate_and_pending_name_what_is_left` |
| SLD-10 | `axa-sqlite-diesel` | `revert` undoes only the newest `steps` migrations, stops at the start, and `migrate` restores them. | `revert_undoes_the_newest_steps_and_stops_at_the_start` |
| SLD-11 | `axa-sqlite-diesel` | `truncate` deletes every row of the named tables, in any order, and resets their `AUTOINCREMENT` counters; no tables is not an error. | `truncate_empties_tables_and_resets_their_counters` |
| SLD-12 | `axa-sqlite-diesel` | `truncate` fails and deletes nothing when a table left out still references a deleted row, and leaves the connection usable. | `truncate_refuses_to_leave_a_reference_dangling` |
| SLD-13 | `axa-sqlite-diesel` | `truncate` refuses a name `quote_identifier` refuses before anything is deleted. | `truncate_refuses_an_unsafe_name_before_deleting_anything` |
| SLD-14 | `axa-sqlite-diesel` | `dangerously_recreate` drops every table and view other than SQLite's own, including ones no migration made, migrates from the first migration, works a second time, and leaves foreign keys on. | `dangerously_recreate_rebuilds_from_the_first_migration` |
| SLD-15 | `axa-sqlite-diesel` | `dangerously_recreate` refuses a table name `quote_identifier` refuses and drops nothing. | `dangerously_recreate_refuses_a_name_it_cannot_quote_and_drops_nothing` |
| SLD-16 | `axa-sqlite-diesel` | A pool that is all in use answers a caller with an error within its `wait_timeout`, and serves again once a connection is returned. | `a_pool_that_is_all_in_use_answers_with_an_error_in_time` |

### 4.21.1 SQL Server

`axa-mssql`, the `mssql` feature, has the shape of the other database crates, over the
`mssql` driver and a `deadpool` pool, with migrations of its own. Its tests need
`AXA_TEST_MSSQL_URL`, an ADO.NET connection string to a database they may empty.

| Id | Requirement | Test |
|---|---|---|
| MSS-1 | No C database library, ODBC, or other TLS stack is linked: TLS is `rustls` on `aws-lc-rs`, whose AWS-LC is C. | `cargo tree -p axa-mssql -e normal` shows no `openssl`, `native-tls`, or `odbc` |
| MSS-2 | The `Debug` text of `PoolConfig` and of the pool leaves the connection string out, and neither an unreadable string's error nor a refused login quotes its password. | `debug_text_leaves_out_the_connection_string`, `a_bad_connection_string_is_refused_without_its_password`, `a_wrong_password_is_an_error_that_leaves_the_password_out` |
| MSS-3 | A connection string is ADO.NET, or JDBC under `jdbc:` in any case, and `command_timeout` reaches the driver. | `ado_and_jdbc_strings_are_read`, `the_command_timeout_reaches_the_driver` |
| MSS-4 | A name reaches SQL only through `quote_identifier`, which puts a plain lower-case identifier of up to 128 characters in brackets and refuses anything else. | `identifiers_are_quoted_with_brackets`, `unsafe_identifiers_are_refused`, `quote_all_fails_on_any_bad_name` |
| MSS-5 | Every new connection runs the session settings as one batch: `XACT_ABORT ON` unless `xact_abort` is off, and `LOCK_TIMEOUT` when `lock_timeout_ms` is set. `truncate` leaves them as they were. | `session_settings_become_one_batch`, `every_connection_starts_with_the_session_settings_and_truncate_keeps_them` |
| MSS-6 | A connection goes back into use with any transaction a caller left open rolled back. | `a_transaction_left_open_is_rolled_back_before_the_connection_is_used_again` |
| MSS-7 | A server that sends nothing for `command_timeout` fails the query with a timed-out I/O error, and the next caller gets a connection that works. `migrate` and `revert` run on a connection of their own, beside the pool's, with no `command_timeout`. | `a_stalled_server_fails_the_query_and_the_pool_drops_the_connection`, `a_migration_outlasts_the_command_timeout` |
| MSS-8 | A pool that is all in use answers with an error within `wait_timeout`, a closed pool fails `ping`, and each, like a server that cannot be reached, is unavailable. | `a_pool_that_is_all_in_use_answers_with_an_error_in_time`, `a_closed_pool_fails_its_ping`, `an_unreachable_server_is_unavailable` |
| MSS-9 | A list of migrations is refused unless each version is above zero and the one before, and each description is 1 to 200 characters with no control character. A line holding only `GO` splits a migration into batches. A migration's checksum is the 64-bit FNV-1a of its `up` text. | `a_list_of_migrations_that_cannot_run_is_refused`, `a_migration_splits_on_go_lines_only`, `a_checksum_follows_the_up_text_only`, `a_migration_names_itself_and_may_have_a_down` |
| MSS-10 | `migrate` applies each pending migration once, in order, every batch of it, and returns how many ran; `pending` names those not applied; `revert` undoes the newest `steps`, stopping at the start. | `migrations_apply_revert_and_list_what_is_pending` |
| MSS-11 | A migration changed after it was applied stops `migrate` and `revert`. One applied and missing from the list, as during a rolling deploy, is left alone by `migrate`, and stops `revert`, as does one with no `down`. | `a_migration_changed_after_it_ran_is_refused_and_one_gone_from_the_list_is_left`, `a_changed_migration_is_found_and_one_left_out_is_not` |
| MSS-12 | A migration that fails is rolled back whole, its earlier batches included, is not recorded, and lets the migration lock go. | `a_failed_migration_is_rolled_back_whole_and_not_recorded` |
| MSS-13 | Services migrating together all succeed, and each migration runs once, under SQL Server's application lock. | `services_booting_together_all_migrate_and_each_migration_runs_once` |
| MSS-14 | `violation` names a unique constraint or index (2627, 2601), a foreign key from either end and a check (547, told apart by the constraint's kind), and a missing value (515); `is_unique_violation` holds for the first only. None of them, and no error from the client itself, is unavailable. | `each_broken_constraint_is_named_and_none_is_unavailable`, `errors_from_the_client_are_neither_violations_nor_unavailable` |
| MSS-15 | `is_unavailable` holds for a lost connection, failed TLS, a redirect, and SQL Server's numbers for a read-only or unreadable database, one not open, a server shutting down or paused, and Azure SQL busy or throttled; not for a deadlock or lock timeout. `Error::is_unavailable` holds too for any pool failure. | `a_lost_connection_or_failed_tls_is_unavailable`, `the_unavailable_numbers_are_ones_that_pass`, `a_write_to_a_read_only_database_is_unavailable` |
| MSS-16 | `truncate` empties the named tables in one transaction, in any order the foreign keys between them allow, and restarts each identity column at its first value, one that never handed out a value included. No tables is not an error. | `truncate_empties_tables_in_any_order_and_restarts_their_ids` |
| MSS-17 | `truncate` refuses an unsafe name before anything is emptied, and fails and empties nothing while a row in a table not named refers to one in them. | `truncate_refuses_to_leave_a_reference_dangling_and_empties_nothing` |
| MSS-18 | `dangerously_recreate` drops every table in the default schema, whatever refers to it and whatever no migration made, with its views, procedures, functions, sequences, synonyms, and types, and migrates from the first migration. | `dangerously_recreate_drops_every_table_and_migrates_from_nothing` |

### 4.22 Uploads

Behind the `upload` feature.

| Id | Requirement | Test |
|---|---|---|
| UPL-1 | `upload::read` keeps text fields in memory and writes each file to a temporary file, deleted when its `File` drops, with its cleaned file name (FMT-6) and its declared media type, lower case without parameters, or `application/octet-stream`. `Upload::field` and `Upload::file` find the first part of a name. `File::persist` keeps a file at a path, past its upload, and one it cannot keep there is `Error::IO`, its temporary file still deleted. | `fields_are_kept_and_files_spooled_to_temporary_files`, `a_field_and_a_file_are_found_by_name_and_a_kept_file_outlives_its_upload`, `a_file_that_cannot_be_kept_there_is_an_io_error` |
| UPL-2 | Past any of `Limits`' total, file, text field, text in memory, part count, or file count, it is `413`, code `payload_too_large`, as the bytes arrive. The `detail` names the limit and quotes nothing sent. | `each_limit_is_a_413_that_names_the_limit_and_quotes_nothing` |
| UPL-3 | With `Limits::accept`, a file of a type not listed is `415`, code `unsupported_media_type`, compared without case or parameters. | `a_file_of_a_type_not_accepted_is_a_415` |
| UPL-4 | A part with no name or one over 128 bytes, a text field that is not UTF-8, or a body that is not valid multipart is `400`, code `bad_request`. The body limit still applies, as `413`. | `a_part_with_no_usable_name_or_text_that_is_not_utf8_is_a_400`, `the_body_limit_still_applies_and_a_broken_body_is_a_400` |

### 4.23 Outbound HTTP

`axa-http-client`, the `http-client` feature, is for a request to a URL that someone
other than the service chose: a webhook receiver, an avatar, a link preview, an import.

**Threat model.** The attacker chooses a URL, or controls the DNS or the server a URL
names, and wants the service to reach somewhere only the service can: the cloud metadata
service at `169.254.169.254` or `fd00:ec2::254`, which hands out credentials; a database,
cache, or admin page on the private network or on loopback; or a host that trusts the
service's address. The attacker may write an address in any form the URL standard reads,
give a name that resolves to a private address or to one only some of the time, or
answer with a redirect to any of these. Out of scope: a service that lists a private
range in `allow_nets`, as it then means to reach it; reaching a public host the attacker
names, which the allow-list is for; a service that takes `reqwest`'s own client back out
of a request and sends another URL with it; and a response body's contents, which the
service must treat as untrusted.

**Defence.** Every address is checked where the connection is made, not only in the
URL. A name goes through the client's own resolver, which keeps only allowed addresses,
and the connection goes only to those, so a name that answers otherwise a moment later
changes nothing. An address in the URL, which no resolver sees, is checked before
sending, and every redirect is checked again. No proxy is used, as a proxy would make
the connection for it.

| Id | Requirement | Test |
|---|---|---|
| OUT-1 | `is_public` is false for every IPv4 and IPv6 range IANA keeps for this network, private use, carrier-grade NAT, loopback, link-local, IETF protocol assignments, documentation, benchmarking, 6to4 relays, multicast, reserved use, and broadcast, and for IPv6 outside `2000::/3`. An IPv4 address inside IPv6, mapped, NAT64, or 6to4, is judged as that IPv4 address, and Teredo is refused. An ISATAP address is public only if both the IPv4 address inside it and its own prefix are. | `only_public_addresses_are_public`, `isatap_ipv6_and_bracketed_allow_hosts_are_handled`, `only_global_unicast_ipv6_outside_its_special_ranges_is_public` |
| OUT-2 | An address in a URL is refused before sending unless it is public or in an `allow_nets` range, in every form the URL standard reads, such as decimal, hexadecimal, octal, short, and bracketed IPv6. | `an_address_in_the_url_is_checked_in_every_form_it_can_take`, `an_allowed_range_may_be_reached_and_no_other`, `a_range_holds_its_addresses_and_ipv4_inside_ipv6` |
| OUT-3 | A host name's addresses are looked up by the client, which connects only to those allowed, and fails with `Refused::NoAddress` when none is. `refusal` finds the reason in the error from `send`. | `loopback_is_refused_by_address_and_by_name`, `an_allowed_range_is_reached` |
| OUT-4 | Only `https`, and `http` unless `https_only`, are sent. The built client keeps the builder's `user_agent`, `connect_timeout`, and `timeout`. `allow_hosts` limits hosts to those listed, exactly or under a `*.` name, without case or a trailing dot. | `the_scheme_and_the_allow_list_are_checked`, `the_builders_settings_reach_the_client_it_builds` |
| OUT-5 | Every redirect is checked as the first URL is, one from `https` to `http` is refused, and past `max_redirects`, 5 by default, it is `Refused::TooManyRedirects`. With 0 it follows none, and a redirect to a scheme other than `http` and `https` is not followed. | `every_redirect_is_checked`, `a_redirect_is_checked_and_never_downgrades_or_runs_on` |
| OUT-6 | `bytes_limited` refuses a body past its limit as the bytes arrive, whether or not it has a `content-length`. | `a_body_is_refused_past_its_limit_with_or_without_a_length` |
| OUT-7 | TLS runs on rustls with aws-lc-rs, which `build` installs as the process's provider unless one is installed already, and checks certificates against the system's trust store. With `post-quantum-cryptography` it prefers the hybrid (SRV-23). | `a_client_builds_on_aws_lc_rs_with_no_provider_installed_and_again_after` |

### 4.24 Mail

`axa-mail`, the `mail` feature, sends mail over `lettre`, through a transport a URL
names. It does not queue mail: `send` waits for the server, and a failure is the
caller's, so a service sends from a job. Nothing in it logs a message or an address.
Its tests are in `cargo test`, the SMTP one against a small server on a local port.

| Id | Requirement | Test |
|---|---|---|
| MAIL-1 | `Mailer::from_url` reads `smtps://`, `smtp://` with `tls=required`, `smtp://` with `tls=opportunistic` or none, `file://`, and `memory:`. Anything else is `Error::Url`. | `a_url_names_its_kind_of_transport` |
| MAIL-2 | With `production`, SMTP in the clear or with `tls=opportunistic`, and the file and memory transports, are `Error::Refused`. URL fragments and percent-encoded or repeated `tls` parameters cannot bypass TLS enforcement. Neither an error nor a mailer's `Debug` text quotes the URL, which may hold a password. | `production_refuses_mail_without_tls_or_that_reaches_no_one` |
| MAIL-3 | `Mailer::memory` gives a mailer and the `Outbox` it keeps each message in, with the envelope's sender and recipients, the subject, and the whole message. Clones of the mailer share it, and `take` empties it. | `the_memory_transport_keeps_each_message_for_a_test` |
| MAIL-4 | The file transport writes one `.eml` file per message into its directory. | `the_file_transport_writes_one_file_per_message` |
| MAIL-5 | The SMTP transport sends the envelope and the message to the server. | `the_smtp_transport_sends_to_the_server` |
| MAIL-6 | `Mailer::outbox` gives a memory mailer's `Outbox`, made by `Mailer::memory` or from `memory:`, and `None` for any other. | `a_memory_mailer_from_a_url_hands_its_outbox_to_a_test` |
| MAIL-7 | `Mailer::ping`, for a readiness check, connects to the SMTP server and sends `NOOP`, failing with `Error::Smtp`, whose source is the cause unless the server answered (MAIL-10), when it cannot. The file and memory transports always answer. | `ping_says_whether_the_transport_can_be_reached` |
| MAIL-8 | `axa-mail` | A file transport that cannot write is `Error::File`, whose source is the cause and whose text quotes it. An address or message that cannot be built is `Error::Message`, and a URL that is no transport is `Error::Url`, neither with a source. A mailer's `Debug` text names only its kind of transport. | `a_file_that_cannot_be_written_says_so_and_keeps_its_cause`, `an_address_or_message_that_cannot_be_built_is_a_message_error_with_no_source` |
| MAIL-9 | `axa-mail` | `Error::is_transient` is true for a failure that may pass if sent again later: a `4xx` answer, a timeout, a server that cannot be reached, or one that hung up or answered out of step part way. A `5xx` refusal, a TLS failure, a message that cannot be built, a bad URL, and the file transport's failures are not. `address_is_safe` accepts one plain address, a local part and a domain around one `@` within 254 bytes, and refuses a space, a control character, and `,` `;` `<` `>` `"` `(` `)`, so text that would add a header or a recipient is refused. | `a_failure_says_whether_sending_again_later_may_work`, `a_conversation_that_breaks_off_may_be_tried_again`, `only_one_plain_address_is_safe` |
| MAIL-10 | `axa-mail` | `Error::Smtp` shows a refusal's code and never what the server said, which often quotes the recipient's address, in its message, its `Debug` text, or its source. A service that needs the words matches the error. | `a_refusal_shows_its_code_and_never_the_servers_words`, `an_answer_that_is_not_smtp_is_said_to_be_so_and_not_quoted` |
| MAIL-11 | `axa-mail` | An SMTP conversation, once started by `send` or `ping`, runs to its end in a task of its own, even if the caller stops waiting, so the message may still go and the next one is not handed a connection left part way. One the runtime's shutdown cut off is `Error::Stopped`, which is transient. | `a_send_no_one_waits_for_does_not_spoil_the_next` |

### 4.25 Object storage

`axa-storage-with-apache-arrow-and-aws`, the `storage` feature, keeps objects through
Apache Arrow's `object_store`, on S3, on local disk, or in memory, as a URL names. S3 is
configured from the `AWS_` variables `object_store` reads. Its tests are in `cargo test`:
the local and memory stores read and write real objects, and S3 signing needs no
network. S3's own reads and writes are `object_store`'s, and are not tested here.

| Id | Requirement | Test |
|---|---|---|
| STO-1 | `Key::new` refuses an empty key or segment, a `.` or `..` segment, a leading or trailing `/`, a `\`, a control character, any `%` (preventing percent-encoding normalization differences), and more than 1024 bytes, and every operation takes a `Key`. | `a_key_cannot_climb_out_or_mean_two_things` |
| STO-2 | `Storage::from_url` reads `s3://bucket` with an optional prefix, `file:///directory`, and `memory:`, and anything else is `Error::Url`. With `production`, memory, and S3 with an `http://` endpoint (`AWS_ENDPOINT_URL` or `AWS_ENDPOINT_URL_S3`) or any truthy `allow_http` (`true`, `1`, `yes`, `on`, `y`), are `Error::Refused`, and so is S3 with `AWS_ALLOW_INVALID_CERTIFICATES` on. | `production_refuses_memory_and_s3_over_plain_http`, `an_s3_url_names_its_bucket_and_a_prefix_that_cannot_climb_out`, `production_refuses_s3_with_its_certificate_unchecked` |
| STO-3 | `put` writes an object whole, replacing what was there: the local store syncs the bytes to the disk before the object takes its name, so a power cut leaves the old object or the new one. `get_limited` reads one, `None` when it is missing and `Error::TooLarge` past its limit — checked both from metadata and while streaming chunks. `head` gives its size, and `delete` removes it, a missing object being no error. | `the_memory_store_reads_and_writes`, `the_local_store_reads_and_writes_inside_its_directory`, `s3_round_trip_under_a_prefix_and_through_signed_urls` |
| STO-4 | The local store keeps every object under its directory, refuses symlinks inside its directory, writes nowhere beside it (also when a symlink is put there while it works, and for up to 255-byte component names via short `#stage#` temp files): it opens the directory once, and each name in a key from the open directory above it, following no symlink. It reads regular files only, names files as `object_store` does, and needs Unix: elsewhere `Storage::local` fails. The raw `Storage::store` is not covered, nor are hard links. | `the_local_store_reads_and_writes_inside_its_directory`, `the_local_store_refuses_symlinks_inside_its_directory`, `the_local_store_stays_inside_while_a_directory_is_swapped_for_a_symlink`, `the_local_store_keeps_to_the_directory_it_opened`, `the_local_store_keeps_object_stores_names_and_reads_only_files`, `local_store_writes_and_replaces_max_length_path_components` |
| STO-5 | On S3, `presigned_get` and `presigned_put` sign an `https` URL for one object, under the store's prefix, that expires after the time given and holds no secret. The local and memory stores answer `Error::NotSupported`. | `s3_signs_a_url_for_one_object_for_a_time`, `s3_round_trip_under_a_prefix_and_through_signed_urls`, `the_memory_store_reads_and_writes` |
| STO-6 | S3 is reached over rustls with aws-lc-rs, as the other crates build it. `from_url` installs it as the process-wide provider when none is installed, and `install_provider` does for a store a service builds itself, so a failed TLS connection is an error and never a panic. `install_ring_provider` is its deprecated former name. | `s3_over_tls_with_no_server_is_an_error_and_not_a_panic` |

### 4.26 Operator routes

`axa::operator`, always included, guards routes for operators and tools, such as an
admin page, with one static credential rather than a signed-in user.

| Id | Requirement | Test |
|---|---|---|
| OPR-1 | `protect` answers any path under its router only for an `authorization` header carrying one of the `Operator`'s credentials, its scheme in any case. Anything else — including unmatched paths under the protected prefix, preventing route enumeration — is a `401` problem, code `unauthorized`, quoting nothing sent, with a `WWW-Authenticate` header for each scheme accepted. Authenticated requests to unmatched paths under it receive `404`, and routes outside the router are untouched. | `only_the_token_passes_and_the_rest_of_the_app_is_open`, `a_path_matching_no_operator_route_is_the_apps_404`, `basic_credentials_pass_and_both_schemes_are_offered` |
| OPR-2 | A credential is compared against each one held, each in time that depends only on the held one's length. | `a_comparison_of_a_different_length_is_unequal` |
| OPR-3 | `Operator::bearer` refuses a token under 32 bytes, over 1024, or with a byte that is not visible ASCII, and `Operator::basic` an empty user, one with a `:`, a password under 16 bytes, or a control character. `Debug` shows how many of each scheme it holds, never a credential. | `a_weak_credential_is_refused_at_boot`, `debug_output_hides_the_credentials`, `base64_matches_the_standard_alphabet_and_padding` |

### 4.27 API tokens

`axa-api-tokens`, the `api-tokens` feature, issues and checks opaque API tokens. It
keeps no table: a service stores each `Record` itself, finds it by the token's id, and
answers every refusal with the same `401`.

| Id | Requirement | Test |
|---|---|---|
| TOK-1 | `issue` makes `<prefix>_<id>_<secret>`, the id 32 hex digits and the secret 62 with 244 random bits, and gives the SHA-256 hash of the secret to store. Its `Debug` shows the id and hash, never the token. | `an_issued_token_has_the_prefix_and_only_its_hash_is_kept`, `a_secret_has_the_randomness_of_two_uuids` |
| TOK-2 | `Record::verify` passes only the token issued with the record, comparing in constant time, and then refuses a revoked record and one past its expiry. `Verified::allows` holds only the record's scopes. | `a_token_verifies_against_its_own_record_only`, `a_revoked_or_expired_token_is_refused` |
| TOK-3 | `Verified::record_use` is true when the token was never used or last recorded a minute ago or more. | `last_use_is_recorded_at_most_once_a_minute` |
| TOK-4 | `parse` and `parse_bearer` take only a token under the given prefix in its exact form, and a prefix or scope only in its short code form. | `only_a_well_formed_token_under_the_prefix_parses`, `prefixes_and_scopes_are_short_codes` |

## 5. Verification

CI runs all of this on every push, in `.github/workflows/ci.yml`, on the minimum supported
Rust, 1.99, which it sets with `RUSTUP_TOOLCHAIN` over the 1.101.0 that `rust-toolchain.toml`
pins. `make ci-minimum-supported-rust-version` checks every target on 1.99 and 1.100 locally.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --all-targets --features queue -- -D warnings
cargo clippy --all-targets --features postgres-sqlx -- -D warnings
cargo clippy --all-targets --features postgres-seaorm -- -D warnings
cargo clippy --all-targets --features postgres-diesel -- -D warnings
cargo clippy --all-targets --features postgres-toasty -- -D warnings
cargo clippy --all-targets --features mysql-sqlx -- -D warnings
cargo clippy --all-targets --features mysql-seaorm -- -D warnings
cargo clippy --all-targets --features mysql-diesel -- -D warnings
cargo clippy --all-targets --features mysql-toasty -- -D warnings
cargo clippy --all-targets --features sqlite-sqlx -- -D warnings
cargo clippy --all-targets --features sqlite-seaorm -- -D warnings
cargo clippy --all-targets --features sqlite-diesel -- -D warnings
cargo clippy -p axa-transactional-outbox --all-targets --features encryption -- -D warnings
cargo clippy -p axa-transactional-outbox --all-targets --features seaorm -- -D warnings
cargo check --lib -p axa --features <each feature, one at a time>   # no dev-dependency to hide a gap
cargo check --lib -p axa-test --features paseto
cargo check --lib -p axa-test --features postgres-sqlx
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo +stable clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo test --release -p axa-environment
cargo test --features queue
cargo test --features postgres-sqlx
cargo test --features <each other database feature, one at a time>   # tests built for that database alone
cargo test --doc --features idempotency,paseto
cargo test --workspace --all-features
cargo test --lib tls::                          # --all-features tests with the hybrid preferred; this, without
cargo test -p axa-http-client --test tls        # the same, for the HTTP client
cargo tree -p axa --features <all but keycloak,paseto,postgres-toasty>   # must show no ring
cargo tree --workspace --all-features -e features -i sqlx-core   # must show no _tls-rustls-ring
cargo doc --workspace --no-deps --all-features
cargo doc --no-deps -p axa                      # no features: a doc link to a gated item breaks
cargo tree -p axa-postgres-diesel --all-features -e normal   # must show no C database library
cargo tree -e normal -p axa --features queue,postgres-sqlx,outbox,idempotency,ratelimit,cursor-pagination,openapi   # must show no chrono
cargo tree -e normal -p axa-postgres-job-queue   # must show no chrono
AXA_TEST_DB_URL=postgres://... cargo test --features queue -- --ignored
AXA_TEST_DB_URL=postgres://... cargo test --all-features --test main -- --ignored --test-threads=1 constraint_errors::
AXA_TEST_DB_URL=postgres://... cargo test --features postgres-sqlx --test main -- --ignored row_security::
AXA_TEST_DB_URL=postgres://... cargo test --all-features --test main -- --ignored --test-threads=1 stale_plan::
AXA_TEST_DB_URL=postgres://... cargo test -p axa-test --features postgres-sqlx -- --ignored
AXA_TEST_DB_URL=postgres://... cargo test --features outbox --test outbox_shutdown -- --ignored
AXA_TEST_DB_URL=postgres://... cargo test -p axa-transactional-outbox --all-features -- --ignored --test-threads=1
AXA_TEST_DB_URL=postgres://... cargo test -p axa-postgres-job-queue -- --ignored --test-threads=1
AXA_TEST_DB_URL=postgres://... cargo test -p axa-postgres-sqlx -- --ignored --test-threads=1
AXA_TEST_DB_URL=postgres://... cargo test -p axa-postgres-seaorm -- --ignored --test-threads=1
AXA_TEST_DB_URL=postgres://... cargo test -p axa-postgres-diesel -- --ignored --test-threads=1
AXA_TEST_DB_URL=postgres://... cargo test -p axa-postgres-toasty -- --ignored --test-threads=1
AXA_TEST_DB_URL=postgres://... cargo test -p axa-web-session --all-features -- --ignored --test-threads=1
AXA_TEST_DB_URL=postgres://... cargo test -p axa-idempotency-key -- --ignored --test-threads=1
AXA_TEST_DB_URL=postgres://... cargo test --features idempotency --test main -- --ignored --test-threads=1 idempotency::
AXA_TEST_MYSQL_URL=mysql://... cargo test -p axa-mysql-job-queue -- --ignored --test-threads=1
AXA_TEST_MYSQL_URL=mysql://... cargo test -p axa-mysql-sqlx -- --ignored --test-threads=1
AXA_TEST_MYSQL_URL=mysql://... cargo test -p axa-mysql-seaorm -- --ignored --test-threads=1
AXA_TEST_MYSQL_URL=mysql://... cargo test -p axa-mysql-diesel -- --ignored --test-threads=1
cargo test -p axa-sqlite-job-queue -- --ignored
AXA_TEST_MSSQL_URL='server=tcp:...;database=axa_test;...' cargo test -p axa-mssql -- --ignored --test-threads=1
AXA_TEST_MSSQL_URL='server=tcp:...;database=axa_test;...' cargo test --features mssql --test main -- --ignored broken_sql_server
AXA_TEST_MYSQL_URL=mysql://... cargo test -p axa-mysql-toasty -- --ignored --test-threads=1
AXA_TEST_MYSQL_URL=mysql://... cargo test --features mysql-sqlx,mysql-toasty --test main -- --ignored --test-threads=1 other_databases::
AXA_TEST_REDIS_URL=redis://... cargo test -p axa-redis-cache -- --ignored
AXA_TEST_S3_URL=http://KEY:SECRET@host/bucket cargo test -p axa-storage-with-apache-arrow-and-aws --test storage -- --ignored
AXA_TEST_DB_URL=postgres://... AXA_TEST_REDIS_URL=redis://... cargo test -p axa-request-rate-limit --all-features --test shared -- --ignored --test-threads=1
```

A job of its own builds and tests the examples and the service template, which are
standalone packages the workspace does not hold. The template builds against this
repository's `axa`, not the published one. The multi-tenant test runs as a role that is
not a superuser, so that row-level security applies to it. Every Rust listing in the
[quick start](../docs/quickstart/index.md) is a run of lines from `examples/basic-service`,
which `quickstart_listings_are_copied_from_the_basic_service_example` checks, so what a
newcomer types first is what this job builds and tests. The
[tutorial](../docs/tutorial/index.md) is held to `examples/todo-api` and its migration
the same way, by `tutorial_listings_are_copied_from_the_todo_api_example`. Every
variable that `Config::settings` reports is named on the
[configuration page](../docs/configuration/index.md), which
`every_setting_is_on_the_configuration_page` checks. Every `axa` requirement a page or the
service template shows names this version, which
`every_axa_requirement_shown_names_this_version` checks. Every other Rust listing under
`docs/` and `help/`, but those in the two guides that are doctests, is compiled by `bin/docs-listings`, as a module of a throwaway crate, with its
tests, against this repository's `axa`: a listing that needs a database feature names it
in a comment before its fence, one that carries on from the listing before it says so,
one that leans on a reader's own code has stand-ins in a comment the page does not show,
and a fragment marked `rust,ignore` is counted and skipped. Each requirement that
[Axa in regulated services](../help/regulated-services/index.md) cites is a row here,
which `the_regulated_services_guide_cites_only_requirements_the_spec_has` checks:

```sh
cargo clippy --all-targets -- -D warnings && cargo test    # in each of examples/*
AXA_TEST_DB_URL=postgres://... cargo test -- --ignored     # in examples/todo-api and examples/multi-tenant
cargo test --config 'patch.crates-io.axa.path="../.."'    # in templates/service-template
bin/docs-listings                                          # the listings under docs/ and help/
```

Separate jobs check what the code is built from. Actions are pinned to a commit
and images to a digest, and these must pass too:

```sh
cargo audit
cargo deny --all-features check advisories bans licenses sources
zizmor --offline .github templates/service-template/.github
gitleaks detect --source . --redact --no-banner
bin/sbom
```

`bin/sbom` writes a CycloneDX bill of materials for `axa` with every feature on, from
`Cargo.lock`, and fails if it names fewer than 100 packages. CI keeps it with the run,
and `.github/workflows/publish.yml` attaches the one for a version tag to a GitHub
release of that name, which it makes only once every crate is on crates.io.


Subcrates publish before `axa`, because it depends on them by version.
`axa-environment` has no dependencies, so it can go first. `axa-postgres-job-queue` goes before
`axa`, which its `queue` feature needs. `axa-problem` goes before
`axa-idempotency-key`, `axa-paseto-auth`, `axa-request-rate-limit`, and `axa-accepts-version-negotiation`, which depend on it.
`axa-test` depends on `axa`, so it goes after it.

All must pass before a commit is pushed or a version is published. The feature
sets are not interchangeable. The health, task, and queue tests compile
only without `sea-orm`, and the worker tests only without `sea-orm` or Toasty.
The rest of the suite runs under every set.

### Verification gaps

- **STO-3 and STO-5.** CI runs the object operations and both signed URLs against one
  S3-compatible server, RustFS, over plain `http`. Amazon S3 itself, and `https` to a
  real endpoint, are not exercised.
- **Benchmarks.** CI compiles the standalone benchmarks but does not run them.
  `bin/test-benchmarks` writes the [report](../docs/benchmarks/index.md) only from a run in
  which the middleware, primitives, and SQLite benchmarks all measured, and records the
  revision, Rust version, host, and databases. Its timings are from one machine, and
  Postgres and MySQL appear only when a run had them.

The checks and their acceptance criteria are in
[tasks T-58 and T-59](../tasks.md#worldwide-production-readiness).

### Releasing

A version breaks when a public struct gains a field, because services build these
by hand. Publish only from a commit where everything above has passed.

[`bin/publish`](../bin/publish) is the release, so that the steps which made a published
crate can be read beside its source. Nothing publishes until the owner signs a tag.
`bin/publish --tag <commit>` refuses to run unless `main` is clean, equal to
`origin/main`, and contains the commit CI passed on. It tags that commit `v` and `axa`'s
version with `git tag -s`, checks the signature against
[`.github/allowed_signers`](../.github/allowed_signers), and pushes the tag. The tag
starts [`publish.yml`](../.github/workflows/publish.yml), whose `release` environment
waits for the owner's approval and admits only `v*` tags. The job checks the signature
against the same file, that the commit is on `main` and CI's `check` passed on it, and
that the tag names `axa`'s version. It then trades GitHub's OIDC identity for a crates.io
token that lasts for the job (trusted publishing) and runs `bin/publish --ci`, which
publishes `axa-problem`, then every other subcrate, then `axa`, then `axa-test`,
skipping what is already published. No long-lived crates.io token is used, and
[`bin/trusted-publishing`](../bin/trusted-publishing) sets up each crate's
trusted-publishing settings on crates.io. Subcrates publish with `--locked`, so
`Cargo.lock` still decides every third-party version. When crates.io limits the rate of
new versions, the script waits and tries the crate again. `bin/publish --list` prints
the order and publishes nothing.
`bin/publish --local <commit>` is the fallback for a crate without trusted publishing: it
publishes from the owner's machine with their login, then signs and pushes the tag.
Where Cargo holds back versions newer than a minimum age, `--allow-publish-age` lifts
that for a local run, because `axa`, `axa-test`, and the subcrates that use
`axa-problem` depend on crates published minutes or hours earlier.
The pushed tag also starts the workflow that attaches the bill of materials.

## 6. Decided, not yet built

None.

## 7. Open questions

- **Regulated services.** Whether to serve the API viewer without a CDN, and to build
  FIPS in CI; both wait for a consumer. See the [review](regulated-services/index.md#open-and-why-each-waits).
- **Multi-tenancy.** TN-1 to TN-11 shipped in 0.13 and 0.14 (T-43 to T-53).
  Two questions remain about consuming Keycloak organization claims and detecting
  statement-mode pooling. See the [tenancy study](tenancy/index.md#open-questions).
