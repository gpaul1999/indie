# Contract: `dex-spread scan`

```
dex-spread scan [--config <PATH>] [--token-list <PATH>]... [--chains <k1,k2,…>]
                [--min-tvl-usd <USD>] [--min-spread-bps <BPS>] [--top <N>] [--out <DIR>]
```
| Option | Default | Meaning |
|---|---|---|
| `--config` | built-in `config/scan.toml` | chains, venues, quotes, settings ([scan-config.md](./scan-config.md)) |
| `--token-list` | built-in snapshots (research.md R1) | replace the token lists (repeatable; Token Lists JSON format) |
| `--chains` | all configured | scan only these chain keys |
| `--min-tvl-usd` | 50000 | minimum pool TVL on both sides |
| `--min-spread-bps` | 100 | minimum spread (100 bps = 1 %) |
| `--top` | 30 | rows shown in the terminal (files always contain all reported rows) |
| `--out` | `scans` | output folder, created if missing |

`RPC_URL_<CHAIN KEY>` overrides an endpoint. `dex-spread` without a subcommand (feature 001) is unchanged.

## Terminal output
1. Progress lines on **stderr** per chain (`polygon: 812 candidates → 143 pools → read at block 65,432,100`).
2. On stdout: header `Scan 2026-12-16T14:05:09Z · 11 venues · 7 chains`, then a table:

| # | Asset | Cheaper (chain · DEX · fee) | Pair | Price | More expensive (chain · DEX · fee) | Pair | Price | Type | Spread | TVL cheap | TVL dear |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | ARB | Arbitrum · Uniswap v3 · 0.05% | ARB/USDC | 1.00 | Ethereum · Uniswap v3 · 0.3% | ARB/WETH | 1.01 | cross-chain | 1.20% | 2,000,000 | 400,000 |

   (Spreads above `suspect_spread_bps` are dropped; prices use ≥ 4 significant decimals below 1 USD.)
3. Coverage summary: per chain status/block/pools, totals, skipped reasons.
4. Last line: paths of the CSV and JSON files.

## Exit codes
| Code | When |
|---|---|
| 0 | scan finished (even if some chains/pools were skipped) |
| 1 | no chain could be scanned at all, or output files could not be written |
| 2 | invalid options or config (message names the entry) |
