# Tasks: 004 execution profit

Test-first: each "Test +" task writes failing tests before the code.

## Phase 1: Config and data
- [X] T401 Test + `Venue.quoter`, `ScanChain.l1_fee`, `ScanSettings.trade_sizes_usd` (default ladder, validation: non-empty, > 0, increasing) in `config.rs`, `scan/config.rs`
- [X] T402 Quoter addresses (research.md R2), `l1_fee` for arbitrum/base/optimism, `trade_sizes_usd` in `config/scan.toml`
- [X] T403 Test + `VenuePrice.{asset_token, quote_token, quote_usd}` filled in `scan/mod.rs::price_chain`

## Phase 2: Costs (fees.rs)
- [X] T404 Test + exact `parse_usd` and `parse_bridge_quote` (toAmount, gas + non-included fees, tool, duration; errors)
- [X] T405 Test + `swap_gas_usd(gas_units, ctx, native_usd)` incl. overhead and L2 fee
- [X] T406 `sol!` bindings (`IQuoterV2`, `IV3SwapRouter`, `IGasPriceOracle`, `INodeInterface`) in `dex.rs`; test + `sample_swap_tx` encoding
- [X] T407 `gas_context` (eth_gasPrice + L2 data fee by `l1_fee` kind) and `bridge_quote` (LI.FI GET, optional key header, URL override); test the client against a local mock (query, header, 429, errors without key)

## Phase 3: Profit (profit.rs)
- [X] T408 Test + unit conversions (`usd_to_amount`, `amount_to_usd`, `rescale`) with explicit floor rounding
- [X] T409 Test + `evaluate` (net per size, signed), `best`, liquidity-limit detection
- [X] T410 Async `estimate()`: ladder quotes (Multicall3), gas per chain once per cycle, LI.FI for a profitable cross-chain best, sell re-quote

## Phase 4: Message and watch
- [X] T411 Test + `notify::format_estimate` (same-chain, cross-chain, no profit, missing gas / bridge / quoter); remove `format_cost`
- [X] T412 `watch`: per-cycle context (gas cache, 4-permit semaphore, LI.FI settings), follow-up as reply; remove the old flat-constant estimate

## Phase 5: Verify and document
- [X] T413 Gates (`fmt --check`, `clippy -D warnings`, `test`)
- [X] T414 Anvil end-to-end: MockQuoter + mock GasPriceOracle + mock LI.FI + mock Telegram; reply equals an independent recomputation (SC-401)
- [X] T415 README (follow-up section, `LIFI_API_KEY`, `trade_sizes_usd`), `.env.example`, CLAUDE.md, DEVLOG; fix stale `min_spread_bps` default 50 in README and 002 contracts
- [ ] T416 Live V401 (same-chain) / V402 (cross-chain) on the user's machine vs DEX UI "you receive" (pending user)
