# DEVLOG

One line per task. Entries older than 7 days are removed; compress to a summary line past 30 lines.

- 2026-12-16: Imported skills from gpaul1999/base-project-require-skills into the repo: spec-kit v1.5.1 (`specify init --integration claude`), mattpocock toolkit @ 8b78b53 (from upstream; fork gpaul1999/skills unreachable), playwright-e2e skill + MCP `@playwright/mcp@0.0.77` (`.mcp.json`). CLAUDE.md = base guidelines + Rust stack + routing block.
- 2026-12-16: Constitution v1.0.0 (6 principles: simplicity, test-first, surgical, exact math, chain-agnostic config, read-only). Spec 001-dex-price-spread (DEX spread monitor CLI, 4 EVM chains).
- 2026-12-16: Plan 001-dex-price-spread: alloy 2.8 + U512 math, verified factory/token addresses, CLI/config contracts.
- 2026-12-16: Tasks 001-dex-price-spread: 32 tasks (setup 3, foundational 4, US1 12, US2 5, US3 4, polish 4), test-first.
- 2026-12-16: MVP 001 done (T001–T019): dex-spread --once works; live run validated by user locally.
- 2026-12-16: Research docs/research/2026-12-dex-bridge-landscape.md: top DEXes (Uniswap, Aero, PancakeSwap), DEX cross-chain swaps use external bridges (Across/Relay/Hyperlane), bridge picks per route. Volume/TVL from search extracts only.
- 2026-12-16: Spec 002-multichain-spread-scanner (token-list universe, venue-pair deviations with TVL, terminal + CSV/JSON).
- 2026-12-16: Plan 002: scan subcommand, embedded token lists (union-find via bridgeInfo), Multicall3 batching, pinned-block reads, bps thresholds, CSV/JSON.
- 2026-12-16: Tasks 002: 33 tasks (setup 3, foundational 5, US1 13, US2 4, US3 4, polish 4), test-first.
- 2026-12-16: 002 implemented (T001–T020, T022–T024, T026–T028, T030–T032): `dex-spread scan` with token-list assets, Multicall3 discovery + pinned reads, USD valuation, venue-pair deviations, terminal/CSV/JSON, options + validation (exit 2). 58 unit tests; end-to-end check on 2 local anvil chains with mock pools matched expected spreads exactly. Live V1–V9 pending user.
- 2026-12-19: 003 telegram-watch: `dex-spread watch` (every `watch_interval_secs`=600, one Telegram message per deviation as soon as both chains are read, resend every cycle, config re-read per cycle, start + all-chains-failed messages), RPC URLs redacted from error reasons, systemd unit. 64 unit tests; offline end-to-end on anvil + mock Telegram verified. Real bot pending user.
- 2026-12-19: Code review (standards + spec) of the whole crate; fixed: RPC URL leak on read-retry log + 001 reasons, `watch` CLI limited to `--config`/`--token-list`, stale-cycle Telegram messages dropped with a notice, unused tokio `signal` feature. 66 tests.
- 2026-12-19: Minor review fixes: shared helpers (`first_line`, `spread_bp100`/`bps_to_bp100`, `one_usd`, `rpc_env_var`), startup message via `notify::format_startup` (+ suspect threshold), `read_retried` in coverage, native/stable pools found without a listed wrapped native, `sqrt_price_to_quote` rename, named consts, 003 plan.md, output contract fields. 73 tests; anvil end-to-end re-run.
- 2026-12-19: Removed 001 dead code: `--once` flag (no-op; `dex-spread` without subcommand runs once) and `settings.interval_secs`; 001 US2 (refreshing table) dropped as superseded by `watch`; 001 docs updated.
- 2026-12-19: `.env` support (`dotenvy`) for `watch`'s Telegram/RPC env vars; `.env.example` template, gitignored `.env`.
- 2026-12-19: `watch` fixes from live Telegram use: `value_pool` rejects implausible prices (>$1B/unit, e.g. a near-empty fee-tier pool with an extreme tick) instead of reporting garbage; `min_spread_bps` default 50→100 (1%); venue fee % labeled "(phí pool)" to not read as the spread.
- 2026-12-19: New `fees.rs`: execution-cost follow-up message per deviation — gas for both legs (current `eth_gasPrice` × a fixed per-swap gas estimate, priced via the chain's own native-USD from that scan cycle) plus, cross-chain only, a bridge-fee quote (LI.FI `li.quest`, no API key, $1,000 USDC reference). Best-effort/async, never blocks or drops the price alert. 80 tests.
