# Data Model: DEX Price Spread Monitor

All prices are `UsdPrice` = `U256` USD amount scaled by 10^18 (no floats in core, Constitution IV).

## Configuration entities (loaded once, validated at startup)

### Settings
| Field | Type | Rule |
|---|---|---|
| `interval_secs` | u64 | ≥ 1, default 5 (FR-006) |
| `timeout_secs` | u64 | ≥ 1, default 3 (FR-007) |

### Chain — key e.g. `ethereum`
| Field | Type | Rule |
|---|---|---|
| `name` | String | non-empty, display name |
| `chain_id` | u64 | > 0 |
| `rpc_url` | Url | overridden by env `RPC_URL_<KEY uppercased>` if set (FR-010) |
| `quote` | Token | the USD stablecoin used on this chain |

### Token
| Field | Type | Rule |
|---|---|---|
| `symbol` | String | non-empty |
| `address` | Address | valid 20-byte hex, non-zero |
| `decimals` | u8 | ≤ 36 |

### Venue — a DEX deployed on a chain
| Field | Type | Rule |
|---|---|---|
| `name` | String | display name, e.g. "Uniswap v3" |
| `kind` | DexKind | `uniswap_v3` \| `pancake_v3` (selects `slot0` ABI and fee tiers) |
| `chain` | chain key | must exist in `chains` |
| `factory` | Address | non-zero |

Display label: `"{venue.name} · {chain.name}"`.

### Asset — key e.g. `ETH`
Map chain key → Token. Every chain key must exist; the token address must differ from that chain's
quote address. An asset is priced on a venue only if it has a token on the venue's chain.

## Runtime entities

### Pool (discovered, cached per asset × venue)
| Field | Type | Notes |
|---|---|---|
| `address` | Address | chosen by max `liquidity()` across fee tiers (FR-013) |
| `fee` | u32 | fee tier of the chosen pool |
| `asset_is_token0` | bool | `asset.address < quote.address` |

### Observation (asset × venue) — state machine
```
            discovery finds no pool
  Pending ───────────────────────────► NoPool
     │  read ok                            
     ▼                                     
   Fresh{price, at} ◄──── read ok ──── Stale{price, at, reason}
     │      ▲                               ▲
     │      └──────── read ok ─── Unavailable{reason}
     └── read fails ──────────────────────► Stale  (keeps last price + age)
  Pending ── read/discovery fails ────────► Unavailable
```
- Only `Fresh` observations from the latest refresh feed the spread (FR-003, FR-008).
- `NoPool` is retried never (pools don't disappear); `Unavailable` retries discovery next refresh.

### SpreadSummary (per asset, pure function of its Fresh observations)
| Field | Type | Rule |
|---|---|---|
| `min` / `max` | UsdPrice + venue | over Fresh only; ties → first in config order |
| `spread_bp100` | Option<U256> | `(max − min) · 10^6 / min` = percent × 10^4; `None` if < 2 Fresh |

Display rounding (explicit, tested): price → 2 decimals, spread → 2 decimals, both round-half-up.
Example: min 3000.00, max 3015.00 → `spread_bp100 = 5000` → "0.50%".
