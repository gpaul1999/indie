# Research: Multichain DEX Spread Scanner

Checked 2026-12-16 against primary sources (official GitHub repos, npm packages, crates.io, the alloy 2.8
source). Builds on [001 research](../001-dex-price-spread/research.md) and
[docs/research/2026-12-dex-bridge-landscape.md](../../docs/research/2026-12-dex-bridge-landscape.md).
Live RPC calls are not possible from the build container; RPC behaviour is validated by quickstart.md.

## R1. Token universe and asset identity
- **Decision**: embed snapshots of the official lists in the binary, overridable with `--token-list`:
  - `@uniswap/default-token-list` **23.0.0** (2,178 tokens, 862 KB). 1,263 tokens carry
    `extensions.bridgeInfo` = `{ "<chainId>": { "tokenAddress": … } }`; 286 Ethereum tokens map to ≥ 1 other
    scanned chain.
  - `pancakeswap/token-list` repo @ `2630b51`: `pancakeswap-extended.json` (BNB Chain, 428 tokens, v2.16.245),
    `pancakeswap-eth-default.json` (80), `pancakeswap-arbitrum-default.json` (61), `pancakeswap-base-default.json`
    (27). **None has `bridgeInfo`.**
- **Asset identity**: tokens are nodes `(chainId, address)`; every `bridgeInfo` entry is an edge; connected
  components = assets (union-find). PancakeSwap tokens join a component only when the same `(chainId, address)`
  node exists from the Uniswap list; otherwise they form single-chain assets (same-chain comparisons only, per
  spec FR-002). Asset label = symbol of its Ethereum member if any, else of its first member in list order.
- **Rationale**: official, reviewed lists; embedding makes scans reproducible (the snapshot versions are written
  into each scan's metadata). Union-find is ~20 lines and handles mappings declared on either side.
- **Alternatives**: fetch lists at runtime from `tokens.uniswap.org` (not reproducible, extra network host);
  CoinGecko lists (more tokens, weaker curation); on-chain discovery of all pools (rejected by the user).

## R2. Quote tokens per chain (verified in the Uniswap list)
| Chain | Stablecoins (= 1 USD) | Wrapped native |
|---|---|---|
| Ethereum | USDC `0xA0b8…eB48` (6), USDT `0xdAC1…1ec7` (6) | WETH `0xC02a…6Cc2` |
| Arbitrum | USDC `0xaf88…5831` (6) | WETH `0x82aF…Bab1` |
| Base | USDC `0x8335…2913` (6), USDT `0xfde4…9bb2` (6) | WETH `0x4200…0006` |
| BNB Chain | USDT `0x55d3…7955` (18), USDC `0x8AC7…580d` (18) | WBNB `0xbb4C…095c` |
| Optimism | USDC `0x0b2C…Ff85` (6), USDT `0x94b0…8e58` (6) | WETH `0x4200…0006` |
| Polygon | USDC `0x3c49…3359` (6), USDT `0xc213…8e8F` (6) | WPOL (listed as WMATIC) `0x0d50…1270` |
| Avalanche | USDC `0xB97E…8a6E` (6), USDT `0x9702…A8c7` (6) | WAVAX `0xB31f…6c7` |

Full addresses live in `config/scan.toml`. Arbitrum USDT (USD₮0) is not in the official Uniswap list → not
included (can be added by config). DAI and bridged variants (USDC.e) are not quotes in this phase.

## R3. Venues (factories verified)
| Venue | Factory | Source |
|---|---|---|
| Uniswap v3 · Ethereum, Arbitrum, Optimism, Polygon | `0x1F98431c8aD98523631AE4a59f267346ea31F984` | Uniswap sdk-core `addresses.ts` (DEFAULT) |
| Uniswap v3 · Base | `0x33128a8fC17869897dcE68Ed026d694621f6FDfD` | same |
| Uniswap v3 · BNB Chain | `0xdB1d10011AD0Ff90774D0C6Bb92e5C5c8b4461F7` | same (`BNB_ADDRESSES`) |
| Uniswap v3 · Avalanche | `0x740b1c1de25031C31FF4fC9A62f554A55cdC1baD` | same (`AVALANCHE_ADDRESSES`) |
| PancakeSwap v3 · Ethereum, Arbitrum, Base, BNB Chain | `0x0BFbCF9fa4f9C56B0F40a671Ad40E0805A091865` | `@pancakeswap/v3-sdk` 3.10.4 `FACTORY_ADDRESSES` |
Fee tiers and `slot0` ABIs are those of feature 001 (`DexKind`).

## R4. Batching: Multicall3 via alloy
- **Decision**: alloy 2.8 `provider.multicall().dynamic::<Call>()` + `extend(...)` + `.block(id)` +
  `aggregate3()` (per-call `allowFailure`). Multicall3 is at `0xcA11bde05977b3631167028862bE2a173976CA11` on all
  7 chains (mds1/multicall3 `deployments.json`). Chunk size default 300 calls per request (config `batch_size`),
  at most 4 requests in flight per chain, 20 s request timeout, one retry on transport error.
- **Volume estimate (default config)**: pool discovery ≈ Σ venues × tokens-on-chain × quotes × 4 tiers ≈ 35k
  `getPool` calls ≈ 120 requests; reads ≈ 3 calls per found pool (slot0 + 2 × balanceOf) ≈ 10k calls ≈ 35
  requests. Well inside SC-001 (10 min) even at ~1 s per request.
- **Alternatives**: one `eth_call` per call (35k+ requests — would hit rate limits); computing pool addresses
  by CREATE2 (saves the discovery round but needs per-deployer init-code hashes; keep as later optimisation).

## R5. Consistent reads (FR-011)
- **Decision**: per chain, discovery runs at `latest`; then fetch `eth_blockNumber`, and run all price/balance
  reads with `.block(n)`. Record `n` per chain in the metadata.
- **Risk**: non-archive public nodes keep ~128 recent states; on Arbitrum (~0.25 s blocks) that is ~30 s.
  The pinned phase is only ~10 requests per chain, so it fits; on a "missing state" error the chain's read
  phase is retried once at a fresh block (recorded).

## R6. Valuation math (Constitution IV)
- Pool price in quote units (×10^18) = existing `price::sqrt_price_to_usd` with the quote's decimals (its result
  is "quote per asset"; it equals USD when the quote is a stablecoin).
- Wrapped-native USD price = price from the chain's highest-TVL wrapped-native/stablecoin pool.
- Asset USD price = quote price × quote USD / 10^18. TVL USD = bal_asset·p_asset/10^dec_asset +
  bal_quote·p_quote/10^dec_quote (all `U256`, ×10^18).
- Spread in bp100 (percent × 10^4) as in 001: `(hi − lo)·10^6 / lo`.
- Thresholds are integers: `min_tvl_usd` (whole USD), `min_spread_bps`, `suspect_spread_bps` (basis points;
  1 bps = 100 bp100). No floats in config or core.

## R7. New crates (latest stable on crates.io)
| Need | Crate | Version | Why |
|---|---|---|---|
| Parse token lists, write JSON | `serde_json` | 1.0.157 | already in the tree via alloy |
| Write CSV with correct quoting | `csv` | 1.4 | de-facto standard; hand-rolled quoting is error-prone |
| UTC timestamps (file names, metadata) | `jiff` | 1.1 | maintained, small; avoids hand-rolled calendar math |

## R8. Default RPC endpoints (unverified from the container)
New chains: `https://optimism-rpc.publicnode.com`, `https://polygon-bor-rpc.publicnode.com`,
`https://avalanche-c-chain-rpc.publicnode.com`; existing four as in 001. All overridable by `RPC_URL_<CHAIN>`.

## R9. CLI shape
- **Decision**: subcommand `dex-spread scan …` in the existing binary; `dex-spread --once` keeps working
  unchanged (FR-016) via clap's optional subcommand. Reuses `price`, `dex` (sol bindings, fee tiers) and
  `format::format_price/format_spread`.
- **Alternatives**: a second crate/binary (needs splitting dex-spread into lib + bin first — more churn now).
