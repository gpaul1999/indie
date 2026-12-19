# Quickstart & Validation: Multichain DEX Spread Scanner

## Prerequisites
- Rust stable; outbound HTTPS to the 7 default RPC hosts ([research.md R8](./research.md)) or your own
  endpoints via `RPC_URL_<CHAIN>`.

## Quality gates (offline)
```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```
Unit tests cover token-list parsing and asset grouping (on the embedded snapshots and small fixtures),
valuation math, deviation pairing/filtering/sorting, CSV/JSON writing, and config validation.

## Validation scenarios
| # | Story | Run | Expected |
|---|---|---|---|
| V1 | US1 | `cargo run --release -p dex-spread -- scan` | table of deviations sorted by spread, coverage summary, exit 0, < 10 min (SC-001) |
| V2 | US1 | pick 2 rows; check each pool's price on a block explorer / DEX UI at the recorded block | within 0.1 % (SC-002) |
| V3 | US1 | `RPC_URL_POLYGON=http://127.0.0.1:9 cargo run --release -p dex-spread -- scan` | Polygon `skipped` with reason, others reported, exit 0 |
| V4 | US1 | inspect coverage summary of V1 | ≥ 95 % of venue × asset combinations scanned, rest accounted for (SC-004) |
| V5 | US2 | open `scans/scan-*.csv` in a spreadsheet; recompute 3 spreads from the price columns | one header row; spreads match to 0.01 pp (SC-003, SC-005) |
| V6 | US2 | run two scans back to back | two distinct file pairs, nothing overwritten |
| V7 | US3 | `… scan --chains arbitrum,base --min-tvl-usd 1000000` | only Arbitrum/Base venues; no row below 1M TVL on either side |
| V8 | US3 | copy `config/scan.toml`, add a chain with a `uniswap_v3` venue, `--config` it | new chain appears, no rebuild (SC-006) |
| V9 | FR-016 | `cargo run -p dex-spread` | 001 monitor unchanged (one table, exit 0; `--once` removed 2026-12-19) |
