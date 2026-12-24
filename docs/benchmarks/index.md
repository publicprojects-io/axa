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

|        | `sqlite: ping`           | `sqlite: insert`                | `sqlite: read by key`           | `sqlite: page of 50`            | `postgres: ping`                  | `postgres: insert`                | `postgres: read by key`           | `postgres: page of 50`            | `mysql: ping`                     | `mysql: insert`                 | `mysql: read by key`              | `mysql: page of 50`               |
|:-------|:-------------------------|:--------------------------------|:--------------------------------|:--------------------------------|:----------------------------------|:----------------------------------|:----------------------------------|:----------------------------------|:----------------------------------|:--------------------------------|:----------------------------------|:--------------------------------- |
|        | `45.59 us` (✅ **1.00x**) | `3.36 ms` (❌ *73.60x slower*)   | `90.93 us` (❌ *1.99x slower*)   | `75.77 us` (❌ *1.66x slower*)   | `760.01 us` (❌ *16.67x slower*)   | `479.46 us` (❌ *10.52x slower*)   | `826.15 us` (❌ *18.12x slower*)   | `662.53 us` (❌ *14.53x slower*)   | `468.78 us` (❌ *10.28x slower*)   | `1.68 ms` (❌ *36.86x slower*)   | `622.65 us` (❌ *13.66x slower*)   | `436.61 us` (❌ *9.58x slower*)    |

### a GET

|        | `bare axum`               | `axa, test settings`            | `axa, development settings`          | `axa, an unknown path as a problem`           |
|:-------|:--------------------------|:--------------------------------|:-------------------------------------|:--------------------------------------------- |
|        | `407.64 ns` (✅ **1.00x**) | `9.15 us` (❌ *22.45x slower*)   | `9.32 us` (❌ *22.86x slower*)        | `9.57 us` (❌ *23.47x slower*)                 |

### cursor page

|        | `first page`              | `next page, cursor verified`           |
|:-------|:--------------------------|:-------------------------------------- |
|        | `218.54 ns` (✅ **1.00x**) | `397.33 ns` (❌ *1.82x slower*)         |

### webhook, 4 KiB body

|        | `hmac: sign`            | `hmac: verify`                 | `ed25519: sign`                 | `ed25519: verify`                 |
|:-------|:------------------------|:-------------------------------|:--------------------------------|:--------------------------------- |
|        | `2.00 us` (✅ **1.00x**) | `2.02 us` (✅ **1.01x slower**) | `14.37 us` (❌ *7.18x slower*)   | `27.34 us` (❌ *13.66x slower*)    |

### escape_like

|        | `216 bytes`                |
|:-------|:-------------------------- |
|        | `417.52 ns` (✅ **1.00x**)  |

---
Made with [criterion-table](https://github.com/nu11ptr/criterion-table)


## Environment

- Revision: 19d7ff2aa12590736b9bfc162cf97a1ee4a3c485, with uncommitted changes
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25) (Homebrew)
- Host: Darwin 27.2.0 arm64, aarch64-apple-darwin
- Databases: sqlite, postgres, mysql
- Date: 2026-12-24T06:31:25Z
