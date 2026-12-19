# Contract: `dex-spread` command line

```
dex-spread
```
Fetches once, prints the table and exits (User Story 1). Uses the built-in `config/default.toml`.
The `--once`, `--interval` and `--config` flags planned here were dropped on 2026-12-19 together with
User Story 2 (`dex-spread watch`, feature 003, covers repeated runs).

Environment: `RPC_URL_<CHAIN_KEY>` overrides a chain's endpoint, e.g. `RPC_URL_BASE=https://…`.

## Output (stdout)
Header line: `Updated <HH:MM:SS UTC>`.
Then one table:

| Asset | Venue | Token | Price (USD) | Status |
|---|---|---|---|---|
| ETH | Uniswap v3 · Arbitrum | WETH/USDC | 3,000.00 | ▼ cheapest |
| ETH | Uniswap v3 · Base | WETH/USDC | 3,015.00 | ▲ most expensive |
| ETH | PancakeSwap v3 · BNB Chain | ETH/USDT | 3,010.20 | |
| ETH | Uniswap v3 · Ethereum | WETH/USDC | — | unavailable: timeout |

followed per asset by: `ETH  min 3,000.00 (Uniswap v3 · Arbitrum)  max 3,015.00 (Uniswap v3 · Base)  spread 0.50%`
(`spread n/a` when fewer than 2 fresh prices).
Cheapest row green, most expensive row red when stdout is a terminal.

## Exit codes
| Code | When |
|---|---|
| 0 | finished (even if some venues were unavailable) |
| 2 | invalid flags or invalid config (message names the offending entry, FR-011) |
