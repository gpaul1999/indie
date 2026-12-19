# Contract: scan output files

Written to `<out>/scan-<YYYYMMDDTHHMMSSZ>.csv` and `.json` (UTC start time). If a name exists, `-2`, `-3`… is
appended; files are never overwritten.

## CSV — one row per reported deviation, header row first, comma-separated, RFC 4180 quoting
| Column | Example | Notes |
|---|---|---|
| `rank` | 1 | sort order |
| `asset` | ARB | asset label |
| `type` | cross-chain | or `same-chain` |
| `spread_pct` | 1.2000 | 4 decimals, from `spread_bp100` exactly |
| `suspect` | false | |
| `low_chain`, `low_dex`, `low_fee_bps`, `low_pair`, `low_pool`, `low_price_usd`, `low_tvl_usd` | Arbitrum, Uniswap v3, 5, ARB/USDC, 0x…, 1.000000000000000000, 2000000.00 | prices with 18 decimals (exact), TVL with 2 |
| `high_chain`, `high_dex`, `high_fee_bps`, `high_pair`, `high_pool`, `high_price_usd`, `high_tvl_usd` | Ethereum, Uniswap v3, 30, ARB/WETH, 0x…, 1.012000000000000000, 400000.00 | |
| `low_block`, `high_block` | 412345678, 23456789 | block each side was read at |

## JSON
```json
{
  "started_at": "2026-12-16T14:05:09Z",
  "finished_at": "2026-12-16T14:06:40Z",
  "settings": { "min_tvl_usd": 50000, "min_spread_bps": 50, "suspect_spread_bps": 5000, "top": 30, "chains": ["…"] },
  "token_lists": [{ "name": "Uniswap Labs Default", "version": "23.0.0" }],
  "chains": [{ "key": "arbitrum", "name": "Arbitrum", "status": "ok", "reason": null, "block": 412345678,
               "coverage": { "tokens": 0, "candidates": 0, "pools_found": 0, "pools_read": 0, "assets_priced": 0,
                             "dropped": { "call failed": 0 }, "read_retried": false } }],
  "skipped": [{ "item": "…", "reason": "…" }],
  "venue_prices": [{ "asset": "ARB", "chain": "arbitrum", "dex": "Uniswap v3", "fee_bps": 5, "pair": "ARB/USDC", "pool": "0x…", "price_usd": "1.000000000000000000", "tvl_usd": "2000000.00", "block": 412345678 }],
  "deviations": [{ "rank": 1, "asset": "ARB", "type": "cross-chain", "spread_pct": "1.2000", "suspect": false, "low": { "…": "same fields as venue_prices" }, "high": { "…": "…" } }]
}
```
Decimal values are strings to keep exactness.

- `chains[].reason`: why a chain was skipped (`status: "skipped"`), RPC URLs replaced by `<rpc_url>`; `null` when ok.
- `coverage.dropped`: pools read but not priced, by reason: `call failed`, `no quote price`, `zero liquidity`,
  `overflow` (value does not fit in 256 bits).
- `coverage.read_retried`: `true` when the pinned read failed once and was repeated at a fresh block.
