# Research: DEX Price Spread Monitor

All facts below were checked on 2026-12-16 against primary sources (crates.io API, official
Uniswap / PancakeSwap repositories and npm packages). Live RPC calls could not be made from the
build container (network allowlist), so RPC endpoints are unverified — see R8.

## R1. EVM client library
- **Decision**: `alloy` 2.8 with `default-features = false`, features `std`, `reqwest-rustls-tls`,
  `provider-http`, `contract`, `sol-types`.
- **Rationale**: current standard Rust EVM library; `sol!` macro gives typed contract bindings;
  one provider type works for every EVM chain. Leaving out default features drops all signer implementations (only the `alloy-signer` trait crate remains, required by `alloy-network`),
  which enforces Constitution VI (read-only) at the dependency level.
- **Alternatives**: `ethers-rs` (deprecated in favour of alloy); raw JSON-RPC via `reqwest`
  (would hand-roll ABI encoding — more code, more bugs).

## R2. Supporting crates (latest stable on crates.io)
| Need | Crate | Version |
|---|---|---|
| Async runtime, timeouts, Ctrl+C | `tokio` (rt-multi-thread, macros, time, signal) | 1.54 |
| CLI flags | `clap` (derive) | 4.6 |
| Config parsing | `serde` (derive) + `toml` | 1.0 / 1.2 |
| Terminal table + colours | `comfy-table` | 8.0 |
| Error context in `main` | `anyhow` | 1.0 |
| Concurrent joins | `futures` | 0.3 |
- **Alternatives**: `ratatui` for a full TUI — rejected (Simplicity First; a redrawn table is enough).

## R3. How to read a price from a v3 pool
- **Decision**: call `slot0()` and read `sqrtPriceX96` (Q64.96). Raw price token1/token0 is
  `sqrtPriceX96² / 2^192`. USD price of the asset, scaled by 10^18, computed in `U512`:
  - asset is token0: `sqrtP² · 10^(dec_asset + 18) / (2^192 · 10^dec_quote)`
  - asset is token1: `2^192 · 10^(dec_asset + 18) / (sqrtP² · 10^dec_quote)`
  - token0 is the lower address (v3 invariant), so ordering is known without an extra call.
- **Rationale**: exact integer math (Constitution IV); `sqrtP` < 2^160 so `sqrtP²` < 2^320, which fits
  `U512` with room for the 10^k factors.
- **Alternatives**: `QuoterV2` quote for a trade size (gives executable price, but needs a size
  parameter and is a heavier call — out of scope per spec Assumptions); `f64` math (forbidden).

## R4. Choosing the pool ("most liquid", FR-013)
- **Decision**: at startup, for each asset × venue call `factory.getPool(asset, quote, fee)` for each
  fee tier of the DEX kind; for non-zero pools call `liquidity()` and keep the pool with the largest
  value. Cache the choice for the session; retry discovery on the next refresh if it failed.
- **Rationale**: `liquidity()` (active in-range L) is comparable between pools of the *same* token
  pair because they share raw units. One quote token per chain keeps this comparison valid
  (pools quoted in different stablecoins with different decimals would not be comparable).
- **Fee tiers**: Uniswap v3 `100, 500, 3000, 10000`; PancakeSwap v3 `100, 500, 2500, 10000`.
- **Alternatives**: hard-code pool addresses in config (burden on the user, breaks when liquidity
  moves); re-pick pools every refresh (4× more RPC calls for little gain).

## R5. Uniswap v3 vs PancakeSwap v3 differences
- `factory.getPool(address,address,uint24)` and `pool.liquidity()` are identical.
- `slot0()` differs: Uniswap `feeProtocol` is `uint8`, PancakeSwap `feeProtocol` is `uint32`.
- **Decision**: a closed `DexKind` enum (`uniswap_v3`, `pancake_v3`) selecting the `slot0` binding and
  fee tiers. New chains using an existing kind need config only (Constitution V).

## R6. Addresses (verified)
Factories — Uniswap `sdk-core/src/addresses.ts`; PancakeSwap `pancake-v3-contracts/deployments/bscMainnet.json`:
| Venue | Factory |
|---|---|
| Uniswap v3 · Ethereum | `0x1F98431c8aD98523631AE4a59f267346ea31F984` |
| Uniswap v3 · Arbitrum | `0x1F98431c8aD98523631AE4a59f267346ea31F984` |
| Uniswap v3 · Base | `0x33128a8fC17869897dcE68Ed026d694621f6FDfD` |
| PancakeSwap v3 · BNB Chain | `0x0BFbCF9fa4f9C56B0F40a671Ad40E0805A091865` |

Tokens — `@uniswap/default-token-list` 23.0.0; BTCB from `@pancakeswap/tokens` 0.10.1:
| Chain | Token | Address | Decimals |
|---|---|---|---|
| Ethereum | WETH | `0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2` | 18 |
| Ethereum | WBTC | `0x2260FAC5E5542a773Aa44fBCfeDf7C193bc2C599` | 8 |
| Ethereum | USDC | `0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48` | 6 |
| Arbitrum | WETH | `0x82aF49447D8a07e3bd95BD0d56f35241523fBab1` | 18 |
| Arbitrum | WBTC | `0x2f2a2543B76A4166549F7aaB2e75Bef0aefC5B0f` | 8 |
| Arbitrum | USDC | `0xaf88d065e77c8cC2239327C5EDb3A432268e5831` | 6 |
| Base | WETH | `0x4200000000000000000000000000000000000006` | 18 |
| Base | cbBTC | `0xcbB7C0000aB88B473b1f5aFd9ef808440eed33Bf` | 8 |
| Base | USDC | `0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913` | 6 |
| BNB Chain | ETH (Binance-Peg) | `0x2170Ed0880ac9A755fd29B2688956BD959F933F8` | 18 |
| BNB Chain | BTCB | `0x7130d2A12B9BCbFAe4f2634d864A1Ee1Ce3Ead9c` | 18 |
| BNB Chain | USDT | `0x55d398326f99059fF775485246999027B3197955` | 18 |

Note BNB Chain stablecoins use **18** decimals, unlike 6 elsewhere — covered by per-chain decimals.

## R7. Quote token per chain
- **Decision**: USDC on Ethereum, Arbitrum, Base; USDT on BNB Chain (the dominant stable on BSC).
- **BTC token per chain**: WBTC (Ethereum, Arbitrum), cbBTC (Base), BTCB (BNB Chain). Liquidity
  ranking could not be checked live; all are config and can be swapped without code changes.

## R8. Default RPC endpoints
- **Decision**: PublicNode free endpoints, overridable by `RPC_URL_<CHAIN_KEY>` env vars
  (`RPC_URL_ETHEREUM`, `RPC_URL_ARBITRUM`, `RPC_URL_BASE`, `RPC_URL_BNB`):
  `https://ethereum-rpc.publicnode.com`, `https://arbitrum-one-rpc.publicnode.com`,
  `https://base-rpc.publicnode.com`, `https://bsc-rpc.publicnode.com`.
- **Risk**: unverified from the build container; free endpoints may rate-limit. Per refresh the tool
  makes 8 `slot0` calls (2 assets × 4 venues) — ~1.6 req/s at a 5 s interval, within typical free limits.
- **Alternatives**: chain-official endpoints (none exists for Ethereum); Multicall3 batching — deferred
  (YAGNI at 2 calls per chain per refresh).

## R9. Terminal output
- **Decision**: `comfy-table`; in watch mode clear the screen with ANSI `ESC[2J ESC[H` before each
  redraw; cheapest venue green, most expensive red. One-shot mode prints once with no clearing.
- **Alternatives**: `ratatui` — rejected as over-built for a single table.
