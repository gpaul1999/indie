# Contract: `dex-spread` command line

```
dex-spread [--once] [--interval <SECS>] [--config <PATH>]
```
| Flag | Default | Meaning |
|---|---|---|
| `--once` | off | fetch once, print the table, exit (User Story 1) |
| `--interval <SECS>` | `settings.interval_secs` (5) | watch-mode refresh interval (FR-006) |
| `--config <PATH>` | built-in `config/default.toml` | use another config file (FR-010) |

Environment: `RPC_URL_<CHAIN_KEY>` overrides a chain's endpoint, e.g. `RPC_URL_BASE=https://…`.

## Output (stdout)
Header line: `Updated <HH:MM:SS UTC> · refresh <N>s` (watch mode) / `Updated <HH:MM:SS UTC>` (once).
Then one table:

| Asset | Venue | Token | Price (USD) | Status |
|---|---|---|---|---|
| ETH | Uniswap v3 · Arbitrum | WETH/USDC | 3,000.00 | ▼ cheapest |
| ETH | Uniswap v3 · Base | WETH/USDC | 3,015.00 | ▲ most expensive |
| ETH | PancakeSwap v3 · BNB Chain | ETH/USDT | 3,010.20 | |
| ETH | Uniswap v3 · Ethereum | WETH/USDC | — | unavailable: timeout |

followed per asset by: `ETH  min 3,000.00 (Uniswap v3 · Arbitrum)  max 3,015.00 (Uniswap v3 · Base)  spread 0.50%`
(`spread n/a` when fewer than 2 fresh prices). Stale rows show the last price and `stale 12s: <reason>`.
Cheapest row green, most expensive row red when stdout is a terminal.

## Exit codes
| Code | When |
|---|---|
| 0 | `--once` finished (even if some venues were unavailable), or watch mode stopped by Ctrl+C |
| 2 | invalid flags or invalid config (message names the offending entry, FR-011) |
