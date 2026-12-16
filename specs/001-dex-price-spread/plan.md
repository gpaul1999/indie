# Implementation Plan: DEX Price Spread Monitor

**Branch**: `001-dex-price-spread` | **Date**: 2026-12-16 | **Spec**: [spec.md](./spec.md)

## Summary

A read-only Rust CLI that, for each configured asset (ETH, BTC), finds the most liquid v3 pool against a
USD stablecoin on each configured venue (Uniswap v3 on Ethereum/Arbitrum/Base, PancakeSwap v3 on BNB Chain),
reads `slot0().sqrtPriceX96` over public RPC with `alloy`, converts it to a USD price with exact `U512`
integer math, and prints a table with per-asset min, max, % spread and cheapest/most expensive venue —
once (`--once`) or refreshed every N seconds. Venues are queried concurrently with per-call timeouts so one
failing venue never blocks the others. Chains, venues, tokens and assets are TOML configuration.

## Technical Context

**Language/Version**: Rust stable (edition 2024; toolchain 1.97 in CI/dev container)

**Primary Dependencies**: `alloy` 2.8 (no default features: `std`, `reqwest-rustls-tls`, `provider-http`,
`contract`, `sol-types`), `tokio` 1.54, `clap` 4.6, `serde` 1 + `toml` 1.2, `comfy-table` 8, `anyhow` 1,
`futures` 0.3 — see [research.md R1–R2](./research.md)

**Storage**: N/A (in-memory only; no history per spec)

**Testing**: `cargo test` — unit tests for price math, spread, rounding, config validation, observation state
transitions; no network in tests

**Target Platform**: Linux / macOS / Windows terminal

**Project Type**: CLI (single binary in a Cargo workspace)

**Performance Goals**: full table ≤ 5 s after start (SC-001); refresh at interval ±1 s (SC-005)

**Constraints**: 3 s timeout per venue call; ~8 RPC calls per refresh (fits free public RPC limits); stable
memory over ≥ 1 h watch (no unbounded growth)

**Scale/Scope**: 2 assets × 4 venues by default; config-driven growth to more chains/assets

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

| Principle | Pre-research | Post-design | How the design satisfies it |
|---|---|---|---|
| I. Simplicity First | ✅ | ✅ | one crate, 6 small modules; no TUI framework, no multicall, no traits for a single impl; `DexKind` is a 2-variant enum |
| II. Test-First (core logic) | ✅ | ✅ | `price`, `spread`, `format`, `config` validation and `Observation` transitions are pure and unit-tested before implementation; RPC kept in `dex` module at the edge |
| III. Surgical Changes | ✅ | ✅ | greenfield; tasks scoped per user story |
| IV. Exact Financial Math | ✅ | ✅ | `U512` math from `sqrtPriceX96`, per-chain decimals from config, `UsdPrice = U256·10^18`, floats never used; explicit round-half-up display (data-model.md) |
| V. Chain-Agnostic by Config | ✅ | ✅ | chains/venues/tokens/assets in TOML; new chain on an existing `DexKind` = config only; RPC via env override |
| VI. Read-Only | ✅ | ✅ | only `eth_call`; alloy built without signer features; no key material in config; API-keyed RPC URLs via env |
| Tooling gates | ✅ | ✅ | `cargo fmt --check`, `clippy -D warnings`, `cargo test` in quickstart.md |

No violations → Complexity Tracking empty.

## Project Structure

### Documentation (this feature)

```text
specs/001-dex-price-spread/
├── plan.md              # This file
├── research.md          # Phase 0: decisions, verified addresses, RPC defaults
├── data-model.md        # Phase 1: config + runtime entities, observation state machine
├── quickstart.md        # Phase 1: quality gates + validation scenarios V1–V6
├── contracts/
│   ├── cli.md           # flags, output format, exit codes
│   └── config.md        # TOML schema
└── tasks.md             # Phase 2 (/speckit-tasks — not created here)
```

### Source Code (repository root)

```text
Cargo.toml                    # [workspace] members = ["crates/*"], shared lints/profile
rust-toolchain.toml           # channel = "stable", components rustfmt + clippy
crates/dex-spread/
├── Cargo.toml
├── config/default.toml       # built-in config (embedded via include_str!)
└── src/
    ├── main.rs               # clap args, load config, once/watch loop, Ctrl+C
    ├── config.rs             # serde types, env RPC override, validation → named errors
    ├── price.rs              # sqrtPriceX96 → UsdPrice (pure, U512)
    ├── spread.rs             # Observation state machine + SpreadSummary (pure)
    ├── format.rs             # UsdPrice/spread → strings, table rendering (pure)
    └── dex.rs                # alloy sol! bindings (factory, Uniswap/Pancake pool), pool discovery, slot0 read
```

**Structure Decision**: Cargo workspace (Constitution tech constraint) with a single crate `dex-spread`
containing a binary; unit tests live next to the code in `#[cfg(test)]` modules (Rust convention). Further
crates (e.g. a shared `core` when a second app appears) are added only when needed.

## Complexity Tracking

None.
