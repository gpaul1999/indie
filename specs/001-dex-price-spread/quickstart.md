# Quickstart & Validation: DEX Price Spread Monitor

## Prerequisites
- Rust stable ≥ 1.88 (`rustup default stable`)
- Outbound HTTPS to the default RPC hosts (see [research.md R8](./research.md)) or your own
  endpoints via `RPC_URL_<CHAIN>`. Cloud sandboxes with a host allowlist need these hosts allowed.

## Quality gates (must all pass)
```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```
Offline unit tests cover price math, spread, rounding and config validation — no network needed.

## Validation scenarios
| # | Run | Expected |
|---|---|---|
| V1 (US1) | `cargo run -p dex-spread -- --once` | one table, ETH & BTC × 4 venues, min/max/spread per asset, exit 0, within ~5 s (SC-001) |
| V2 (US1) | compare one row's price with the pool on the DEX's web UI / explorer | within 0.1 % (SC-002) |
| V3 (US1) | `RPC_URL_BASE=http://127.0.0.1:9 cargo run -p dex-spread -- --once` | Base rows `unavailable`, other venues priced, exit 0 (SC-003) |
| V4 (US2) | `cargo run -p dex-spread -- --interval 2` | table redrawn every ~2 s with new timestamp; Ctrl+C exits 0 |
| V5 (US3) | copy config, add an asset or a chain using `uniswap_v3`, run with `--config` | new rows appear, no rebuild (SC-004) |
| V6 (US3) | config with a misspelled chain key in a venue | exit 2, message names `venues[i].chain` |
