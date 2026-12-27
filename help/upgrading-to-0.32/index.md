# Upgrading to Axa 0.32

Set `axa = "0.32"` and, for request tests, `axa-test = "0.23"`. Services
upgrading from 0.30 should first follow the [0.31 migration guide](../upgrading-to-0.31/index.md).

## SQL Server

The `mssql` feature re-exports the driver through `axa-mssql` 0.3. Align any
direct dependency on `mssql` to version 5 so that client and error types match.

- Converting a driver `Numeric` to an integer now uses `TryFrom`. Handle
  fractional values explicitly and check the sign for unsigned targets.
- Check ADO.NET and JDBC configuration for port zero, unknown application
  intents and requests for integrated authentication without a suitable
  backend. For SQL logins, omit `IntegratedSecurity` or set it to `false`.
- The development stack uses fresh MySQL 26.7 and SQL Server 2025 volumes.
  [Move local data](../containerization-with-podman/index.md) before switching.

## Jobs and services

The shutdown timeout for jobs begins at the stop signal, including while
HTTP drains. Set it long enough for a job to finish. Zero allows an unlimited
wait. A crashed queue loop stops its siblings and surfaces the failure.
Readiness returns 503 once shutdown begins.

For projects copied from the service template, apply the worker-mode and
secret checks in `src/main.rs`. Remove worker flags on services without a
queue. Run `check` with the same secret files as `start` and review warnings
about pool settings your adapter ignores. Commit the renamed service lockfile
and refresh the container cache, including the CISA catalog, before offline scans.
