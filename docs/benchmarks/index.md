# Benchmarks

## Table of Contents

- [Benchmark Results](#benchmark-results)
    - [databases](#databases)
    - [a GET](#a-get)
    - [cursor page](#cursor-page)
    - [webhook, 4 KiB body](#webhook,-4-kib-body)
    - [escape_like](#escape_like)

## Benchmark Results

### databases

|        | `sqlite: ping`           | `sqlite: insert`                  | `sqlite: read by key`           | `sqlite: page of 50`            | `postgres: ping`                  | `postgres: insert`                | `postgres: read by key`           | `postgres: page of 50`            | `mysql: ping`                     | `mysql: insert`                   | `mysql: read by key`              | `mysql: page of 50`              |
|:-------|:-------------------------|:----------------------------------|:--------------------------------|:--------------------------------|:----------------------------------|:----------------------------------|:----------------------------------|:----------------------------------|:----------------------------------|:----------------------------------|:----------------------------------|:-------------------------------- |
|        | `18.93 us` (✅ **1.00x**) | `276.70 us` (❌ *14.62x slower*)   | `20.46 us` (✅ **1.08x slower**) | `40.07 us` (❌ *2.12x slower*)   | `366.27 us` (❌ *19.35x slower*)   | `552.22 us` (❌ *29.18x slower*)   | `396.32 us` (❌ *20.94x slower*)   | `502.18 us` (❌ *26.53x slower*)   | `415.69 us` (❌ *21.96x slower*)   | `832.23 us` (❌ *43.97x slower*)   | `438.80 us` (❌ *23.19x slower*)   | `1.11 ms` (❌ *58.67x slower*)    |

### a GET

|        | `bare axum`               | `axa, test settings`             | `axa, development settings`          | `axa, an unknown path as a problem`           |
|:-------|:--------------------------|:---------------------------------|:-------------------------------------|:--------------------------------------------- |
|        | `940.01 ns` (✅ **1.00x**) | `21.17 us` (❌ *22.52x slower*)   | `15.85 us` (❌ *16.86x slower*)       | `19.55 us` (❌ *20.80x slower*)                |

### cursor page

|        | `first page`              | `next page, cursor verified`           |
|:-------|:--------------------------|:-------------------------------------- |
|        | `437.42 ns` (✅ **1.00x**) | `679.02 ns` (❌ *1.55x slower*)         |

### webhook, 4 KiB body

|        | `hmac: sign`            | `hmac: verify`                 | `ed25519: sign`                 | `ed25519: verify`                 |
|:-------|:------------------------|:-------------------------------|:--------------------------------|:--------------------------------- |
|        | `3.68 us` (✅ **1.00x**) | `3.82 us` (✅ **1.04x slower**) | `28.27 us` (❌ *7.68x slower*)   | `44.10 us` (❌ *11.98x slower*)    |

### escape_like

|        | `216 bytes`                |
|:-------|:-------------------------- |
|        | `846.89 ns` (✅ **1.00x**)  |

---
Made with [criterion-table](https://github.com/nu11ptr/criterion-table)


## Environment

- Revision: 5ee8b2f9e4d4c37122f40b800c901ed358fc71d9
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25)
- Host: Darwin 27.2.0 arm64, aarch64-apple-darwin
- Databases: sqlite, postgres, mysql
- Date: 2026-12-08T16:22:06Z
