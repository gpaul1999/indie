# Implementation Plan: Execution cost and estimated profit

**Spec**: [spec.md](./spec.md) · **Research**: [research.md](./research.md) · **Date**: 2026-12-20

## Summary
Replace the flat-constant follow-up (`fees::estimate`, 180k gas, $1,000 USDC bridge quote) with a real execution
simulation. For each deviation: quote the buy leg on the cheap pool for every ladder size with QuoterV2, quote
the sell leg with the resulting amounts (pre-bridge for cross-chain), value both in USD, subtract gas (quoter
gas + overhead, live gas price, L2 data fee), pick the best size; for a cross-chain winner, quote the bridge with
LI.FI for that exact amount and re-quote the sell with what arrives. Send the result as a reply to the alert.

## Flow (per deviation, background task, ≤ 4 at once)
```
low = cheap venue (buy), high = dear venue (sell)
sizes_usd → amount_in = size × 10^dec(quote_low) / usd(quote_low)
round 1  (low chain, Multicall3)  QuoterV2(low).quote(quote_low → asset, amount_in[i], fee_low)    → bought[i], gas_b[i]
round 2  (high chain, Multicall3) QuoterV2(high).quote(asset → quote_high, conv(bought[i]), fee_high) → got[i], gas_s[i]
gas ctx  (once per chain per cycle) eth_gasPrice, L2 data fee of a sample swap tx
net[i] = got[i]·usd(quote_high) − size_i − gasUSD(low, gas_b[i]) − gasUSD(high, gas_s[i])
best = argmax net
cross-chain and net[best] > 0:
  LI.FI quote(asset_low → asset_high, bought[best]) → arrive, bridge_extra_usd, tool, duration
  round 3  QuoterV2(high).quote(asset → quote_high, arrive) → got'
  net = got'·usd(quote_high) − size − gas − bridge_extra_usd
```
`conv` rescales between the asset's decimals on the two chains (same-chain: identity).

## Modules
| File | Change |
|---|---|
| `config.rs` | `Venue.quoter: Option<Address>` (`serde(default)`; 001 config unaffected); `Token` gains `PartialEq` |
| `scan/config.rs` | `ScanChain.l1_fee: Option<L1Fee>` (`op_stack`/`arbitrum`), `ScanSettings.trade_sizes_usd` (default ladder, validated non-empty, > 0, strictly increasing); `ScanConfig: Clone` |
| `config/scan.toml` | quoter per venue (R2), `l1_fee` for arbitrum/base/optimism, `trade_sizes_usd` |
| `scan/valuation.rs`, `scan/mod.rs` | `VenuePrice` carries `asset_token`, `quote_token`, `quote_usd` (needed to quote and value the legs) |
| `scan/fetch.rs` | `multicall` becomes `pub(crate)` (reused for quoter batches) |
| `dex.rs` | `sol!` bindings `IQuoterV2`, `IV3SwapRouter` (sample tx only), `IGasPriceOracle`, `INodeInterface` |
| `fees.rs` | rewritten: `GasContext { gas_price_wei, l1_fee_wei }` per chain (`gas_context`), `swap_gas_usd`, `BridgeQuote` from LI.FI (`bridge_quote`, `parse_bridge_quote`), exact `parse_usd` |
| `profit.rs` (new) | pure math (`usd_to_amount`, `amount_to_usd`, `rescale`, `evaluate`, `best`), `Estimate` result, async `estimate()` orchestration |
| `notify.rs` | `format_estimate(&Deviation, &Estimate)` replaces `format_cost` |
| `main.rs` | watch: per-cycle `profit::Context` (gas cache, semaphore, LI.FI settings); spawn per deviation |

## Exact math
- USD ×10^18 (`UsdPrice`), amounts in base units, `U512` intermediates, `I256` for signed profit.
- Rounding: `usd_to_amount` and `amount_to_usd` floor (stated in tests); display rounds half-up (existing
  formatters).
- LI.FI `amountUSD` strings → `parse_usd` (digits and one dot, ≤ 18 decimals, extra decimals truncated).

## Testing
- Unit (test-first): config parsing/validation, unit conversions and rounding, `evaluate`/`best`, liquidity-limit
  detection, LI.FI JSON parsing (included vs not, gas sum, bad JSON, no estimate), `parse_usd`, gas USD with L2
  fee, sample tx encoding, message formatting (same-chain, cross-chain, no profit, missing parts), LI.FI client
  against a local mock (header, 429, URL with key not in errors).
- End-to-end: anvil (ids 1, 8453) with `MockQuoter` (constant product on the mock pools' balances, fee applied,
  fixed gas) and a mock `GasPriceOracle` on the Base chain, a mock LI.FI server and the mock Telegram server;
  compare the reply's numbers with an independent Python recomputation (SC-401).
- Live (user): V401 same-chain and V402 cross-chain alert vs DEX UI "you receive".

## Constitution Check
| Principle | How |
|---|---|
| I. Simplicity | one new module of pure math + orchestration; no new crates (alloy `I256`, existing `reqwest`, `tokio::sync`); a size ladder instead of a numeric optimizer |
| II. Test-First | all math, parsing and formatting tested before code; network edges thin |
| III. Surgical | `scan` output and alert text unchanged (FR-409); `VenuePrice` gains fields only |
| IV. Exact Math | integers throughout; the old `f64` LI.FI parsing removed |
| V. Config | quoters, L2 fee type and trade sizes in `scan.toml`; a new OP-stack chain needs config only |
| VI. Read-Only | quotes via `eth_call` and HTTP GET; no keys or signing; optional `LIFI_API_KEY` from env, never logged |

No violations. No new dependencies.
