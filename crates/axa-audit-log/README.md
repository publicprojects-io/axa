# axa-audit-log

Tamper-evident hash-chained and optionally HKDF/HMAC-SHA256 keyed append-only
Postgres audit log. Entries commit in the caller's transaction (P-9), per-scope
writers serialize via transaction-local advisory locks, database triggers refuse
`UPDATE`, `DELETE`, and `TRUNCATE` (P-7), and `verify_scope` checks hash continuity, keyed
MACs across active/retired keys, and optional external witness checkpoints. With
a key ring, a row without a MAC the ring can check fails verification;
`with_macs_required_from` says where MACs begin in a log that predates its key.
