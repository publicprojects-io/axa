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

|        | `sqlite: ping`            | `sqlite: insert`               | `sqlite: read by key`            | `sqlite: page of 50`              |
|:-------|:--------------------------|:-------------------------------|:---------------------------------|:--------------------------------- |
|        | `638.32 us` (✅ **1.00x**) | `5.32 ms` (❌ *8.34x slower*)   | `551.00 us` (✅ **1.16x faster**) | `727.61 us` (❌ *1.14x slower*)    |

### a GET

|        | `bare axum`               | `axa, test settings`             | `axa, development settings`          | `axa, an unknown path as a problem`           |
|:-------|:--------------------------|:---------------------------------|:-------------------------------------|:--------------------------------------------- |
|        | `587.47 ns` (✅ **1.00x**) | `12.77 us` (❌ *21.74x slower*)   | `11.64 us` (❌ *19.81x slower*)       | `10.89 us` (❌ *18.54x slower*)                |

### cursor page

|        | `first page`              | `next page, cursor verified`           |
|:-------|:--------------------------|:-------------------------------------- |
|        | `406.92 ns` (✅ **1.00x**) | `470.76 ns` (❌ *1.16x slower*)         |

### webhook, 4 KiB body

|        | `hmac: sign`            | `hmac: verify`                 | `ed25519: sign`                 | `ed25519: verify`                |
|:-------|:------------------------|:-------------------------------|:--------------------------------|:-------------------------------- |
|        | `3.81 us` (✅ **1.00x**) | `3.56 us` (✅ **1.07x faster**) | `21.78 us` (❌ *5.72x slower*)   | `23.99 us` (❌ *6.30x slower*)    |

### escape_like

|        | `216 bytes`                |
|:-------|:-------------------------- |
|        | `409.62 ns` (✅ **1.00x**)  |

---
Made with [criterion-table](https://github.com/nu11ptr/criterion-table)


## Environment

- Revision: ca4477a2aa3eb4be9feeab51baf3d2df9fc502fe
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25)
- Host: Darwin 27.2.0 arm64, aarch64-apple-darwin
- Databases: sqlite
- Date: 2026-12-20T07:29:38Z
