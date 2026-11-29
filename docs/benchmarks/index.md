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

|        | `sqlite: ping`           | `sqlite: insert`                  | `sqlite: read by key`           | `sqlite: page of 50`             |
|:-------|:-------------------------|:----------------------------------|:--------------------------------|:-------------------------------- |
|        | `38.81 us` (✅ **1.00x**) | `437.01 us` (❌ *11.26x slower*)   | `56.47 us` (❌ *1.45x slower*)   | `95.92 us` (❌ *2.47x slower*)    |

### a GET

|        | `bare axum`               | `axa, test settings`             | `axa, development settings`          | `axa, an unknown path as a problem`           |
|:-------|:--------------------------|:---------------------------------|:-------------------------------------|:--------------------------------------------- |
|        | `602.42 ns` (✅ **1.00x**) | `11.79 us` (❌ *19.58x slower*)   | `12.99 us` (❌ *21.56x slower*)       | `17.63 us` (❌ *29.27x slower*)                |

### cursor page

|        | `first page`              | `next page, cursor verified`           |
|:-------|:--------------------------|:-------------------------------------- |
|        | `305.55 ns` (✅ **1.00x**) | `452.01 ns` (❌ *1.48x slower*)         |

### webhook, 4 KiB body

|        | `hmac: sign`            | `hmac: verify`                 | `ed25519: sign`                 | `ed25519: verify`                 |
|:-------|:------------------------|:-------------------------------|:--------------------------------|:--------------------------------- |
|        | `2.28 us` (✅ **1.00x**) | `2.39 us` (✅ **1.04x slower**) | `15.52 us` (❌ *6.79x slower*)   | `29.18 us` (❌ *12.77x slower*)    |

### escape_like

|        | `216 bytes`                |
|:-------|:-------------------------- |
|        | `460.55 ns` (✅ **1.00x**)  |

---
Made with [criterion-table](https://github.com/nu11ptr/criterion-table)


## Environment

- Revision: 75993e78274c2f06f623dd8055425bcb41f1c1b4
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25)
- Host: Darwin 27.2.0 arm64, aarch64-apple-darwin
- Databases: sqlite
- Date: 2026-11-29T12:07:44Z
