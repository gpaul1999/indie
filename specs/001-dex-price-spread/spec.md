# Feature Specification: DEX Price Spread Monitor

**Feature Branch**: `001-dex-price-spread`

**Created**: 2026-12-16

**Status**: Draft

**Input**: User description: "DEX price spread monitor (read-only CLI). Fetch prices of token pairs from major DEXes on multiple EVM chains and show the price difference (spread) of the same asset between chains and between DEXes. Defaults chosen for v1: chains Ethereum, Arbitrum, Base, BNB Chain; DEXes Uniswap v3 (Ethereum, Arbitrum, Base) and PancakeSwap v3 (BNB Chain); prices read directly from pool state via public RPC (no API keys required, RPC URLs overridable by env). Starting assets: ETH (WETH) and BTC (WBTC/BTCB) quoted in USD stablecoins (USDC/USDT), configurable. Output: terminal table refreshed every few seconds showing per-asset price on each chain/DEX, plus min/max and % spread, highlighting the cheapest and most expensive venue. A pool that fails to respond must not stop the others. Out of scope: CEX prices, trading/execution, private keys, alerts, web UI, history storage."

## User Scenarios & Testing *(mandatory)*

### User Story 1 - See the cross-chain spread of an asset right now (Priority: P1)

As a trader researching arbitrage, I run one command and get a table showing, for each asset (ETH, BTC),
its USD price on every configured venue (a DEX on a chain, e.g. "Uniswap v3 · Arbitrum"), the lowest and
highest price, and the spread between them in percent, with the cheapest and most expensive venue marked.

**Why this priority**: This is the core value — knowing where an asset is cheapest and most expensive and
by how much. Everything else builds on it.

**Independent Test**: Run the tool once against the default configuration and verify the table lists every
default venue for ETH and BTC with a price, min, max, spread %, and the cheapest/most expensive venues marked.

**Acceptance Scenarios**:

1. **Given** the default configuration and reachable networks, **When** the user runs the tool in one-shot
   mode, **Then** it prints one table with a row per asset × venue, the min and max price per asset, the
   spread in percent, and exits.
2. **Given** ETH prices of 3,000.00 on venue A and 3,015.00 on venue B, **When** the table is shown,
   **Then** venue A is marked cheapest, venue B most expensive, and the spread is shown as 0.50%.
3. **Given** one venue's network does not respond, **When** the tool runs, **Then** the other venues are
   still shown with prices and the failing venue is shown as unavailable with a short reason.

---

### User Story 2 - Watch the spread update live (Priority: P2) — DROPPED 2026-12-19

> Superseded by `dex-spread watch` (specs/003-telegram-watch), which repeats the scan and pushes deviations
> to Telegram. FR-006's watch mode and SC-005 no longer apply; the tool runs once.

As a trader, I leave the tool running and the table refreshes automatically every few seconds, so I can
watch spreads open and close without re-running anything.

**Why this priority**: Spreads change quickly; a live view is how the user actually spots opportunities,
but it depends on Story 1's table.

**Independent Test**: Start the tool in watch mode, wait for several refresh intervals, and verify the
table is redrawn in place with a fresh "last updated" time each interval, until the user stops it.

**Acceptance Scenarios**:

1. **Given** watch mode with the default interval, **When** the tool runs, **Then** the table refreshes
   every interval and shows when the data was last updated.
2. **Given** a venue that answered before but fails on the latest refresh, **When** the table is redrawn,
   **Then** that venue is marked stale (last known price and its age) and excluded from min/max/spread.
3. **Given** the tool is running, **When** the user presses Ctrl+C, **Then** it exits cleanly.

---

### User Story 3 - Change assets, chains and network endpoints without code changes (Priority: P3)

As the project owner, I add a new asset, a new EVM chain using an already-supported DEX type, or point a
chain at my own RPC endpoint, by editing configuration or setting an environment variable.

**Why this priority**: The project is meant to grow to more chains and tokens; this keeps growth cheap,
but the defaults already deliver value without it.

**Independent Test**: Add a chain entry (or override a chain's endpoint via environment variable) and verify
the new venue appears in the table on the next run with no rebuild.

**Acceptance Scenarios**:

1. **Given** a configuration with an added asset and its token addresses per chain, **When** the tool runs,
   **Then** the asset appears in the table for every venue where it is configured.
2. **Given** an environment variable overriding a chain's endpoint, **When** the tool runs, **Then** that
   endpoint is used instead of the default public one.
3. **Given** an invalid configuration (e.g. malformed address, unknown DEX type), **When** the tool starts,
   **Then** it exits with an error that names the offending entry.

---

### Edge Cases

- A pair has no pool on a venue, or the pool has no liquidity → venue shown as "no pool" for that asset
  and excluded from min/max/spread.
- Only one venue has a price for an asset → price shown, spread shown as "n/a".
- Token decimals differ across chains for the "same" asset (e.g. a stablecoin with 6 decimals on one
  chain and 18 on another) → prices are still correct because each venue's decimals are applied separately.
- A pair is configured in the reverse order (stablecoin/asset instead of asset/stablecoin) → the price is
  still shown as USD per 1 unit of the asset.
- Public endpoint rate-limits or times out → that venue is marked unavailable/stale for this refresh
  only; the next refresh retries it.
- All venues fail → the table shows every venue as unavailable and the tool keeps running in watch mode.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: System MUST read the current price of each configured asset from each configured venue
  (DEX on an EVM chain) using only public, read-only data.
- **FR-002**: System MUST express every price as USD stablecoin per 1 unit of the asset, applying each
  token's decimals per chain.
- **FR-003**: System MUST, per asset, compute the minimum price, the maximum price and the spread as
  `(max − min) / min × 100%`, using only venues with a fresh price.
- **FR-004**: System MUST mark, per asset, the cheapest and the most expensive venue.
- **FR-005**: System MUST display the results as a table in the terminal, one row per asset × venue,
  prices to at least 2 decimal places and spread to 2 decimal places.
- **FR-006**: System MUST support a one-shot mode (fetch, print once, exit) and a watch mode (refresh every
  interval until stopped); the default refresh interval is 5 seconds and is configurable.
- **FR-007**: System MUST query venues independently so that a slow or failing venue does not delay
  or prevent the display of others; each venue query has a timeout (default 3 seconds).
- **FR-008**: System MUST show a venue that failed as "unavailable" (never answered) or "stale" (last
  known price with its age), with a short reason, and exclude it from min/max/spread.
- **FR-009**: System MUST ship with defaults: chains Ethereum, Arbitrum, Base, BNB Chain; DEXes Uniswap v3
  on Ethereum, Arbitrum and Base, PancakeSwap v3 on BNB Chain; assets ETH and BTC quoted in USDC or USDT.
- **FR-010**: System MUST read assets, chains, venues and token details from configuration, and allow each
  chain's network endpoint to be overridden by an environment variable.
- **FR-011**: System MUST validate configuration at startup and exit with a message naming the invalid
  entry.
- **FR-012**: System MUST NOT require, read or store private keys or wallet credentials, and MUST NOT send
  transactions.
- **FR-013**: For each asset on a venue, System MUST use the pool with the most liquidity among that DEX's
  pools for the pair.

### Key Entities

- **Chain**: an EVM network; name, chain ID, network endpoint (default public, overridable).
- **DEX**: a decentralized exchange type deployed on one or more chains (e.g. Uniswap v3, PancakeSwap v3).
- **Venue**: a DEX on a specific chain; the unit the table compares.
- **Asset**: a logical coin compared across venues (e.g. ETH, BTC); maps to a token per chain.
- **Token**: an on-chain token on one chain; address, symbol, decimals (e.g. WETH on Arbitrum).
- **Quote**: a USD stablecoin token the asset is priced against on a venue (USDC or USDT).
- **Price Observation**: asset price on a venue at a time, with status (fresh / stale / unavailable / no pool).
- **Spread Summary**: per asset — min, max, spread %, cheapest venue, most expensive venue.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: A user sees the full default table (2 assets × 4 venues) within 5 seconds of starting the tool
  when networks respond normally.
- **SC-002**: Every displayed price is within 0.1% of the same pool's price shown by a public block explorer
  or DEX interface at the same block.
- **SC-003**: With one venue unreachable, the remaining venues still appear within 5 seconds, and the
  unreachable one is clearly labelled.
- **SC-004**: Adding a new asset or a new chain with an already-supported DEX takes only a configuration
  edit — zero code changes.
- **SC-005**: In watch mode the table refreshes at the configured interval (±1 second) for at least
  1 hour without the tool crashing or growing in memory.

## Assumptions

- Price shown is the pool's current spot (mid) price, not the price achievable for a given trade size;
  slippage, gas and bridge costs are not included in the spread.
- USDC and USDT are both treated as exactly 1 USD; stablecoin de-pegs are out of scope for v1.
- Wrapped variants of the same coin are treated as the same asset (WETH for ETH; WBTC, cbBTC or BTCB for
  BTC, whichever is most liquid on that chain), and the table shows which token was used.
- Default public network endpoints are free and may rate-limit; users can supply their own endpoints.
- Single user, run locally from a terminal; no accounts, no persistence of history.
- Out of scope for v1: CEX prices, trading or execution, alerts/notifications, web UI, historical storage,
  non-EVM chains.
