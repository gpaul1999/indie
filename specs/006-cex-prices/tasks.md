# Tasks: 006 CEX prices, CEX route and DEX↔CEX opportunities

Test-first: each "Test +" task writes failing tests before the code. Nothing is implemented until the user has
reviewed spec.md (answers and defaults D1–D10).

## Phase 0: Prerequisites
- [X] T601 Constitution v2.1.0: read-only exchange keys rule in principle VI (plan.md), sync impact report, CLAUDE.md
- [X] T602 Test + `[cex]` settings and validation (`CexSettings`, network tables with research defaults) in `scan/config.rs`; values in `config/scan.toml`

## Phase 1: Exchange data (US1 — CEX price line)
- [X] T603 Fixtures from docs/SDK examples for all five (inline JSON in the parser tests of `cex/exchanges.rs`, not separate files)
- [X] T604 Test + `cex/book.rs`: decimal parsing to integer USD, multiplier, order-book walk, fees (rounding conservative)
- [X] T605 Test + parsers `cex/{kucoin,gate}.rs` (public: tickers, currencies/chains, depth)
- [X] T606 Test + parsers and signing `cex/{binance,okx,bybit}.rs` (+ Gate `withdraw_status` signing); keys from env, never in errors
- [X] T607 Test + `cex/mod.rs`: `CexBook` matching by (network → chain, contract), unknown network names logged, hourly coin refresh, per-cycle tickers, failed exchange skipped
- [X] T608 Test + `🏦 Sàn:` line in DEX↔DEX messages (`notify.rs`), wiring in `watch`, startup message lists exchanges on/off

## Phase 2: CEX route (US2)
- [X] T609 Test + `CexRoute` estimate in `profit.rs` (deposit gas, withdraw fee, flags, confirmations); `is_profitable` with route; `is_complete` unchanged; LI.FI deny no longer blocks alone
- [X] T610 Test + route section in the estimate message ("chỉ quan sát")

## Phase 3: DEX↔CEX opportunities (US3)
- [X] T611 Test + `cex/opportunity.rs`: candidates (D5), depth cap, estimate both directions (D6)
- [X] T612 Test + `format_dex_cex` message, cycle line count, wiring after the scan; executor ignores them

## Phase 4: Verification and docs
- [X] T613 E2E: `e2e/mock_cex.py`, scenarios `dexcex_a`, `dexcex_b`, `route`; existing scenarios still pass
- [X] T614 README (CEX section, env keys, how to make read-only keys), `.env.example`, CLAUDE.md, DEVLOG
- [ ] T615 V601–V602 on the VPS (user): all five reachable or reason logged; network tables completed; real pair shows CEX prices
