# Data Model: Multichain DEX Spread Scanner

Money is `U256` scaled by 10^18 (`UsdPrice`, as in 001). Percentages are integers: bps (1/100 %) in config,
bp100 (1/10,000 %) in results. No floats anywhere except never (display formatting uses integer math too).

## Configuration (`config/scan.toml`, validated at startup)

### ScanSettings
| Field | Type | Rule |
|---|---|---|
| `min_tvl_usd` | u64 | ≥ 0, default 50,000 (FR-007) |
| `min_spread_bps` | u32 | ≥ 1, default 50 (= 0.5 %) (FR-007) |
| `suspect_spread_bps` | u32 | > `min_spread_bps`, default 5,000 (= 50 %) (FR-008) |
| `top` | usize | ≥ 1, default 30 (FR-009) |
| `out_dir` | path | default `scans` (FR-010) |
| `batch_size` | usize | 1–1,000, default 300 (calls per multicall request) |
| `request_timeout_secs` | u64 | ≥ 1, default 20 |

### ScanChain — key e.g. `polygon`
| Field | Type | Rule |
|---|---|---|
| `name` | String | non-empty |
| `chain_id` | u64 | > 0, unique across chains; used to match token-list `chainId` |
| `rpc_url` | String | overridden by env `RPC_URL_<KEY uppercased>` |
| `wrapped_native` | Token (001) | non-zero address |
| `stables` | Vec<Token> | ≥ 1 entry, addresses distinct from `wrapped_native` |

### ScanVenue
Same fields and rules as 001 `Venue` (`name`, `kind`, `chain`, `factory`); `chain` must be a ScanChain key.

### CLI overrides
`--min-tvl-usd`, `--min-spread-bps`, `--top`, `--out`, `--chains <k1,k2>` override the settings; same rules.

## Token universe

### ListedToken (from a token list)
| Field | Type | Rule |
|---|---|---|
| `chain_id` | u64 | kept only if it matches a scanned chain |
| `address` | Address | valid, non-zero; node identity is `(chain_id, address)` |
| `symbol` | String | display only |
| `decimals` | u8 | ≤ 36, else token skipped (coverage) |
| `bridge_info` | Map<chainId, Address> | edges for asset grouping (Uniswap list only) |

### Asset
`id` (stable index), `label` (Ethereum member's symbol, else first member's), `members: Map<chain_id, ListedToken>`.
Built by union-find over `bridge_info` edges. A component with two tokens on the **same** chain keeps the first
in list order and records the other as skipped (ambiguous mapping). Stablecoins and wrapped natives listed in
ScanChain are quotes: stablecoins are never scanned as assets; a wrapped native is scanned only against stables.

## Scan runtime

### PoolCandidate → Pool
| Field | Type | Notes |
|---|---|---|
| `venue` | venue index | |
| `asset` / `quote` | Token | quote ∈ stables ∪ {wrapped_native}, quote ≠ asset |
| `fee` | u32 | from `DexKind::fee_tiers()` |
| `address` | Address | from `getPool`; zero → candidate dropped |
| `sqrt_price_x96`, `bal_asset`, `bal_quote` | U256 | read at the chain's pinned block |
| `asset_is_token0` | bool | `asset.address < quote.address` |
| `price_usd`, `tvl_usd` | UsdPrice | computed (research.md R6); pool dropped if quote USD unknown |

### VenuePrice — one per (asset, venue)
The Pool with the highest `tvl_usd` (ties → lower fee tier, then lower address). Fields: asset, venue, pool,
pair label `"{asset symbol}/{quote symbol}"`, `price_usd`, `tvl_usd`, `fee`.

### Deviation — one per unordered pair of VenuePrices of the same asset
| Field | Rule |
|---|---|
| `low` / `high` | the cheaper / more expensive VenuePrice (tie → config venue order) |
| `kind` | `cross-chain` if chains differ, else `same-chain` |
| `spread_bp100` | `(high − low) · 10^6 / low`; pairs with `low = 0` are skipped |
| `suspect` | `spread_bp100 > suspect_spread_bps · 100` |
Reported only if `spread_bp100 ≥ min_spread_bps · 100` and both `tvl_usd ≥ min_tvl_usd · 10^18`.
Sort: `spread_bp100` desc, then higher `min(tvl_low, tvl_high)` first, then asset label.

### Coverage
Per chain: `status` (`ok` | `skipped{reason}`), `block`, counts of tokens, candidates, pools found, pools read,
pools dropped with reason counts (`call failed`, `no quote price`, `zero liquidity`), assets with ≥ 1 venue price.
Global: skipped list entries (bad decimals, ambiguous mapping, unknown chain).

### ScanReport
`started_at`, `finished_at` (UTC), `settings`, `token_lists` (name + version), per-chain `block`, `coverage`,
`venue_prices` (all), `deviations` (filtered, sorted).
