---
description: "Task list for 001-dex-price-spread"
---

# Tasks: DEX Price Spread Monitor

**Input**: Design documents from `/specs/001-dex-price-spread/`

**Prerequisites**: plan.md, spec.md, research.md, data-model.md, contracts/, quickstart.md

**Tests**: Included — Constitution II (Test-First, NON-NEGOTIABLE) requires tests for pure core logic
(price math, spread, formatting, config validation, observation transitions) written and failing before
implementation. Unit tests live in `#[cfg(test)]` modules in the same file (plan.md Structure Decision).
RPC code is not unit-tested; it is validated by quickstart.md scenarios.

**Organization**: Tasks are grouped by user story to enable independent implementation and testing.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: Can run in parallel (different files, no dependencies)
- **[Story]**: Which user story this task belongs to (US1, US2, US3)
- Crate root: `crates/dex-spread/`; all paths below are relative to the repository root

---

## Phase 1: Setup (Shared Infrastructure)

**Purpose**: Cargo workspace and crate skeleton

- [X] T001 Create workspace root `Cargo.toml` (`[workspace]` `members = ["crates/*"]`, `resolver = "3"`, `[workspace.package] edition = "2024"`, `[workspace.lints.clippy] all = "warn"`) and `rust-toolchain.toml` (`channel = "stable"`, components `rustfmt`, `clippy`)
- [X] T002 Create `crates/dex-spread/Cargo.toml` with dependencies exactly as plan.md Technical Context (alloy 2.8 `default-features = false` + `std`, `reqwest-rustls-tls`, `provider-http`, `contract`, `sol-types`; tokio with `rt-multi-thread`, `macros`, `time`, `signal`; clap `derive`; serde `derive`; toml; comfy-table; anyhow; futures) and a stub `crates/dex-spread/src/main.rs`; verify `cargo build` succeeds
- [X] T003 [P] Add `.gitignore` at repo root ignoring `/target`

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Config types and built-in default config that every story reads

**⚠️ CRITICAL**: No user story work can begin until this phase is complete

- [X] T004 Define config types in `crates/dex-spread/src/config.rs` with serde `Deserialize` and `#[serde(deny_unknown_fields)]`: `Config { settings, chains: BTreeMap<String, Chain>, venues: Vec<Venue>, assets: BTreeMap<String, BTreeMap<String, Token>> }`; defaults for data-model.md `Settings.interval_secs` and `Settings.timeout_secs`; `Token.address` and `Venue.factory` as `alloy::primitives::Address`; `Token.decimals` as `u8` (data-model.md `Token.decimals`); `Venue.kind` as `DexKind` enum (`uniswap_v3` | `pancake_v3`, serde `snake_case`) per data-model.md `Venue.kind`; `Chain.quote` as `Token` per data-model.md `Chain.quote`
- [X] T005 [P] Write `crates/dex-spread/config/default.toml` per contracts/config.md with the 4 chains (name, chain_id, rpc_url, quote), 4 venues and assets ETH, BTC using the verified addresses/decimals in research.md R6–R8
- [X] T006 Test then implement `Config::from_toml(&str)` and `Config::default_config()` (embeds `config/default.toml` via `include_str!`) in `crates/dex-spread/src/config.rs`; test asserts the default parses to 4 chains, 4 venues, 2 assets, BNB quote has 18 decimals
- [X] T007 Test then implement `Config::apply_rpc_overrides(&mut self, env: impl Fn(&str) -> Option<String>)` in `crates/dex-spread/src/config.rs`: env var `RPC_URL_<CHAIN KEY UPPERCASED>` replaces data-model.md `Chain.rpc_url`; tests inject a fake env function (no global env mutation)

**Checkpoint**: Foundation ready — `cargo test` green, default config loads

---

## Phase 3: User Story 1 - See the cross-chain spread right now (Priority: P1) 🎯 MVP

**Goal**: `dex-spread --once` prints one table of ETH and BTC prices on all 4 venues with min, max, spread % and cheapest / most expensive venue, then exits 0.

**Independent Test**: quickstart.md V1 (full table, exit 0), V2 (price within 0.1 % of DEX UI), V3 (one unreachable venue → others still priced).

### Tests for User Story 1 (write first, must fail) ⚠️

- [X] T008 [P] [US1] Unit tests in `crates/dex-spread/src/price.rs` for `sqrt_price_to_usd(sqrt_price_x96: U256, asset_is_token0: bool, asset_decimals: u8, quote_decimals: u8) -> UsdPrice`: cases WETH(18)/USDC(6) asset-as-token0, WETH(18)/USDC(6) asset-as-token1, WBTC(8)/USDC(6), BTCB(18)/USDT(18); vectors built from a chosen human price (e.g. 3000 and 100000) by computing sqrtPriceX96 in the test with integer math; assert exact `UsdPrice` (U256 ×10^18) within 1 wei of scale (data-model.md `Pool.asset_is_token0`, `Token.decimals`)
- [X] T009 [P] [US1] Unit tests in `crates/dex-spread/src/spread.rs` for `summarize(&[(VenueLabel, Observation)]) -> SpreadSummary`: 3000.00 vs 3015.00 → `spread_bp100 = 5000`, cheapest/most expensive venues correct; ties resolve to first in config order; only `Fresh` counted; `<2` Fresh → `spread_bp100 = None` (data-model.md `SpreadSummary.min`, `SpreadSummary.max`, `SpreadSummary.spread_bp100`)
- [X] T010 [P] [US1] Unit tests in `crates/dex-spread/src/format.rs` for `format_price(UsdPrice) -> String` and `format_spread(Option<U256>) -> String`: `3000.004` → `"3,000.00"`, `3000.005` → `"3,000.01"` (round-half-up), `0.5` → `"0.50"`, `5000` → `"0.50%"`, `None` → `"n/a"` (data-model.md display rounding)

### Implementation for User Story 1

- [X] T011 [P] [US1] Implement `UsdPrice` and `sqrt_price_to_usd` in `crates/dex-spread/src/price.rs` with `U512` math per research.md R3 until T008 passes
- [X] T012 [P] [US1] Implement `Observation` (`Pending`, `Fresh { price, at }`, `Unavailable { reason }`, `NoPool`) and `summarize` in `crates/dex-spread/src/spread.rs` until T009 passes (data-model.md Observation; `Stale` is added in US2)
- [X] T013 [P] [US1] Implement `format_price` and `format_spread` in `crates/dex-spread/src/format.rs` until T010 passes
- [X] T014 [US1] Add `sol!` bindings in `crates/dex-spread/src/dex.rs`: `IV3Factory.getPool(address,address,uint24)`, `IUniswapV3Pool.slot0()` (feeProtocol `uint8`) + `liquidity()`, `IPancakeV3Pool.slot0()` (feeProtocol `uint32`); `DexKind::fee_tiers()` → Uniswap `[100, 500, 3000, 10000]`, Pancake `[100, 500, 2500, 10000]` (research.md R4–R5, data-model.md `Venue.kind`)
- [X] T015 [US1] Test then implement pure `choose_most_liquid(candidates: &[(Address, u32, u128)]) -> Option<(Address, u32)>` and async `discover_pool(provider, venue, asset_token, quote) -> Result<Option<Pool>>` in `crates/dex-spread/src/dex.rs`: skip zero addresses and zero liquidity; `asset_is_token0 = asset.address < quote.address` (data-model.md `Pool.address`, `Pool.fee`, `Pool.asset_is_token0`)
- [X] T016 [US1] Implement async `read_price(provider, kind, pool, asset_decimals, quote_decimals) -> Result<UsdPrice>` in `crates/dex-spread/src/dex.rs` calling the kind-specific `slot0` then `price::sqrt_price_to_usd`
- [X] T017 [US1] Test then implement `render(rows, summaries, header) -> String` in `crates/dex-spread/src/format.rs` with comfy-table per contracts/cli.md: columns Asset / Venue / Token / Price (USD) / Status, `▼ cheapest` / `▲ most expensive` markers, `—` + `unavailable: <reason>` / `no pool`, per-asset summary line; test compares output with colours disabled
- [X] T018 [US1] Implement `--once` in `crates/dex-spread/src/main.rs`: clap `Args { once: bool }`, load default config + `apply_rpc_overrides(std::env::var)`, one HTTP provider per chain, for every asset × venue run discovery + read concurrently (`futures::future::join_all`) each wrapped in `tokio::time::timeout(Settings.timeout_secs)` (data-model.md `Settings.timeout_secs`), map `Ok(None)` → `NoPool`, errors/timeouts → `Unavailable { reason }`, print `render(...)` with header `Updated <HH:MM:SS UTC>`, exit 0
- [X] T019 [US1] Run quickstart.md V1–V3 (requires outbound access to RPC hosts); record results in `specs/001-dex-price-spread/checklists/validation.md`

**Checkpoint**: User Story 1 is the MVP — fully usable on its own

---

## Phase 4: User Story 2 - Watch the spread update live (Priority: P2) — DROPPED 2026-12-19

Not implemented: superseded by `dex-spread watch` (specs/003-telegram-watch). The unused `--once` flag and
`settings.interval_secs` were removed; T020–T024 will not be done.

**Goal**: Without `--once`, the table redraws every interval with a fresh timestamp; failing venues show last price as stale; Ctrl+C exits 0.

**Independent Test**: quickstart.md V4.

### Tests for User Story 2 (write first, must fail) ⚠️

- [ ] T020 [P] [US2] Unit tests in `crates/dex-spread/src/spread.rs` for `Observation::apply(self, result: ReadResult, now: Instant) -> Observation` covering every transition in the data-model.md Observation state machine: Fresh + failure → Stale (keeps price and `at`), Stale + success → Fresh, Unavailable + success → Fresh, Pending + failure → Unavailable; and `summarize` excludes Stale

### Implementation for User Story 2

- [ ] T021 [US2] Add `Stale { price, at, reason }` and `Observation::apply` in `crates/dex-spread/src/spread.rs` until T020 passes
- [ ] T022 [US2] Test then extend `render` in `crates/dex-spread/src/format.rs`: stale rows show last price and `stale <age>s: <reason>`; header `Updated <HH:MM:SS UTC> · refresh <N>s` (contracts/cli.md)
- [ ] T023 [US2] Implement watch mode in `crates/dex-spread/src/main.rs`: `--interval <SECS>` overriding data-model.md `Settings.interval_secs` (reject 0 with exit 2); `tokio::time::interval` with `MissedTickBehavior::Skip`; keep discovered pools and observations across refreshes (bounded: one entry per asset × venue); retry discovery only for `Pending`/`Unavailable`, never for `NoPool`; clear screen with `\x1b[2J\x1b[H` before each redraw; `tokio::signal::ctrl_c()` → exit 0
- [ ] T024 [US2] Run quickstart.md V4 and append results to `specs/001-dex-price-spread/checklists/validation.md`

**Checkpoint**: User Stories 1 and 2 both work

---

## Phase 5: User Story 3 - Change assets, chains, endpoints without code changes (Priority: P3)

**Goal**: `--config <PATH>` loads a custom TOML; invalid config exits 2 naming the offending entry.

**Independent Test**: quickstart.md V5, V6.

### Tests for User Story 3 (write first, must fail) ⚠️

- [ ] T025 [P] [US3] Unit tests in `crates/dex-spread/src/config.rs` for `Config::validate(&self) -> Result<(), ConfigError>` where `ConfigError` displays a path, one test per rule: `venues[i].chain` unknown (data-model.md `Venue.chain`), zero `venues[i].factory` (data-model.md `Venue.factory`), empty `venues[i].name` (data-model.md `Venue.name`), `chains.<k>.chain_id = 0` (data-model.md `Chain.chain_id`), empty `chains.<k>.name` (data-model.md `Chain.name`), `assets.<A>.<chain>` with unknown chain key or address equal to that chain's quote (data-model.md Asset), zero `Token.address` (data-model.md `Token.address`), empty `Token.symbol` (data-model.md `Token.symbol`), `Token.decimals > 36` (data-model.md `Token.decimals`), `settings.interval_secs = 0` / `settings.timeout_secs = 0` (data-model.md `Settings.interval_secs`, `Settings.timeout_secs`); plus unknown TOML key rejected by `from_toml`

### Implementation for User Story 3

- [ ] T026 [US3] Implement `ConfigError` and `Config::validate` in `crates/dex-spread/src/config.rs` until T025 passes
- [ ] T027 [US3] Add `--config <PATH>` to `crates/dex-spread/src/main.rs`: read file, `from_toml` → `apply_rpc_overrides` → `validate`, also validate the built-in default; on any config/flag error print the message to stderr and exit 2 (contracts/cli.md exit codes)
- [ ] T028 [US3] Run quickstart.md V5–V6 and append results to `specs/001-dex-price-spread/checklists/validation.md`

**Checkpoint**: All user stories independently functional

---

## Phase 6: Polish & Cross-Cutting Concerns

- [ ] T029 [P] Write `README.md` at repo root: what the tool does, build/run commands and env overrides (link quickstart.md, contracts/)
- [ ] T030 [P] Update `CLAUDE.md` Stack/Structure (workspace scaffolded, crate layout, module status) and add a line to `DEVLOG.md`
- [ ] T031 Run quality gates from quickstart.md: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`; fix all findings
- [ ] T032 Watch mode for ≥ 1 h with a memory check (SC-005) and record in `specs/001-dex-price-spread/checklists/validation.md`

---

## Dependencies & Execution Order

### Phase Dependencies

- **Setup (Phase 1)** → **Foundational (Phase 2)** → user stories → **Polish (Phase 6)**
- T004 → T005, T006 → T007

### User Story Dependencies

- **US1 (P1)**: after Phase 2. No dependency on other stories.
- **US2 (P2)**: after US1 (extends `Observation`, `render`, `main` written in US1).
- **US3 (P3)**: after Phase 2 for T025–T026 (pure config validation, can run in parallel with US1/US2);
  T027 needs `main.rs` from US1.

### Within Each User Story

- Tests first and failing (Constitution II) → pure modules → RPC (`dex.rs`) → `main.rs` wiring → validation run

### Parallel Opportunities

- Phase 1: T003 ∥ T001–T002
- Phase 2: T005 ∥ T004
- US1: T008 ∥ T009 ∥ T010 (three different files); then T011 ∥ T012 ∥ T013
- US3 tests/validation (T025–T026) ∥ US1/US2 work (only touch `config.rs`)
- T029 ∥ T030

---

## Parallel Example: User Story 1

```bash
# Tests first, in parallel (different files):
Task: "T008 price tests in crates/dex-spread/src/price.rs"
Task: "T009 spread tests in crates/dex-spread/src/spread.rs"
Task: "T010 format tests in crates/dex-spread/src/format.rs"

# Then make them pass, in parallel:
Task: "T011 implement sqrt_price_to_usd in crates/dex-spread/src/price.rs"
Task: "T012 implement Observation + summarize in crates/dex-spread/src/spread.rs"
Task: "T013 implement format_price/format_spread in crates/dex-spread/src/format.rs"
```

---

## Implementation Strategy

### MVP First (User Story 1 Only)

1. Phase 1 + Phase 2
2. Phase 3 (US1) → **STOP and VALIDATE** with quickstart.md V1–V3
3. Demo `dex-spread --once`

### Incremental Delivery

1. US1 → one-shot table (MVP)
2. US2 → live watch mode
3. US3 → custom config + validation
4. Polish → README, gates, 1 h soak test

### Network note

Unit tests and quality gates run offline. V1–V5 and T032 need outbound HTTPS to the RPC hosts in
research.md R8 (or `RPC_URL_<CHAIN>` overrides); in a sandbox with a host allowlist these hosts must be
allowed first.

---

## Notes

- [P] tasks = different files, no dependencies on incomplete tasks
- Commit after each task or logical group; add one DEVLOG line per completed phase
- Never add private keys, signers or transaction sending (Constitution VI)
