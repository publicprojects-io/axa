# Benchmarks

## Table of Contents

- [Benchmark Results](#benchmark-results)
    - [database ping](#database-ping)
    - [database insert](#database-insert)
    - [database read by key](#database-read-by-key)
    - [database page of 50](#database-page-of-50)
    - [a GET](#a-get)
    - [cursor page](#cursor-page)
    - [webhook, 4 KiB body](#webhook,-4-kib-body)
    - [escape_like](#escape_like)

## Benchmark Results

The host was under heavy concurrent build load during this run. Use these
measurements to verify the fixtures and report structure. Rerun on an idle
host before drawing performance conclusions.

### database ping

|        | `sqlite`                  | `postgres`                     | `mysql`                         |
|:-------|:--------------------------|:-------------------------------|:------------------------------- |
|        | `796.32 us` (✅ **1.00x**) | `2.75 ms` (❌ *3.45x slower*)   | `3.88 ms` (❌ *4.87x slower*)    |

### database insert

|        | `sqlite`                | `postgres`                     | `mysql`                           |
|:-------|:------------------------|:-------------------------------|:--------------------------------- |
|        | `1.93 ms` (✅ **1.00x**) | `9.22 ms` (❌ *4.78x slower*)   | `22.72 ms` (❌ *11.79x slower*)    |

### database read by key

|        | `sqlite`                  | `postgres`                     | `mysql`                         |
|:-------|:--------------------------|:-------------------------------|:------------------------------- |
|        | `711.04 us` (✅ **1.00x**) | `5.87 ms` (❌ *8.26x slower*)   | `3.50 ms` (❌ *4.93x slower*)    |

### database page of 50

|        | `sqlite`                  | `postgres`                     | `mysql`                         |
|:-------|:--------------------------|:-------------------------------|:------------------------------- |
|        | `644.73 us` (✅ **1.00x**) | `2.25 ms` (❌ *3.48x slower*)   | `4.08 ms` (❌ *6.32x slower*)    |

### a GET

|        | `bare axum`             | `axa, test settings`              | `axa, development settings`          | `axa, an unknown path as a problem`           |
|:-------|:------------------------|:----------------------------------|:-------------------------------------|:--------------------------------------------- |
|        | `4.78 us` (✅ **1.00x**) | `115.10 us` (❌ *24.08x slower*)   | `88.84 us` (❌ *18.59x slower*)       | `101.77 us` (❌ *21.29x slower*)               |

### cursor page

|        | `first page`            | `next page, cursor verified`           |
|:-------|:------------------------|:-------------------------------------- |
|        | `3.96 us` (✅ **1.00x**) | `6.71 us` (❌ *1.70x slower*)           |

### webhook, 4 KiB body

|        | `hmac: sign`             | `hmac: verify`                  | `ed25519: sign`                  | `ed25519: verify`                  |
|:-------|:-------------------------|:--------------------------------|:---------------------------------|:---------------------------------- |
|        | `30.11 us` (✅ **1.00x**) | `35.86 us` (❌ *1.19x slower*)   | `203.65 us` (❌ *6.76x slower*)   | `352.39 us` (❌ *11.70x slower*)    |

### escape_like

|        | `216 bytes`              |
|:-------|:------------------------ |
|        | `7.08 us` (✅ **1.00x**)  |

---
Made with [criterion-table](https://github.com/nu11ptr/criterion-table)


## Environment

- Revision: 17c85aa105b079ae704ead43c6802f6dfc1355cb, with uncommitted changes
- Rust: rustc 1.101.0 (4fe83d837 2026-12-22)
- Host: Darwin 27.2.0 arm64, aarch64-apple-darwin
- Databases: sqlite, postgres, mysql
- Each operation starts with 1,000 rows. The page contains 50 rows.
- HTTP uses test and development defaults with no environment overrides.
- Date: 2026-12-27T01:22:35Z
