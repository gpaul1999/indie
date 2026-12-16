---
description: "Task list for 002-multichain-spread-scanner"
---

# Tasks: Multichain DEX Spread Scanner

**Input**: Design documents from `/specs/002-multichain-spread-scanner/`

**Prerequisites**: plan.md, spec.md, research.md, data-model.md, contracts/, quickstart.md

**Tests**: Included — Constitution II (Test-First, NON-NEGOTIABLE): pure logic (token grouping, valuation,
deviations, report writers, config validation) gets tests written and failing before implementation, in
`#[cfg(test)]` modules of the same file. RPC code (`scan/fetch.rs`) is validated by quickstart.md.

**Organization**: Tasks are grouped by user story. All paths are relative to the repository root;
`crates/dex-spread/` holds all code.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: Can run in parallel (different files, no dependencies on incomplete tasks)
- **[Story]**: US1, US2, US3

---

## Phase 1: Setup

- [X] T001 Add `serde_json = "1"`, `csv = "1.4"`, `jiff = "1.1"` to `crates/dex-spread/Cargo.toml` (research.md R7); verify `cargo build`
- [X] T002 [P] Vendor token-list snapshots into `crates/dex-spread/data/tokenlists/` (`uniswap-default.tokenlist.json` from `@uniswap/default-token-list` 23.0.0; `pancakeswap-extended.json`, `pancakeswap-eth-default.json`, `pancakeswap-arbitrum-default.json`, `pancakeswap-base-default.json` from `pancakeswap/token-list` @ `2630b51`) and write `crates/dex-spread/data/tokenlists/SOURCES.md` with source, version, commit and sha256 of each file (research.md R1)
- [X] T003 [P] Add `/scans` to `.gitignore`

---

## Phase 2: Foundational (Blocking Prerequisites)

**⚠️ CRITICAL**: No user story work can begin until this phase is complete

- [X] T004 Create `crates/dex-spread/src/scan/config.rs` with serde types `ScanConfig { settings, chains: BTreeMap<String, ScanChain>, venues: Vec<Venue> }`, `ScanSettings`, `ScanChain` (`#[serde(deny_unknown_fields)]`), reusing 001's `config::Token`, `config::Venue`, `config::DexKind`; defaults for data-model.md `ScanSettings.min_tvl_usd`, `ScanSettings.min_spread_bps`, `ScanSettings.suspect_spread_bps`, `ScanSettings.top`, `ScanSettings.out_dir`, `ScanSettings.batch_size`, `ScanSettings.request_timeout_secs`; integer types exactly as data-model.md (no floats)
- [X] T005 [P] Write `crates/dex-spread/config/scan.toml` per contracts/scan-config.md: 7 chains (name, chain_id, rpc_url, wrapped_native, stables) from research.md R2 and R8, 11 venues from research.md R3, settings defaults
- [X] T006 Test then implement `ScanConfig::from_toml`, `ScanConfig::default_config()` (embeds `config/scan.toml` via `include_str!`) and `ScanConfig::apply_rpc_overrides(env)` (same `RPC_URL_<KEY>` rule as 001, data-model.md `ScanChain.rpc_url`) in `crates/dex-spread/src/scan/config.rs`; test: default parses to 7 chains, 11 venues, BNB stables have 18 decimals
- [X] T007 [P] Add `IERC20.balanceOf(address) returns (uint256)` to the `sol!` block in `crates/dex-spread/src/dex.rs` (no other change to 001 code)
- [X] T008 Create `crates/dex-spread/src/scan/mod.rs` declaring submodules `config`, `tokens`, `valuation`, `deviation`, `report`, `fetch`; in `crates/dex-spread/src/main.rs` add an optional clap subcommand `scan` (no flags yet) alongside the existing `--once` flag so that `dex-spread --once` behaves exactly as before (FR-016)

**Checkpoint**: `cargo test` green; `dex-spread --once` unchanged; `dex-spread scan` parses

---

## Phase 3: User Story 1 - Find which tokens are mispriced where (Priority: P1) 🎯 MVP

**Goal**: `dex-spread scan` prints a ranked deviation table (asset, both venues with chain · DEX · fee, pairs, prices, cross-/same-chain, spread %, TVL both sides) and a coverage summary.

**Independent Test**: quickstart.md V1–V4 and V9.

### Tests for User Story 1 (write first, must fail) ⚠️

- [X] T009 [P] [US1] Unit tests in `crates/dex-spread/src/scan/tokens.rs` for `parse_list(json) -> Vec<ListedToken>` and `group_assets(lists, chains) -> (Vec<Asset>, Vec<Skipped>)` with small inline JSON fixtures: keep only scanned chains (data-model.md `ListedToken.chain_id`); node identity by `(chain_id, address)` case-insensitively (data-model.md `ListedToken.address`); skip `decimals > 36` (data-model.md `ListedToken.decimals`); union-find over `bridgeInfo` declared on the mainnet entry and on the L2 entry (data-model.md `ListedToken.bridge_info`); a PancakeSwap token joins an existing node, otherwise forms a single-chain asset; two members on one chain → first kept, other skipped; label rule, stablecoin exclusion and wrapped-native handling per data-model.md Asset; plus one test on the embedded Uniswap snapshot asserting ≥ 250 assets with members on ≥ 2 scanned chains
- [X] T010 [P] [US1] Unit tests in `crates/dex-spread/src/scan/valuation.rs`: `pool_price_in_quote` reuses `price::sqrt_price_to_usd` with the quote's decimals (data-model.md `PoolCandidate.asset_is_token0`); `native_usd` = price of the highest-TVL wrapped-native/stable pool (data-model.md `ScanChain.wrapped_native`, `ScanChain.stables`); `price_usd` and `tvl_usd` per research.md R6 with mixed decimals (6/18/8) (data-model.md `PoolCandidate.price_usd`, `PoolCandidate.tvl_usd`); pool dropped when its quote has no USD price; `choose_venue_pool` picks max TVL with tie → lower fee → lower address (data-model.md VenuePrice)
- [X] T011 [P] [US1] Unit tests in `crates/dex-spread/src/scan/deviation.rs` for `deviations(venue_prices, settings) -> Vec<Deviation>`: one row per unordered venue pair of the same asset, correct `low`/`high` and tie rule (data-model.md `Deviation.low`, `Deviation.high`), `kind` cross-/same-chain (data-model.md `Deviation.kind`), `spread_bp100` incl. 1.000 vs 1.012 → 12000 and `low = 0` skipped (data-model.md `Deviation.spread_bp100`), filters by data-model.md `ScanSettings.min_spread_bps` and `ScanSettings.min_tvl_usd` on both sides, suspect flag by data-model.md `ScanSettings.suspect_spread_bps` (data-model.md `Deviation.suspect`), sort order with both tie-breakers
- [X] T012 [P] [US1] Unit tests in `crates/dex-spread/src/scan/report.rs` for `render_terminal(report, top) -> String` (colours off): header line, columns of contracts/cli-scan.md, `⚠ suspect` marker, only `top` rows shown (data-model.md `ScanSettings.top`), coverage summary lines per chain incl. a skipped chain with reason; and `format_usd_adaptive`: ≥ 1 USD → 2 decimals with thousands separators, < 1 USD → at least 4 significant decimals, round-half-up

### Implementation for User Story 1

- [X] T013 [P] [US1] Implement `ListedToken`, `Asset`, `Skipped`, `parse_list`, `group_assets` (union-find) in `crates/dex-spread/src/scan/tokens.rs` until T009 passes; expose `embedded_lists()` returning the five `include_str!` snapshots with their names/versions
- [X] T014 [P] [US1] Implement `Pool`, `VenuePrice`, `pool_price_in_quote`, `native_usd`, `value_pool`, `choose_venue_pool` in `crates/dex-spread/src/scan/valuation.rs` until T010 passes
- [X] T015 [P] [US1] Implement `Deviation`, `DeviationKind`, `deviations` in `crates/dex-spread/src/scan/deviation.rs` until T011 passes
- [X] T016 [P] [US1] Implement `render_terminal` and `format_usd_adaptive` in `crates/dex-spread/src/scan/report.rs` with comfy-table until T012 passes
- [X] T017 [US1] Implement pool discovery in `crates/dex-spread/src/scan/fetch.rs`: build candidates (asset token × venue on its chain × quote ∈ stables ∪ {wrapped native} minus itself × `DexKind::fee_tiers()`), resolve with `provider.multicall().dynamic::<getPoolCall>()` + `aggregate3()` at `latest`, chunked by data-model.md `ScanSettings.batch_size`, ≤ 4 chunks in flight, each bounded by data-model.md `ScanSettings.request_timeout_secs`, one retry on transport error; zero addresses dropped (data-model.md `PoolCandidate.address`); record counts into Coverage (data-model.md Coverage)
- [X] T018 [US1] Implement pinned reads in `crates/dex-spread/src/scan/fetch.rs`: `eth_blockNumber`, then `slot0` (kind-specific binding from `dex.rs`) and `balanceOf` for asset and quote of every found pool via `aggregate3()` with `.block(n)`, chunked as T017 (data-model.md `PoolCandidate.sqrt_price_x96`, `PoolCandidate.bal_asset`, `PoolCandidate.bal_quote`); per-call failure → pool dropped with reason `call failed`; on a missing-state error retry the chain's read phase once at a fresh block (research.md R5); record the block in Coverage
- [X] T019 [US1] Implement `scan::run(config, lists) -> ScanReport` in `crates/dex-spread/src/scan/mod.rs`: group assets, run every chain concurrently (`join_all`), per chain discovery → pinned reads → valuation (native USD first) → venue prices; any chain error → that chain `skipped { reason }` in Coverage; then `deviations` across all chains (data-model.md ScanReport, Coverage)
- [X] T020 [US1] Wire the `scan` subcommand in `crates/dex-spread/src/main.rs`: load default scan config + `apply_rpc_overrides(std::env::var)`, embedded token lists, call `scan::run`, print per-chain progress to stderr and `render_terminal` to stdout; exit 1 if no chain could be scanned (contracts/cli-scan.md exit codes)
- [ ] T021 [US1] Run quickstart.md V1–V4 and V9 (needs outbound access to the RPC hosts); record results in `specs/002-multichain-spread-scanner/checklists/validation.md`

**Checkpoint**: MVP — the researcher can scan and read the ranked deviations in the terminal

---

## Phase 4: User Story 2 - Save every scan for later analysis (Priority: P2)

**Goal**: each scan writes `scan-<UTC>.csv` and `scan-<UTC>.json` per contracts/output.md, never overwriting.

**Independent Test**: quickstart.md V5–V6.

### Tests for User Story 2 (write first, must fail) ⚠️

- [ ] T022 [P] [US2] Unit tests in `crates/dex-spread/src/scan/report.rs`: `write_csv(report, impl Write)` emits the header and columns of contracts/output.md in order, `spread_pct` with 4 decimals derived exactly from `spread_bp100`, prices with 18 decimals, TVL with 2 decimals, RFC 4180 quoting of a symbol containing a comma; `write_json(report, impl Write)` produces the contracts/output.md structure with decimal values as strings; `unique_path(dir, started_at, ext)` returns `scan-YYYYMMDDTHHMMSSZ.<ext>` and appends `-2`, `-3` when taken (temp dir)

### Implementation for User Story 2

- [ ] T023 [US2] Implement `write_csv`, `write_json`, `unique_path` in `crates/dex-spread/src/scan/report.rs` (crates `csv`, `serde_json`, `jiff`) until T022 passes
- [ ] T024 [US2] In `crates/dex-spread/src/scan/mod.rs` and `crates/dex-spread/src/main.rs`: record `started_at`/`finished_at` (jiff UTC), settings, token-list names/versions, per-chain blocks, coverage and all venue prices into the ScanReport (data-model.md ScanReport); create data-model.md `ScanSettings.out_dir` if missing, write CSV and JSON, print both paths last; exit 1 if writing fails
- [ ] T025 [US2] Run quickstart.md V5–V6 and append results to `specs/002-multichain-spread-scanner/checklists/validation.md`

**Checkpoint**: US1 + US2 work

---

## Phase 5: User Story 3 - Tune the scan to the research question (Priority: P3)

**Goal**: thresholds, output folder, chain selection, custom config and token lists via CLI/config only; invalid input exits 2 naming the entry.

**Independent Test**: quickstart.md V7–V8.

### Tests for User Story 3 (write first, must fail) ⚠️

- [ ] T026 [P] [US3] Unit tests in `crates/dex-spread/src/scan/config.rs` for `ScanConfig::validate()` with path-named errors, one per rule: data-model.md `ScanSettings.min_spread_bps`, `ScanSettings.suspect_spread_bps`, `ScanSettings.top`, `ScanSettings.batch_size`, `ScanSettings.request_timeout_secs`, `ScanSettings.min_tvl_usd`, `ScanSettings.out_dir`; `ScanChain.name`, `ScanChain.chain_id` (> 0 and unique), `ScanChain.wrapped_native`, `ScanChain.stables`; `ScanVenue.name`, `ScanVenue.kind`, `ScanVenue.chain`, `ScanVenue.factory` (data-model.md ScanVenue = 001 Venue rules); unknown TOML key rejected; and `apply_overrides(&ScanArgs)` for each CLI option incl. `--chains` with an unknown key → error (data-model.md CLI overrides)

### Implementation for User Story 3

- [ ] T027 [US3] Implement `ScanConfig::validate`, `ScanConfigError` and `apply_overrides` in `crates/dex-spread/src/scan/config.rs` until T026 passes; `--chains` also drops venues of unselected chains
- [ ] T028 [US3] Add the options of contracts/cli-scan.md to the `scan` subcommand in `crates/dex-spread/src/main.rs` (`--config`, repeatable `--token-list`, `--chains`, `--min-tvl-usd`, `--min-spread-bps`, `--top`, `--out`); custom token lists replace the embedded ones; invalid options/config → message on stderr, exit 2
- [ ] T029 [US3] Run quickstart.md V7–V8 and append results to `specs/002-multichain-spread-scanner/checklists/validation.md`

**Checkpoint**: all stories independently functional

---

## Phase 6: Polish & Cross-Cutting Concerns

- [ ] T030 [P] Add a "Scanner" section to `README.md` (create if missing): purpose, `dex-spread scan` examples, output files, env overrides, links to contracts/
- [ ] T031 [P] Update `CLAUDE.md` Structure/module status for `src/scan/` and add a line to `DEVLOG.md`
- [ ] T032 Run quality gates: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`; fix all findings
- [ ] T033 Re-run the full quickstart.md V1–V9 on the final build and update `specs/002-multichain-spread-scanner/checklists/validation.md`

---

## Dependencies & Execution Order

### Phase Dependencies
- Setup → Foundational → US1 → US2 → US3 → Polish (US3's T026–T027 may run in parallel with US1/US2)
- T004 → T006; T008 needs T004

### User Story Dependencies
- **US1 (P1)**: after Phase 2; no dependency on other stories
- **US2 (P2)**: after US1 (writes the ScanReport that US1 builds)
- **US3 (P3)**: T026–T027 only touch `scan/config.rs` → can start after Phase 2; T028 needs US1's `main.rs` wiring

### Within Each User Story
- tests (fail) → pure modules → `fetch.rs` (RPC) → `mod.rs` orchestration → `main.rs` wiring → validation run

### Parallel Opportunities
- Setup: T002 ∥ T003 ∥ T001
- Foundational: T005 ∥ T007 (while T004/T006 run)
- US1 tests T009 ∥ T010 ∥ T011 ∥ T012 (four files); implementations T013 ∥ T014 ∥ T015 ∥ T016
- US3 T026–T027 ∥ US1/US2
- Polish: T030 ∥ T031

---

## Parallel Example: User Story 1

```bash
# Tests first (four different files):
Task: "T009 token grouping tests in crates/dex-spread/src/scan/tokens.rs"
Task: "T010 valuation tests in crates/dex-spread/src/scan/valuation.rs"
Task: "T011 deviation tests in crates/dex-spread/src/scan/deviation.rs"
Task: "T012 terminal report tests in crates/dex-spread/src/scan/report.rs"

# Then make them pass in parallel:
Task: "T013 tokens.rs"  Task: "T014 valuation.rs"  Task: "T015 deviation.rs"  Task: "T016 report.rs"
```

---

## Implementation Strategy

### MVP First (US1)
1. Phase 1 + 2 → 2. Phase 3 → **STOP and VALIDATE** with V1–V4, V9 → 3. demo `dex-spread scan`

### Incremental Delivery
US1 (terminal scan) → US2 (CSV/JSON) → US3 (tuning) → Polish

### Network note
Unit tests and gates run offline. V1–V9 need outbound HTTPS to the 7 RPC hosts (or `RPC_URL_<CHAIN>`
overrides) — run on your machine or allow those hosts in the cloud environment.

---

## Notes
- [P] = different files, no dependency on incomplete tasks
- Commit per task group; one DEVLOG line per completed phase
- Never add private keys, signers or transaction sending (Constitution VI)
