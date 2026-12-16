# Feature Specification: Multichain DEX Spread Scanner

**Feature Branch**: `002-multichain-spread-scanner`

**Created**: 2026-12-16

**Status**: Draft

**Input**: User description: "Multichain DEX spread scanner (read-only research tool). Instead of fixed ETH/BTC, discover many tokens that exist on multiple chains and DEXes, and list the ones whose price currently deviates. Token universe: official token lists (Uniswap default token list and PancakeSwap token list); a token on two chains is treated as the same asset only when an official list declares the cross-chain mapping; same-chain comparisons need no mapping. DEX scope phase 1: v3-type pools already supported — Uniswap v3 on Ethereum, Arbitrum, Base, BNB Chain, Optimism, Polygon, Avalanche; PancakeSwap v3 on Ethereum, Arbitrum, Base, BNB Chain (see docs/research/2026-12-dex-bridge-landscape.md). Aero, Uniswap v4, PancakeSwap Infinity, Curve are later phases. For each asset, find its pools against USD stablecoins and the chain's wrapped native token, convert prices to USD, and measure liquidity as pool TVL in USD (value of both tokens held by the pool). Output: each opportunity row shows the asset, the pair (e.g. ARB/USDC), cheaper venue (chain + DEX + pool fee tier) vs more expensive venue, whether cross-chain or same-chain, spread %, and liquidity (TVL USD) of both sides; sorted by spread; filtered by configurable minimum liquidity and minimum spread. Shown as a terminal table (top N) and written to CSV and JSON files per scan for further analysis. One-shot scan. Failing chains/pools must not stop the scan; the report states what was skipped. Out of scope: trading/execution, private keys, profitability after gas/bridge costs (pool fee tier is shown so the researcher can judge), CEX, alerts, history database, non-EVM chains."

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Find which tokens are mispriced where, right now (Priority: P1)

As a DEX researcher, I run one scan and get a ranked list of price deviations: for each token that trades on
more than one venue (a DEX on a chain), which venue is cheaper, which is more expensive, whether the two are on
different chains or the same chain, the spread in percent, and how much liquidity backs each side — so I can
judge which deviations are real and worth studying.

**Why this priority**: This is the research question itself. Everything else (files, tuning) serves it.

**Independent Test**: Run a scan with the default configuration and verify the terminal shows a ranked table of
deviations, each row with asset, both venues (chain, DEX, pool fee tier, pair), cross-chain/same-chain label,
spread %, and TVL of both pools, followed by a coverage summary.

**Acceptance Scenarios**:

1. **Given** the default configuration and reachable networks, **When** the researcher runs a scan, **Then**
   the terminal shows the top deviations sorted by spread (largest first), only rows above the default minimum
   spread and with both pools above the default minimum liquidity, and the scan ends.
2. **Given** token ARB priced 1.000 USD on venue A (pool TVL 2,000,000 USD) and 1.012 USD on venue B on another
   chain (pool TVL 400,000 USD), **When** the scan reports it, **Then** the row shows A as cheaper, B as more
   expensive, "cross-chain", spread 1.20%, and both TVLs.
3. **Given** a token traded on Uniswap v3 and PancakeSwap v3 on the same chain at different prices, **When**
   the scan reports it, **Then** the row is labelled "same-chain" and names both DEXes.
4. **Given** one chain's network is unreachable, **When** the scan runs, **Then** results from all other chains
   are still reported and the coverage summary names the skipped chain and the reason.

---

### User Story 2 - Save every scan for later analysis (Priority: P2)

As a researcher, each scan also writes its full results to files I can open in a spreadsheet or load in an
analysis notebook: every deviation that passed the filters, every venue price that was observed, and the
scan's metadata (time, block per chain, settings, coverage).

**Why this priority**: Research needs data that can be re-analysed and compared across scans; the terminal view
alone is not enough. It builds on Story 1's results.

**Independent Test**: Run a scan and verify that a CSV file and a JSON file with that scan's timestamp appear in
the output folder, the CSV opens in a spreadsheet with one header row, and its rows match the terminal results.

**Acceptance Scenarios**:

1. **Given** a finished scan, **When** the researcher opens the output folder, **Then** there is one CSV of
   deviations and one JSON containing deviations, all observed venue prices with their pools and TVL, and scan
   metadata, both named with the scan's UTC timestamp.
2. **Given** two scans run a minute apart, **When** both finish, **Then** neither overwrites the other's files.
3. **Given** any CSV row, **When** the researcher recomputes the spread from its two prices, **Then** it matches
   the reported spread to within 0.01 percentage points.

---

### User Story 3 - Tune the scan to the research question (Priority: P3)

As a researcher, I change the minimum liquidity, minimum spread, number of rows shown, output folder, and which
chains/DEXes are scanned, and add another chain that uses an already-supported DEX type, without code changes.

**Why this priority**: Defaults deliver value immediately; tuning makes the tool fit different studies (e.g.
small-cap tokens vs majors).

**Independent Test**: Run a scan with a lower minimum liquidity and a narrower chain selection and verify the
results change accordingly.

**Acceptance Scenarios**:

1. **Given** a minimum liquidity of 1,000,000 USD, **When** the scan runs, **Then** no reported row has a pool
   with TVL below 1,000,000 USD on either side.
2. **Given** a selection of only Arbitrum and Base, **When** the scan runs, **Then** only venues on those chains
   are scanned and reported.
3. **Given** a configuration that adds a chain with a supported DEX type, **When** the scan runs, **Then** that
   chain's venues appear in the results with no rebuild.

---

### Edge Cases

- A token appears on only one venue → no deviation row (nothing to compare), but its price is still recorded
  in the JSON venue prices.
- Several pools exist for a token on one venue (different quote tokens or fee tiers) → the venue's price comes
  from its most liquid eligible pool; the other pools are not compared against each other.
- Very large spreads (above 50%) usually mean a wrong token mapping, a dead pool or a broken token → such rows
  are kept but flagged "suspect", never silently dropped.
- The chain's wrapped native token has no usable USD price → pools quoted in it are skipped on that chain and
  counted in the coverage summary.
- The same token has different decimals on different chains (e.g. 18 on BNB Chain, 6 elsewhere) → prices are
  still correct because each chain's decimals are applied separately.
- A token on the list has no pool at all on a venue → that venue simply does not report the token.
- A pool's price has not moved for a long time (no trades) → it is still reported; liquidity and the
  "suspect" flag help the researcher judge it.
- An official list maps a token to an address that is not a valid token on that chain → that chain's entry is
  skipped and counted in coverage.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: System MUST build its token universe from the official Uniswap and PancakeSwap token lists,
  restricted to the scanned chains.
- **FR-002**: System MUST treat tokens on different chains as the same asset only when an official list
  declares that cross-chain mapping; tokens without such a mapping are compared only within their own chain.
- **FR-003**: System MUST, for each asset on each venue, consider pools against the chain's USD stablecoins and
  its wrapped native token, across the DEX's fee tiers, and use the pool with the highest USD liquidity as the
  venue's price for that asset.
- **FR-004**: System MUST express every price in USD per 1 unit of the asset: stablecoins count as exactly
  1 USD; the wrapped native token is valued from that chain's most liquid wrapped-native/stablecoin pool.
- **FR-005**: System MUST measure each pool's liquidity as its TVL in USD: the USD value of both tokens held
  by the pool.
- **FR-006**: System MUST, for each asset, produce one deviation row per pair of venues that both have a price,
  with: asset, pair of each side (e.g. ARB/USDC), cheaper venue and more expensive venue (chain, DEX, pool fee
  tier), comparison type (cross-chain or same-chain), spread `(high − low) / low × 100%`, both USD prices, and
  both pools' TVL.
- **FR-007**: System MUST report only rows where both pools meet the minimum liquidity (default 50,000 USD)
  and the spread meets the minimum spread (default 0.5%), sorted by spread descending.
- **FR-008**: System MUST flag rows with a spread above 50% as "suspect".
- **FR-009**: System MUST print the top N rows (default 30) as a terminal table, followed by a coverage summary:
  chains, venues, assets and pools scanned, and everything skipped with the reason.
- **FR-010**: System MUST write each scan to a CSV file (deviation rows) and a JSON file (deviation rows, all
  observed venue prices with pool, quote, fee tier and TVL, plus metadata: scan start and end time in UTC, the
  block read on each chain, settings, coverage), named with the scan's UTC timestamp, never overwriting earlier
  scans.
- **FR-011**: System MUST read all prices and balances on a given chain at a single block, recorded in the
  metadata.
- **FR-012**: System MUST continue the scan when a chain, venue or pool fails, and report what was skipped.
- **FR-013**: System MUST let the researcher set minimum liquidity, minimum spread, top N, output folder, and
  the chains/venues to scan, and add a chain using an already-supported DEX type, through configuration or
  command-line options only.
- **FR-014**: System MUST ship with defaults: Uniswap v3 on Ethereum, Arbitrum, Base, BNB Chain, Optimism,
  Polygon, Avalanche; PancakeSwap v3 on Ethereum, Arbitrum, Base, BNB Chain.
- **FR-015**: System MUST only read public data: no private keys or wallet credentials, no transactions.
- **FR-016**: The existing price monitor (feature 001) MUST keep working unchanged.

### Key Entities

- **Chain**: an EVM network with its endpoint, USD stablecoins and wrapped native token.
- **Venue**: a DEX on a chain (e.g. "PancakeSwap v3 · Base"); the unit being compared.
- **Asset**: a token identity across chains, as declared by an official list; maps to one token per chain.
- **Token**: an on-chain token (chain, address, symbol, decimals).
- **Pool**: a liquidity pool for an asset and a quote token on a venue, with fee tier, USD price and TVL.
- **Venue Price**: the price of an asset on a venue, taken from that venue's most liquid eligible pool.
- **Deviation**: two venue prices for the same asset — cheaper side, more expensive side, comparison type,
  spread %, TVL of both sides, suspect flag.
- **Scan Report**: one scan's deviations, venue prices, coverage and metadata (times, blocks, settings).

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: A full scan with the default configuration (≈ 300 assets × 11 venues) finishes within 10 minutes
  using free public network endpoints.
- **SC-002**: Every reported price is within 0.1% of the same pool's price at the recorded block, as shown by a
  block explorer or the DEX's own interface.
- **SC-003**: Every reported spread can be recomputed from the two reported prices to within 0.01 percentage
  points.
- **SC-004**: When all endpoints are healthy, at least 95% of the venue × asset combinations in scope are
  scanned, and the coverage summary accounts for 100% of the rest.
- **SC-005**: The CSV opens in a spreadsheet with no manual cleanup (one header row, one deviation per row,
  consistent columns).
- **SC-006**: Adding a chain that uses Uniswap v3 or PancakeSwap v3 requires zero code changes.

## Assumptions

- Read-only research use: the tool reports deviations; it does not judge profitability after swap fees,
  gas, slippage or bridge costs. Pool fee tier and TVL are shown so the researcher can judge.
- Prices are pool spot prices at the recorded block, not prices achievable for a given trade size.
- USD stablecoins used as quotes (e.g. USDC, USDT) count as exactly 1 USD and are not themselves scanned as
  assets in this phase; de-peg research is out of scope.
- Within one venue only the most liquid pool per asset is used; comparing pools of the same DEX against each
  other (different fee tiers) is out of scope.
- Cross-chain comparisons are not atomic: chains are read at their own blocks within the same scan, a few
  seconds apart.
- Default thresholds (50,000 USD minimum TVL, 0.5% minimum spread, top 30, suspect above 50%) are starting
  points chosen for majors and mid-caps and are expected to be tuned.
- Uniswap v3 on BNB Chain and Avalanche, and PancakeSwap v3 on Ethereum/Arbitrum/Base, use already-supported
  pool types (docs/research/2026-12-dex-bridge-landscape.md).
- Free public endpoints may rate-limit large scans; the researcher can supply their own endpoints.
- Out of scope: trading or execution, CEX prices, alerts, a history database, Aero / Uniswap v4 / PancakeSwap
  Infinity / Curve / Fluid (later phases), non-EVM chains, fee-on-transfer and rebasing token correctness.
