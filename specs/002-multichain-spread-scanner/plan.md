# Implementation Plan: Multichain DEX Spread Scanner

**Branch**: `002-multichain-spread-scanner` | **Date**: 2026-12-16 | **Spec**: [spec.md](./spec.md)

## Summary

Add a `dex-spread scan` subcommand that builds a token universe from embedded snapshots of the official Uniswap
and PancakeSwap token lists (cross-chain asset identity from Uniswap `bridgeInfo` via union-find), discovers
each asset's pools against stablecoins and the wrapped native token on 11 v3 venues across 7 EVM chains with
batched Multicall3 `getPool` calls, reads `slot0` and both token balances at one pinned block per chain,
computes USD price and pool TVL with exact integer math, picks each venue's most liquid pool, and reports every
pair of venues whose prices deviate — terminal table (top N), CSV and JSON per scan, plus a coverage summary.
Chains run concurrently; any failure is isolated and reported.

## Technical Context

**Language/Version**: Rust stable (edition 2024)

**Primary Dependencies**: existing (`alloy` 2.8 incl. `MulticallBuilder`, `tokio`, `clap`, `serde`, `toml`,
`comfy-table`, `anyhow`, `futures`) + `serde_json` 1.0, `csv` 1.4, `jiff` 1.1 ([research.md R7](./research.md))

**Storage**: files only — one CSV + one JSON per scan in `out_dir`; no database

**Testing**: `cargo test` — pure modules (token grouping, valuation, deviations, report writers, config
validation) test-first; RPC paths validated by quickstart.md

**Target Platform**: Linux / macOS / Windows terminal

**Project Type**: CLI (subcommand of the existing `dex-spread` binary)

**Performance Goals**: full default scan < 10 min on free public RPC (SC-001); ≈ 155 multicall requests total

**Constraints**: ≤ 300 calls per request, ≤ 4 requests in flight per chain, 20 s timeout; pinned-block reads
finish within the node's recent-state window (research.md R5)

**Scale/Scope**: ≈ 1,000 listed tokens on the 7 chains, ≈ 35k pool candidates, a few thousand pools read

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

| Principle | Pre | Post | How |
|---|---|---|---|
| I. Simplicity First | ✅ | ✅ | same binary + 1 subcommand; 6 small modules under `src/scan/`; Multicall3 batching is required by scale (35k calls), not speculative; 3 small deps each replacing hand-rolled error-prone code |
| II. Test-First | ✅ | ✅ | token grouping, valuation, deviation pairing/filters/sort, CSV/JSON writers and config validation are pure and tested first; RPC at the edge (`scan/fetch.rs`) |
| III. Surgical Changes | ✅ | ✅ | 001 code reused, not rewritten; only additions are a `balanceOf` binding in `dex.rs` and the clap subcommand in `main.rs` (FR-016) |
| IV. Exact Financial Math | ✅ | ✅ | `U256`/`U512` everywhere; thresholds as integer USD/bps; decimals per token per chain; JSON/CSV carry exact decimal strings |
| V. Chain-Agnostic by Config | ✅ | ✅ | chains, quotes, venues in `config/scan.toml`; new chain on an existing `DexKind` = config only |
| VI. Read-Only | ✅ | ✅ | `eth_call` (Multicall3 `aggregate3`) and `eth_blockNumber` only; no signers |
| Tooling gates | ✅ | ✅ | fmt, clippy `-D warnings`, test in quickstart.md |

No violations.

## Project Structure

### Documentation (this feature)

```text
specs/002-multichain-spread-scanner/
├── plan.md  research.md  data-model.md  quickstart.md
├── contracts/ cli-scan.md  scan-config.md  output.md
└── tasks.md   (/speckit-tasks)
```

### Source Code (repository root)

```text
crates/dex-spread/
├── config/
│   ├── default.toml                  # 001, unchanged
│   └── scan.toml                     # NEW: 7 chains, quotes, 11 venues, settings
├── data/tokenlists/                  # NEW: embedded snapshots + SOURCES.md (versions, commits)
│   ├── uniswap-default.tokenlist.json
│   ├── pancakeswap-extended.json
│   ├── pancakeswap-eth-default.json
│   ├── pancakeswap-arbitrum-default.json
│   └── pancakeswap-base-default.json
└── src/
    ├── main.rs                       # + optional `scan` subcommand (001 path unchanged)
    ├── config.rs  price.rs  spread.rs  format.rs   # 001, reused
    ├── dex.rs                        # + IERC20.balanceOf binding
    └── scan/
        ├── mod.rs                    # orchestration: chains concurrently, coverage, write report
        ├── config.rs                 # ScanConfig types, validation, CLI overrides
        ├── tokens.rs                 # token-list parsing, union-find asset grouping (pure)
        ├── fetch.rs                  # multicall discovery + pinned reads (RPC edge)
        ├── valuation.rs              # quote USD, price USD, TVL, venue pool choice (pure)
        ├── deviation.rs              # venue pairs, spread, filters, suspect, sort (pure)
        └── report.rs                 # terminal table, CSV, JSON (pure writers over io::Write)
```

**Structure Decision**: keep one crate/binary (research.md R9); the scanner is a self-contained `scan`
module that reuses 001's math, bindings and formatting. `scans/` is added to `.gitignore`.

## Complexity Tracking

None.
