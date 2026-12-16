# indie — read-only DEX price research tools (Rust)

One binary, `dex-spread`, in `crates/dex-spread/`. It only reads on-chain state through public
JSON-RPC `eth_call`s. It never holds keys, signs anything or sends transactions.

- `dex-spread --once`: price of a few configured assets on several DEXes and chains, with min/max/spread
  (feature 001, `specs/001-dex-price-spread/`).
- `dex-spread scan`: multichain spread scanner (feature 002, `specs/002-multichain-spread-scanner/`).

## Scanner

`scan` takes every token from the vendored token lists (Uniswap default list and PancakeSwap lists, see
`crates/dex-spread/data/tokenlists/SOURCES.md`). It groups the same token across chains using the lists'
`bridgeInfo`, then looks up its Uniswap v3 and PancakeSwap v3 pools against each chain's stablecoins and
wrapped native token on 7 EVM chains (Ethereum, Arbitrum, Base, BNB Chain, Optimism, Polygon, Avalanche).
For each pool it reads the price and both token balances at one pinned block per chain. It then reports
every pair of venues, cross-chain and same-chain, where the same token's USD price differs, with the
spread % and the TVL (USD) on both sides.

```bash
cargo run --release -p dex-spread -- scan
```

```bash
cargo run --release -p dex-spread -- scan --chains arbitrum,base --min-tvl-usd 1000000 --min-spread-bps 100 --top 50
```

```bash
cargo run --release -p dex-spread -- scan --config my-scan.toml --token-list my.tokenlist.json --out research/scans
```

| Option | Default | Meaning |
|---|---|---|
| `--config <PATH>` | built-in `crates/dex-spread/config/scan.toml` | chains, RPC URLs, quotes (stables + wrapped native), venues, settings |
| `--token-list <PATH>` (repeatable) | built-in snapshots | replace the token universe (Token Lists JSON) |
| `--chains <k1,k2>` | all | scan only these chain keys |
| `--min-tvl-usd <USD>` | 50000 | minimum pool TVL on **both** sides |
| `--min-spread-bps <BPS>` | 50 (0.5 %) | minimum spread |
| `--top <N>` | 30 | rows printed; the files always contain every row |
| `--out <DIR>` | `scans` | output folder |

Spreads above 50 % (`suspect_spread_bps`) are flagged `⚠ suspect`. They are usually a wrong token mapping
or a dust pool, not an opportunity.

**RPC endpoints**: the defaults are public publicnode.com endpoints. Override any chain with
`RPC_URL_<CHAIN KEY>`, for example `RPC_URL_ETHEREUM=https://…`. Keep URLs that contain API keys in
environment variables, never in the config file.

**Output**: progress lines go to stderr. Stdout gets the ranked table, then a per-chain coverage summary
(block, candidates, pools found/read, dropped pools by reason, skipped chains with the reason). Every
scan also writes `scans/scan-<UTC>.csv` (one row per deviation) and `scans/scan-<UTC>.json` (settings,
token lists, coverage, all venue prices, deviations). Existing files are never overwritten. Formats:
`specs/002-multichain-spread-scanner/contracts/output.md`.

**Exit codes**: 0 = scan finished (even if some chains were skipped); 1 = no chain could be scanned or
the files could not be written; 2 = invalid option or config. The error message names the entry.

**How prices are computed**: exact integer math (U256/U512) from `sqrtPriceX96`. A pool quoted in the
wrapped native token is converted to USD through that chain's deepest wrapped-native/stablecoin pool,
and stablecoins are taken as exactly 1 USD. Each venue's price for an asset comes from its highest-TVL
pool. TVL is the pool's token balances × USD prices. See `specs/002-multichain-spread-scanner/research.md`.

Contracts: [CLI](specs/002-multichain-spread-scanner/contracts/cli-scan.md) ·
[config](specs/002-multichain-spread-scanner/contracts/scan-config.md) ·
[output files](specs/002-multichain-spread-scanner/contracts/output.md).

## Development

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```
