# Implementation Plan: CEX prices, CEX route and DEX↔CEX opportunities

**Spec**: [spec.md](./spec.md) · **Research**: [docs/research/2026-12-cex-apis.md](../../docs/research/2026-12-cex-apis.md) ·
**Date**: 2026-12-26

## Summary
A new module `src/cex/` reads five exchanges over HTTPS (reqwest, already a dependency): bulk tickers each
cycle, coin/network data hourly. It builds a lookup **(chain key, token address) → per-exchange market**
(symbol, bid, ask, 24 h volume, multiplier, deposit/withdraw flags, withdraw fee, confirmations). `watch` uses
it in three places: a price line in DEX↔DEX messages, a CEX route in cross-chain estimates, and a DEX↔CEX pass
after each scan. Nothing on an exchange is ever written.

## Gate: constitution amendment v2.1.0 (MINOR, T601)
Add to principle VI:
> - Exchange API keys are optional, **read-only**, and come only from env (or the gitignored `.env`); the
>   program calls only market-data and coin-info GET endpoints of an exchange, never an order, transfer or
>   withdrawal endpoint. Keys, signatures and signed URLs never appear in logs, messages, errors or files.

## Constitution check
- I Simplicity: one module per exchange is unavoidable (five APIs); they share one `Market` type, no trait
  until it pays (a plain `match` over an `Exchange` enum). No order code at all.
- IV Exact math: CEX decimal strings parsed to integer USD ×10^18 (`parse_decimal`, rounding toward the
  conservative side: bids down, asks and fees up), floats only at display.
- VI: read-only keys per the amendment; signing code only for GET coin-info endpoints.

## Design
- `cex/mod.rs`: `Exchange` enum, `Market`, `CexBook { by_token: HashMap<(chain_key, Address), Vec<Market>> }`,
  `refresh_coins()` (hourly), `refresh_tickers()` (per cycle), shared `Arc<RwLock<CexBook>>`.
- `cex/{binance,okx,bybit,kucoin,gate}.rs`: per exchange `tickers(body) -> Vec<Ticker>`,
  `coins(body) -> Vec<CoinNetwork>`, `depth(body) -> Book`, plus `sign()` where needed. Pure parsers, tested on
  recorded JSON; one thin `fetch` per endpoint.
- `cex/book.rs`: order-book walk (`fill_buy(asks, usd)`, `fill_sell(bids, amount)`), multiplier, fee math.
- `profit.rs`: `Estimate` gets `cex_prices: Vec<(Exchange, UsdPrice)>` and `cex_route: Option<CexRoute>`;
  `is_profitable()` = LI.FI-based net > 0 **or** route net > 0; `is_complete()` (execution) unchanged — it looks at
  the LI.FI trade only. `token_problem` no longer returns early on the LI.FI deny list; the probe decides.
- `cex/opportunity.rs`: `dex_cex_candidates(venue_prices, book, settings)` and `estimate_dex_cex()` (QuoterV2 on
  the DEX side via existing `profit::quote`, book walk on the CEX side).
- `notify.rs`: `cex_line()`, route section, `format_dex_cex()`; cycle line gets the DEX↔CEX count.
- `main.rs` (`watch`): build the book at start, refresh coins hourly in a task, tickers after each scan; spawn
  DEX↔CEX estimates through the same permit semaphore; startup message lists which exchanges are on and why
  not (no key, error).
- Config: `scan/config.rs` `CexSettings` + network tables with defaults from research (to be completed on the
  VPS).

## Testing
- Unit: parsers on JSON fixtures in `crates/dex-spread/tests/fixtures/cex/` taken from the docs/SDK examples;
  signing vs documented examples; book walk; matching (same address on two chains, wrong network name,
  multiplier mismatch rejected); estimates; messages; key never in errors (like `notify` tests).
- E2E: `e2e/mock_cex.py` serves fixture-shaped responses for all five; scenarios `dexcex_a`, `dexcex_b`,
  `route` (LI.FI refuses, probe passes, route profitable) in `run.sh`.
- Live (V601–V602, user on VPS): one cycle with real exchanges.

## Risks
- Network names and some OKX fields are unverified (research §7) → names come from config and are logged;
  first VPS run fixes the table.
- Exchange outage or 451/403 from the VPS location → that exchange is skipped and the startup message says so.
- Withdraw fee formula on KuCoin (`max(minFee, rate × amount)`) is assumed; shown as an estimate.
