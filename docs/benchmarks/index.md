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

|        | `sqlite: ping`           | `sqlite: insert`                | `sqlite: read by key`           | `sqlite: page of 50`              |
|:-------|:-------------------------|:--------------------------------|:--------------------------------|:--------------------------------- |
|        | `73.20 us` (✅ **1.00x**) | `2.22 ms` (❌ *30.36x slower*)   | `59.29 us` (✅ **1.23x faster**) | `157.90 us` (❌ *2.16x slower*)    |

### a GET

|        | `bare axum`               | `axa, test settings`             | `axa, development settings`          | `axa, an unknown path as a problem`           |
|:-------|:--------------------------|:---------------------------------|:-------------------------------------|:--------------------------------------------- |
|        | `788.89 ns` (✅ **1.00x**) | `12.64 us` (❌ *16.03x slower*)   | `9.83 us` (❌ *12.46x slower*)        | `11.27 us` (❌ *14.29x slower*)                |

### cursor page

|        | `first page`              | `next page, cursor verified`           |
|:-------|:--------------------------|:-------------------------------------- |
|        | `697.61 ns` (✅ **1.00x**) | `462.02 ns` (✅ **1.51x faster**)       |

### webhook, 4 KiB body

|        | `hmac: sign`            | `hmac: verify`                 | `ed25519: sign`                  | `ed25519: verify`                 |
|:-------|:------------------------|:-------------------------------|:---------------------------------|:--------------------------------- |
|        | `2.01 us` (✅ **1.00x**) | `2.05 us` (✅ **1.02x slower**) | `24.41 us` (❌ *12.16x slower*)   | `39.19 us` (❌ *19.51x slower*)    |

### escape_like

|        | `216 bytes`                |
|:-------|:-------------------------- |
|        | `681.86 ns` (✅ **1.00x**)  |

---
Made with [criterion-table](https://github.com/nu11ptr/criterion-table)


## Environment

- Revision: 9ed6f586bb673b50ad411c5c935149f988d6711a
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25)
- Host: Darwin 27.2.0 arm64, aarch64-apple-darwin
- Databases: sqlite
- Date: 2026-12-10T11:12:45Z
