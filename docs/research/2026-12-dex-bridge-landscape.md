# DEX and bridge landscape: research for multi-DEX, multichain and cross-chain monitoring

- **Date**: 2026-12-16. Every source was accessed on this date.
- **Scope**: the current state (late 2026), not history. It is written for the `dex-spread` monitor in
  `specs/001-dex-price-spread/`, which today reads Uniswap v3 on Ethereum/Arbitrum/Base and PancakeSwap v3 on BNB Chain.
- **How things were checked** (each claim carries one of these tags):
  - **[V]** read directly from the primary source: official GitHub source code, deployment-address files, or npm packages.
    These were cloned or downloaded in this session.
  - **[S]** taken from a search-engine extract of the named primary page (official docs, blog, or DefiLlama). The page
    itself could not be opened, because `defillama.com` and `api.llama.fi` are not on this container's network allowlist
    and the fetch tool was blocked. Treat **[S]** numbers as indicative only.
  - **[3P]** found only in third-party coverage (news, reviews). Low confidence.
  - **unverified**: no adequate source was found.

---

## Summary

1. **The three biggest EVM DEXes are Uniswap, Aero and PancakeSwap.** On DefiLlama's 2026-12-10 snapshot their 24 h
   volumes were Uniswap $1.80B, Aero $797M and PancakeSwap $639M [19][S]. Curve and Fluid come next, at roughly
   $3–5B of 30-day volume each [3P]. **Aero is new**: Aerodrome and Velodrome merged into one DEX, "Aero" (Dromos Labs),
   which launched on 2026-10-21. Aero's code lists 7 chains: Base, Ethereum, OP Mainnet, Arbitrum, Ink, Arc and
   Robinhood Chain [7][8][V], [29][3P].
2. **Balancer is winding down. Do not add it.** The vote passed on 2026-09-29, and pools have been withdrawals-only since
   2026-10-30 [31][32][S][33][3P].
3. **Most new liquidity is in singleton designs, and the price interface differs from v3:**
   - Uniswap v4 and PancakeSwap Infinity CL: `getSlot0(poolId)` on StateView or the PoolManager.
   - Aero/Aerodrome Slipstream: a v3 fork whose `slot0` returns 6 fields (no `feeProtocol`) and whose `getPool` takes a
     **tickSpacing** instead of a fee.
   - Curve: `get_dy` / `price_oracle`. Fluid: a resolver contract. Liquidity Book / Infinity Bin: an `activeId`.

   All of these were checked in source [2][3][4][8][11][12][13][V].
4. **Some DEXes now have cross-chain swaps built in, but the bridging is always done by an outside bridge or intent
   protocol:**
   - PancakeSwap crosschain swaps use Across (EVM↔EVM) and Relay (Solana) [34][S].
   - Uniswap's app crosschain swaps use Across [36][S]. The Uniswap Trading API returns `CHAINED`/`BRIDGE` routes [37][S].
     The public UniswapX contracts contain only same-chain reactors [18][V].
   - Aero's on-chain Metarouter has a `BRIDGE_TOKEN` command built on Hyperlane Warp Routes [7][V].
   - SushiXSwap aggregates Stargate, Squid and Relay through LI.FI [39][S].
5. **Bridges are still independent protocols, and the main ones are active:**
   - Across (SpokePools on 30+ chains including BNB Chain; repo updated 2026-12-08) [15][V].
   - Circle CCTP **V2** (V1 contracts were paused on 2026-12-01) [43][S].
   - Stargate v2 / LayerZero, Wormhole/Portal, Relay, deBridge, Chainlink CCIP and Hyperlane (each has recent commits or
     2026 docs) [65][V].
   - **Hop is effectively abandoned** [57][3P]: last repo commit 2025-10-29 [65][V].
   - **Multichain collapsed in 2023** [60].
   - Router Protocol shut down on 2026-09-30 [67][3P].
6. **For fast fund movement:**
   - USDC: **CCTP V2 Fast Transfer** takes about 8–20 s of attestation from Base or Ethereum, at 0–13 bps [45][S][3P].
     Across is the alternative.
   - ETH: **Across**, with relayer fills in seconds and fees of a few bps on stablecoins [41][3P]. Relay is the alternative.
   - BNB Chain: **CCTP does not carry USDC to or from BNB Chain** [44][S]. Use Across (USDC/USDT/ETH) [40][S] or Stargate
     (USDC/USDT pools) [17][V].
   - Canonical rollup bridges take about 7 days to withdraw to L1 [61][62][S], so they are not usable for arbitrage.
7. **Cheapest next step for the monitor (no new code):** add PancakeSwap v3 on Ethereum/Arbitrum/Base (same factory
   `0x0BFb…1865`) and Uniswap v3 on BNB/Optimism/Polygon/Avalanche. Both reuse existing `DexKind`s [1][6][V]. After that
   come the new kinds, in priority order: `aero_cl` (Slipstream), `uniswap_v4`, `pancake_infinity_cl`, then `curve` and
   `fluid`.
8. **Whether a cross-chain spread can be captured depends on bridge latency, bridge fees and gas, not on the spread
   alone.** A spread is only real if it lasts longer than the bridge fill time and is larger than (swap fees + bridge fee
   + gas on both chains + slippage). The usual way to capture cross-chain arbitrage is **pre-positioned inventory on both
   chains with periodic rebalancing**, not bridging on every trade.

---

## 1. DEX landscape

### 1.1 Ranking evidence (EVM DEXes, late 2026)

DefiLlama groups all versions of a protocol under one parent; for example, "Aero" covers Aerodrome, Velodrome and the
new Aero pools [3P].

| # | DEX | Volume evidence | TVL evidence | Notes |
|---|---|---|---|---|
| 1 | **Uniswap** (v2/v3/v4) | 24 h $1.802B (2026-12-10) [19][S]; ~29.6% of 30 d spot DEX volume to 2026-11-15 [68][3P] | $2.907B (2026-12-02) [20][S]; v4 alone ~$1.05B (2026-11-16) [3P] | #1 on Ethereum, Arbitrum and all chains combined [22][24][S] |
| 2 | **Aero** (Aerodrome + Velodrome) | 24 h $796.8M (2026-12-10) [19][S]; ~10.2% of 30 d [68][3P] | ~$381M ("Aerodrome", 2026-10-19) [S]; post-merger figure unverified | #1 on Base (Nov 30: Aero $664M, Uniswap $232M, Pancake $59M per 24 h) [23][S]; #2 on Arbitrum (Dec 7: $25M per 24 h) [22][S] |
| 3 | **PancakeSwap** (v2/v3/Infinity/StableSwap) | 24 h $638.6M (2026-12-10) [19][S]; ~12.0% of 30 d [68][3P] | $1.653B (undated) [26][S] | #1 on BNB Chain, ~69% of BSC 24 h volume (Nov 23) [21][S] |
| 4 | **Curve** | 30 d $3.1–5.5B (sources conflict) [3P] | $921.9M (undated) [26][S] | Mostly Ethereum (~76% of volume) [3P] |
| 5 | **Fluid DEX** | 30 d ~$3.8–5.3B, ~92% Ethereum [3P]; #3 on Arbitrum on Nov 26 ($15M per 24 h) [22][S] | $179.3M (2026-11-28) [25][S] | DEX built on top of a lending layer (Instadapp) |
| 6 | **Metric** (prop AMM) | 30 d ~$10.0B (to 2026-11-26), of which BSC $2.53B and Arbitrum $395M [28][S] | ~$33.5M [28][S] | **Prop AMM**: market-maker-quoted pools. Not readable with a generic AMM formula. Skip. |
| 7 | SushiSwap | unverified | unverified | v2/v3 forks on many chains; SushiXSwap cross-chain [39] |
| 8 | Camelot (Arbitrum, Algebra) | not in Arbitrum top-3 snapshots; unverified | unverified | Algebra `globalState` [14][V] |
| 9 | LFJ / Trader Joe (Avalanche, Arbitrum) | unverified | unverified | Liquidity Book [13][V] |
| – | Balancer | n/a | n/a | **Winding down** (withdrawals-only since 2026-10-30) [31][32] |
| – | Hyperliquid spot | appears in DefiLlama gainers [19][S] | – | Order book on HyperCore, not an EVM AMM. Context only. |

Other names seen in DefiLlama snapshots but not researched further: FermiSwap (#2 on Ethereum on Dec 13, possibly a data
artifact) [24][S]; Aster (mostly perps) [3P].

### 1.2 Chains and AMM types (deployment facts are [V] unless marked)

| DEX | AMM type(s) | EVM chains (from deployment files) |
|---|---|---|
| Uniswap v3 | Concentrated liquidity (CL) | Ethereum, Arbitrum, Optimism, Polygon (factory `0x1F98431c…F984`); Base `0x33128a8f…FDfD`; BNB `0xdB1d1001…61F7`; Avalanche `0x740b1c1d…baD`; also Celo, Blast, Zora, zkSync, World Chain, Unichain, Soneium, X Layer, Linea, Monad, Tempo, MegaETH, Arc, Robinhood, Ink, Rootstock [1] |
| Uniswap v4 | Singleton PoolManager + hooks, native ETH | All of the above except zkSync/Rootstock. StateView: Ethereum `0x7ffe42c4…7227`, Arbitrum `0x76fd297e…9990`, Base `0xa3c0c9b6…7a71`, BNB `0xd13dd3d6…e0c4`, Optimism `0xc18a3169…ecdb`, Polygon `0x5ea1bd79…ba5a`, Avalanche `0xc3c9e198…9286`, Unichain `0x86e8631a…e8f2` [1] |
| PancakeSwap v3 | CL (Uniswap v3 fork) | Ethereum, BNB, Arbitrum, Base, Linea, opBNB, Monad (factory `0x0BFbCF9f…1865`); zkSync `0x1BB72E0C…a8aB`; Robinhood. Polygon zkEVM is listed as "sunset". Arc has no v3 ("Infinity-only") [6] |
| PancakeSwap Infinity | Singleton Vault + CLPoolManager + BinPoolManager (LB-style), hooks | BNB, Base, Ethereum, Arc, Robinhood. Same addresses on all: Vault `0x238a3588…e6c4`, CLPoolManager `0xa0FfB9c1…058b`, BinPoolManager `0xC697d289…A4a9` [4] |
| Aero CL ("Metadex Slipstream") | Slipstream CL (v3 fork, tickSpacing-keyed, dynamic-fee and MEV-tax hooks) | CLFactory per chain: Base `0x9CB22058…7a76`, Arbitrum `0x88a60ee7…C03a`, Ethereum `0xF4Fd2E6c…14c2`, OP `0xfeaB42D9…6778`, Ink `0x7660BF2a…58cF`, Robinhood `0xc63d7338…E136`, Arc `0x7F832356…7751` [8] |
| Aero basic pools | Volatile (xy=k) and stable (x³y+y³x) pools | Same factories on Base/Ethereum/Arbitrum/OP: volatile `0x8E6a9FCd…76D2`, stable `0x78589E87…EF2D` [7] |
| Aerodrome Slipstream (legacy, Base) | Slipstream CL | Base PoolFactories `0x5e7BB104…809A`, `0xaDe65c38…716a`, `0xf8f2eB49…61Ef` [9]. How much liquidity has migrated to the Aero factory is unverified. |
| Curve | Stableswap(-NG), Twocrypto-NG, Tricrypto-NG | Ethereum, Optimism, BSC, Polygon, Arbitrum, Base, Avalanche, Gnosis, Fantom, Sonic, zkSync, Fraxtal, X Layer, Mantle, Celo, Kava, HyperEVM [10]; curve-core "lite" on Arc, Ink, Monad, Plasma, Robinhood, Unichain, Taiko and others [11] |
| Fluid DEX | Smart-collateral/debt DEX on top of the Fluid liquidity layer; v2 singleton (D3/D4) [66][S] | Ethereum, Arbitrum, Base, Polygon, Plasma, BNB (DexFactory `0x91716C4E…9085`) [12] |
| LFJ | Liquidity Book (discrete bins) | Avalanche, Arbitrum (chain list unverified) |
| Camelot | Algebra (CL with dynamic fee) | Arbitrum (others unverified) |

### 1.3 How to read a spot price on-chain (differences from our Uniswap v3 path)

| Venue kind | Pool discovery | Spot price call | Differences from our `uniswap_v3` kind |
|---|---|---|---|
| Uniswap v3 / PancakeSwap v3 (have) | `factory.getPool(a,b,fee)` | `slot0().sqrtPriceX96` | PancakeSwap `feeProtocol` is `uint32` (already handled) |
| **Uniswap v4** | No factory. Build `PoolKey{currency0, currency1, fee, tickSpacing, hooks}`; `poolId = keccak256(abi.encode(key))` [3][V] | `StateView.getSlot0(poolId) → (sqrtPriceX96, tick, protocolFee, lpFee)`; `getLiquidity(poolId)` [2][V] | Pools are identified by id, not address. Pools that are not on the standard fee/tickSpacing grid, or that use hooks, need off-chain discovery (indexing `Initialize` events, or a curated list). Native ETH is `address(0)`, not WETH. A hook can change the executable price (dynamic fees or custom curves), so `slot0` is pool state, not a guaranteed quote. |
| **PancakeSwap Infinity CL** | `PoolKey{currency0, currency1, hooks, poolManager, fee, bytes32 parameters}` (tickSpacing is packed into `parameters`); `poolId = keccak256(abi.encode(key))` (6 words) [4][V] | `CLPoolManager.getSlot0(id) → (sqrtPriceX96, tick, protocolFee, lpFee)` [4][V] | Same maths as v4, but a different PoolKey layout. Must be its own binding. |
| PancakeSwap Infinity Bin | same PoolKey (`parameters` holds binStep) | `BinPoolManager.getSlot0(id) → (activeId, protocolFee, lpFee)` [4][V] | price = `(1 + binStep/10_000)^(activeId − 2^23)` as a 128.128 fixed-point number (`PriceHelper.getPriceFromId`) [4][V] |
| **Aero / Aerodrome Slipstream CL** | `CLFactory.getPool(a,b,int24 tickSpacing)` (the Aero factory also has a `uint24` overload) [8][V] | `slot0() → (sqrtPriceX96, tick, obsIndex, obsCard, obsCardNext, bool unlocked)` [8][9][V] | **6 return fields** (no `feeProtocol`), so the Uniswap or Pancake binding will mis-decode it. Keyed by tickSpacing, not fee; the fee comes from a fee module or hook. Several factories exist per chain (legacy and Aero), so discover pools across all of them. |
| Aero / Aerodrome basic pools | `PoolFactory.getPool(a,b,bool stable)` (legacy) / `getPool(a,b)` (Aero volatile/stable factories) [7][V] | `getReserves()`, or `getAmountOut(amountIn, tokenIn)` [7][9][V] | For volatile pools, the reserve ratio is the price. For stable pools, the marginal price is **not** the reserve ratio, so use `getAmountOut` with a small amount. |
| Algebra (Camelot etc.) | Algebra factory `poolByPair(a,b)` (unverified for Camelot's version) | `globalState() → (uint160 price, tick, lastFee, pluginConfig, communityFee, unlocked)` [14][V] | `price` is sqrtPriceX96 under another name. Struct layout differs between Algebra versions, so check per deployment. |
| Curve | Registries or factories per chain [10] | `get_dy(i, j, dx)` (exact out for a given in) [11][V]; crypto pools also have `price_oracle()` (EMA) and `last_prices()` [11][V] | No sqrtPrice. A spot quote needs `get_dy` with a small `dx`. `price_oracle` lags (EMA) and must not be used as spot. Indices are ints (`int128` in older pools, `uint256` in NG). |
| Fluid DEX | `DexReservesResolver.getAllPools()` [12][V] | `DexReservesResolver.getPoolReserves(pool)` / `estimateSwapIn(...)` (both declared **non-view**, so call them with `eth_call`) [12][V] | Reserves are "adjusted" through lending exchange prices. Easiest path: quote with `estimateSwapIn` for a small amount. Resolver `0x05Bd8269…16Ff` on all 6 chains [12][V]. |
| LFJ Liquidity Book | LBFactory `getLBPairInformation(...)` (unverified) | `pair.getActiveId()` + `pair.getPriceFromId(id)` (128.128 fixed point) [13][V] | Bin-based, not sqrtPrice |
| Balancer v2/v3 | Vault `getPoolTokens` / pool `getRate` (unverified) | – | **Skip: winding down** [31][32] |

### 1.4 Solana and aggregators (context only)

- **Solana**: Jupiter is the dominant aggregator. It was the #1 DEX aggregator overall by 24 h volume on 2026-11-25
  ($395M) [27][S]. Raydium, Orca and Meteora are the main AMMs (current volumes unverified). Solana prop AMMs such as
  HumidiFi show up among DefiLlama gainers [19][S].
- **EVM aggregators** (DefiLlama 2026-11-25, 24 h): CoW Swap $191M, KyberSwap $149M [27][S]. 0x runs on 28 chains
  [27][S]. Velora is ParaSwap renamed in 2025 and had ~$1.9B of 30-day volume to 2026-12-02 [63][3P]. 1inch Fusion+ does
  cross-chain swaps through resolvers [64][3P]. **Odos**: one source claims it shut down in 2026, others contradict it;
  unverified.
- Aggregator quote APIs are a cheap cross-check for a monitor, but they are off-chain and rate-limited, and they do not
  replace reading pools.

---

## 2. Built-in cross-chain features of DEXes

| DEX | What it is | Under the hood | Programmatic? |
|---|---|---|---|
| **PancakeSwap** | "Crosschain Swaps" in the app, between BNB Chain, Ethereum, Solana, Arbitrum and Base [34][S] (third parties also list zkSync, Linea and Monad [3P]) | Swaps go through PancakeSwap pools (v2, v3, Infinity, StableSwap). Bridging uses **Across** (EVM↔EVM, launched June 2025) and **Relay** (Solana↔EVM) [34][35][S] | UI feature. No dedicated PancakeSwap cross-chain contract or API was found. To do the same programmatically, call Across or Relay directly (unverified whether PancakeSwap exposes an API). |
| **Uniswap** | Crosschain swaps in the web app and wallet: Ethereum, Unichain, Arbitrum, Base, Optimism, Soneium, ZKsync, Zora, World Chain. **Not** BNB, Polygon, Avalanche or Solana [36][S]. "Most complete within a few minutes" [36][S] | **Across** plus Uniswap routing, with no other bridges [36][S]. ERC-7683 was co-authored with Across; Across SpokePools implement an `ERC7683` interface [15][V] | Trading API: `/quote` can return `CHAINED` (multi-step or cross-chain) and `BRIDGE` routes [37][S] (requires an API key). The public **UniswapX** repo has only same-chain reactors (Dutch, Priority, Limit; HEAD 2026-12-08) [18][V]. So "cross-chain UniswapX" is not a public contract. |
| **Aero** (Aerodrome/Velodrome) | The on-chain **Metarouter** has `BRIDGE_TOKEN` (0x12), `EXECUTE_CROSS_CHAIN` (0x13) and `REDEEM` commands [7][V]. Predecessor: Velodrome "SuperSwaps" (July 2025) on OP Mainnet, Soneium, Lisk and Unichain [38][S] | **Hyperlane** Warp Routes + Interchain Accounts (`CrosschainLib`) [7][V]. Native OP Superchain interop was only on Sepolia testnet as of 2026-09 [3P] | Yes, through the on-chain contract (Metarouter address per chain in `deployment-addresses/metarouter-*.json`) [7][V]. The files say "Restricted Use License". Usable only on Aero chains and Warp-Route tokens. |
| **SushiSwap** | **SushiXSwap**: 25 networks [39][S] | Stargate V2, Squid (Axelar) and Relay. Stargate and Squid routes go through LI.FI [39][S] | Mainly UI (API unverified) |
| Wormhole Portal | "Portal Swap" (Oct 2025) [52][S] | Mayan | UI |
| 1inch / Velora | Fusion+ and Delta: intent-based cross-chain [63][64][3P] | Resolvers or solvers | API |

**Answer to "do big DEXes have bridging built in now?"** Partly. The big DEX front-ends (PancakeSwap, Uniswap, Sushi) now
offer one-click cross-chain swaps, but they **embed third-party bridges or intent protocols**, mostly Across and Relay.
Aero is the closest to a native feature, because it is built into its own router, but it still runs on Hyperlane. The
bridges themselves (Across, CCTP, Stargate, Relay, deBridge, Wormhole, CCIP, Hyperlane) remain **independent protocols
with their own contracts and APIs**. For a bot, integrating the bridge directly is the right layer. The DEX UI features
are wrappers around those bridges.

---

## 3. Bridges

| Bridge | Status (late 2026) | Model | Speed | Fees | Assets / chains relevant to us | Security history | Programmatic |
|---|---|---|---|---|---|---|---|
| **Across** | **Active**. Contracts repo committed 2026-12-08 [15][V] | Intents: a relayer fronts funds on the destination, then is repaid from an optimistically verified HubPool on Ethereum. A "slow fill" from LPs is used if no relayer fills [41][S]. Implements ERC-7683 [15][V] | Seconds for relayer fills: medians of 1–8 s reported [3P]. A slow fill waits for the challenge window (~2 h) [41][S][3P] | Relayer + LP fee, ~2–8 bps on stablecoins [3P] | SpokePools on Ethereum, Arbitrum, Base, **BNB**, Optimism, Polygon, Avalanche, Unichain, Linea, zkSync, Scroll, Ink, Monad, HyperEVM, MegaETH, Plasma, Tempo, Arc, Robinhood, Solana, TRON and more [15][V]. BNB routes: USDC, USDT, ETH (do not set `outputToken=0x0`) [40][S] | None found in this research (unverified) | Swap API (`/suggested-fees` is deprecated) [42][S]; SpokePool `deposit(...)` on-chain [15][V] |
| **Circle CCTP V2** | **Active**. **V1 contracts paused 2026-12-01**; V2 is the canonical version [43][S] | Burn-and-mint of native USDC; Circle attestation | Fast Transfer: ~8 s (Base, World Chain), ~20 s (Ethereum) of attestation. Standard: ~15–19 min from Ethereum or Base [45][S][3P] | Standard: no Circle fee. Fast: on-chain fee of 0–13 bps by source chain; query `GET /v2/burn/USDC/fees` [46][S][3P] | USDC on all CCTP domains **except BNB Smart Chain**, where only USYC is supported [44][S]. Fast-transfer source chains include Ethereum, Arbitrum, Base, OP, Linea, Unichain, World Chain, Ink and others [3P] | None found (unverified) | `TokenMessengerV2.depositForBurn(amount, dstDomain, recipient, token, destCaller, maxFee, minFinalityThreshold)`; Fast is `minFinalityThreshold` ≤ 1000, Finalized is 2000 [16][V]. Attestation API |
| **Stargate v2** (LayerZero v2) | **Active**. Repo committed 2026-12-11 [65][V]. TVL $76M (2026-10-23) [48][S] | Liquidity pools on core chains plus OFT "Hydra" on newer chains; LayerZero messaging with DVNs | "Taxi" is immediate; "Bus" batches to save gas [47][S]. Seconds to minutes (unverified) | Protocol fee + LayerZero message fee (exact numbers unverified) | Pools: Ethereum (ETH, USDC, USDT), Arbitrum (ETH, USDC, USDT), Base (ETH, USDC), **BNB (USDC, USDT)**, Optimism (ETH, USDC, USDT), Polygon (USDC, USDT), Avalanche (USDC, USDT) [17][V] | **Apr 2026 KelpDAO rsETH exploit (~$292M)** on a LayerZero OFT with a 1-of-1 DVN setup. LayerZero blames Kelp's configuration and Kelp blames LayerZero's defaults [58][59][S]. That incident did not involve Stargate itself. | Contracts (`send` on StargatePool / OFT); deployment files [17][V] |
| **Relay** | **Active** (repo 2026-08 [65][V]; docs list 69+ chains [49][S]) | Intents/solver: depository escrow on each chain, Hub ledger, purpose-built Relay Chain [49][S] | Seconds (unverified) | Solver quote (unverified) | Many EVM chains + Solana; check `api.relay.link/chains` [49][S] | None found (unverified) | REST API: quote, execute, status; OpenAPI spec [49][S] |
| **deBridge (DLN)** | **Active**. FAQ: 25+ chains [50][S] | Intents (makers or solvers fill; "reserve assets" such as USDC are used to settle) | "Most trades in seconds" [50][S] | Flat fee in native gas token (e.g. 0.001 ETH) + 4 bps [50][S] | EVM + Solana; chain list unverified | None found (unverified) | API + contracts [50][S] |
| **Wormhole / Portal** | **Active** (repo 2026-12-07 [65][V]). Legacy Portal UI deprecated 2026-06-30 [51][S]. TVL ~$1.6B (Oct 2026) [53][S] | Lock-and-mint (Token Bridge) via a guardian set; NTT for native burn-and-mint; Settlement (intents) | Minutes (guardian finality; unverified) | Gas + relayer | Wrapped assets: you receive Wormhole-wrapped tokens, not native ones. Usually not what you want for DEX arbitrage. | **2022 exploit, ~$320–325M** [60] | SDK, contracts |
| **Chainlink CCIP** | **Active** (repo 2026-12-15 [65][V]) | Burn/mint or lock/release token pools, per-lane rate limits [54][S] | Waits for source finality (minutes on L1; unverified) | Message fee in LINK or native | Token-specific (only tokens that issuers onboard). KelpDAO said it is moving rsETH to CCIP [59][S] | None found (unverified) | Router contracts |
| **Hyperlane** | **Active** (repo 2026-12-16 [65][V]) | Permissionless messaging; **Warp Routes** (collateral/synthetic) with per-route security modules (ISM) [55][S] | Depends on the ISM and source finality | Gas + IGP | Route-specific; used by Aero's Metarouter [7][V] | None found (unverified) | Contracts, SDK |
| **Celer cBridge** | **Active** (expanded ETH to Base Aug 2025 [56][S]; repo 2026-05 [65][V]) | Liquidity pools + SGN validator network | Minutes (unverified) | Pool fee (unverified) | Many EVM chains (unverified) | unverified | Contracts / API (unverified) |
| **Synapse** | Declining. Repo active (2026-09) [65][V]; volume sharply down [3P] | Liquidity pools / RFQ | unverified | unverified | unverified | unverified | unverified |
| **Hop** | **Effectively abandoned**: TVL ~$3.9M (2026-09), quote API reportedly down since July 2026, domain no longer serves the app [57][3P]; last commit 2025-10-29 [65][V]. No official sunset post found. | AMM + bonders | – | – | – | – | **Do not use** |
| Multichain | **Dead** (2023 key compromise) [60] | – | – | – | – | 2023 | – |
| Router Protocol | **Shut down 2026-09-30** [67][3P] | – | – | – | – | – | – |
| **Canonical rollup bridges** (Arbitrum, OP Stack / Base) | Active | Native L1↔L2 messaging | **L2→L1: ~7 days**. Arbitrum's BoLD challenge period is 6.4 days (~7 days to claimable) [62][S]. Base: 7-day challenge period after proving [61][S]; a reported 1-day path via the "Azul" TEE+ZK upgrade is unverified [3P]. L1→L2: minutes | Gas only | ETH and canonical tokens | Strongest trust model | Contracts |

Other major hacks for context: Ronin (~$600M, 2022), Nomad (~$190M, 2022), BNB Token Hub (~$568M, 2022) [60].

---

## 4. Recommendations

### 4.1 DEX short list per chain (in priority order)

**Phase A: config only, no code change.** These reuse the existing `uniswap_v3` / `pancake_v3` kinds. Addresses are
from [1][6][V].

| Chain | Add | Factory | Price read |
|---|---|---|---|
| Ethereum | PancakeSwap v3 | `0x0BFbCF9fa4f9C56B0F40a671Ad40E0805A091865` | `slot0` (pancake binding) |
| Arbitrum | PancakeSwap v3 | `0x0BFbCF9fa4f9C56B0F40a671Ad40E0805A091865` | same |
| Base | PancakeSwap v3 (#3 on Base by volume [23][S]) | `0x0BFbCF9fa4f9C56B0F40a671Ad40E0805A091865` | same |
| BNB Chain | Uniswap v3 (#3 on BSC, Nov 23 [21][S]) | `0xdB1d10011AD0Ff90774D0C6Bb92e5C5c8b4461F7` | `slot0` (uniswap binding) |
| Optimism *(new chain)* | Uniswap v3 | `0x1F98431c8aD98523631AE4a59f267346ea31F984` | same |
| Polygon *(new chain)* | Uniswap v3 | `0x1F98431c8aD98523631AE4a59f267346ea31F984` | same |
| Avalanche *(new chain)* | Uniswap v3 | `0x740b1c1de25031C31FF4fC9A62f554A55cdC1baD` | same |

**Phase B: new `DexKind`s, ordered by liquidity captured per unit of work.**

| Prio | Kind | Chains | Why | Price read |
|---|---|---|---|---|
| 1 | `aero_cl` (Slipstream) | **Base** (Aero is #1 on Base), Arbitrum (#2), OP, Ethereum | Biggest gap in today's coverage. It is a v3 fork, so most code is reused. | `CLFactory.getPool(a,b,tickSpacing)`; `slot0` with 6 fields. Discover pools across the Aero factory **and** the legacy Aerodrome factories on Base [8][9] |
| 2 | `uniswap_v4` | Ethereum, Arbitrum, Base, BNB, OP, Polygon, Unichain | v4 TVL ~$1.05B and reportedly overtaking v3 on Base [3P] | `StateView.getSlot0(poolId)`; requires PoolKey enumeration (fee/tickSpacing grid with `hooks=0`, plus an optional curated list) [1][2][3] |
| 3 | `pancake_infinity_cl` | BNB, Base, Ethereum | PancakeSwap's newer liquidity on its home chain | `CLPoolManager.getSlot0(poolId)` with Pancake's PoolKey layout [4] |
| 4 | `fluid` | Ethereum (main), Arbitrum, Base, BNB, Polygon | Large Ethereum volume | `DexReservesResolver.estimateSwapIn` / `getPoolReserves` via `eth_call` [12] |
| 5 | `curve` | Ethereum (main), Arbitrum, Base | ETH/BTC crypto pools (tricrypto-ng) | `get_dy(i,j,small dx)` [11] |
| later | `algebra` (Camelot), `lb` (LFJ, Infinity Bin) | Arbitrum, Avalanche, BNB | Smaller or unverified liquidity | `globalState` / `getActiveId` [13][14] |

Do not add: **Balancer** (winding down), **prop AMMs** (Metric, FermiSwap, HumidiFi; their state is not a public curve),
Hop.

A design note for the plan (not a decision): Phase B kinds no longer all fit "factory.getPool + slot0". v4 and Infinity
key pools by `poolId`, and Curve and Fluid return a quote rather than a sqrtPrice. Under Constitution IV (exact maths),
the common denominator is "price of 1 unit of asset in quote units as an integer", so a per-kind adapter that returns
that value is the narrowest seam. Using `get_dy` or `estimateSwapIn` with a small fixed input also adds a trade-size
parameter, which the current spec scopes out. Deciding that is a spec/plan question for `/speckit-clarify`.

### 4.2 Bridge per route and asset (for later cross-chain arbitrage)

| Route / asset | First choice | Alternative | Typical speed | Typical cost | Notes |
|---|---|---|---|---|---|
| USDC between Ethereum, Arbitrum, Base and OP | **CCTP V2 Fast** | Across | ~8–20 s attestation + destination tx [45][S] | 0–13 bps (Fast) + gas; Standard is free but takes ~15–19 min [46][S][3P] | Native USDC, no wrapped-token risk. Set `maxFee` from the fees API. |
| ETH (WETH) between L2s and Ethereum | **Across** | Relay; Stargate (ETH pools on Ethereum, Arbitrum, Base, OP [17]) | Seconds (relayer fill) [3P] | A few bps + gas [3P] | Avoid canonical L2→L1 (7 days) |
| USDC/USDT to or from **BNB Chain** | **Across** (USDC/USDT/ETH supported [40][S]) | Stargate (USDC/USDT pools on BNB [17][V]); deBridge | Seconds (Across) | bps + gas | **No CCTP USDC on BNB** [44][S]. BNB Chain stables use 18 decimals and the token addresses differ from the "native" Circle/Tether ones. |
| ETH to or from BNB Chain | Across (ETH listed for BNB routes [40][S]) | – | Seconds | bps | On BNB, "ETH" is Binance-Peg ETH (`0x2170…33F8`), not WETH |
| BTC wrappers (WBTC, cbBTC, BTCB) | **Don't bridge them.** Sell into USDC on chain A, move USDC, buy on chain B | – | – | – | Each chain's BTC wrapper is a separate asset (see research R7). Cross-wrapper bridging support is unverified. |
| Anything L2→L1 with a canonical bridge | Not for arbitrage | – | ~7 days [61][62] | gas | – |

**Bridge latency and fees decide whether a spread can be captured.** A spread seen by the monitor is only an
opportunity if:

```
spread  >  swap_fee_A + swap_fee_B + bridge_fee + gas_A + gas_B (+ gas_bridge) + slippage(size)
and     the spread persists longer than bridge_fill_time + inclusion time on both chains
```

With seconds-level fills (Across, CCTP Fast) and fees of a few bps, only spreads well above roughly 10–30 bps, net of
pool fees, are plausibly capturable. This is a rule of thumb, not measured. Most practitioners hold **inventory on both
chains** and rebalance through the bridge later, so the bridge sets the rebalancing cost, not the per-trade latency.
Logging how long each spread lasts is a cheap next feature that tells you whether any of this is worth building.

---

## Open questions / unverified items

1. **Fresh DefiLlama rankings.** `api.llama.fi` and `defillama.com` are blocked from this container, so all volume and
   TVL numbers come from search extracts of DefiLlama pages on mixed dates (2026-10-19 → 2026-12-13). The PancakeSwap and
   Curve TVL figures are undated. Re-pull from `https://api.llama.fi/overview/dexs` and `/protocols` once allowed.
2. Aero post-merger TVL, and how much Base liquidity sits in the new Aero CLFactory versus the legacy Aerodrome Slipstream
   factories.
3. Volumes and current status of Curve (conflicting), Fluid (conflicting), SushiSwap, Camelot and LFJ. Chain lists for
   LFJ and Camelot.
4. Circle CCTP: the exact per-chain Fast Transfer fee table and full Fast-source chain list; the BNB Fast column (Circle
   docs vs. a mirror disagree, and it is moot for USDC anyway).
5. Across: official fill-time and fee statistics (only third-party medians were found); whether WBTC/cbBTC routes exist.
6. Stargate v2, Relay, Celer, Synapse and deBridge: fee levels, typical latency, full chain lists.
7. Base withdrawal time after the reported "Azul" upgrade (1-day claim unverified); Arbitrum fast-withdrawal options.
8. Whether PancakeSwap exposes a public cross-chain swap API (only the UI was confirmed).
9. Odos shutdown claim (conflicting third-party reports).
10. Security history for Across, CCTP, Relay, deBridge, Hyperlane, Celer and Synapse: "none found" here means none was
    found in this research, not that none happened.
11. Uniswap v4 and Infinity pool discovery: which hookless fee/tickSpacing combinations hold the deepest ETH/USDC and
    BTC/USDC liquidity per chain. This needs live RPC or indexer checks.
12. Native OP Superchain interop mainnet status (only a testnet launch was found, 2026-09).

## Sources

All accessed 2026-12-16. [V] sources were cloned or downloaded and read; their commit dates are shown.

1. Uniswap sdk-core addresses and chains: https://github.com/Uniswap/sdks/blob/main/sdks/sdk-core/src/addresses.ts , `.../chains.ts` (HEAD 2026-12-15)
2. Uniswap v4 StateView interface: https://github.com/Uniswap/v4-periphery/blob/main/src/interfaces/IStateView.sol (HEAD 2026-12-14)
3. Uniswap v4 PoolKey / PoolId: https://github.com/Uniswap/v4-core/blob/main/src/types/PoolKey.sol , `PoolId.sol`
4. PancakeSwap Infinity core (deployments `script/config/*.json`, `ICLPoolManager.sol`, `IBinPoolManager.sol`, `PoolKey.sol`, `PriceHelper.sol`): https://github.com/pancakeswap/infinity-core (HEAD 2026-10-01)
5. PancakeSwap Infinity periphery (quoters): https://github.com/pancakeswap/infinity-periphery (HEAD 2026-12-04)
6. `@pancakeswap/v3-sdk` 3.10.4 (`FACTORY_ADDRESSES`) and `@pancakeswap/chains` 0.10.0: https://www.npmjs.com/package/@pancakeswap/v3-sdk , https://www.npmjs.com/package/@pancakeswap/chains ; also https://github.com/pancakeswap/pancake-v3-contracts/tree/main/deployments
7. Aero (Metadex) core: https://github.com/dromos-labs/metadex-public (deployment-addresses, `V3/src/metarouter/libraries/CrosschainLib.sol`, `Commands.sol`; HEAD 2026-11-04)
8. Aero (Metadex) Slipstream: https://github.com/dromos-labs/metadex-slipstream-public (deployment-addresses `cl-*.json`, `ICLPoolState.sol`, `CLFactory.sol`; HEAD 2026-10-21)
9. Aerodrome Slipstream (legacy Base deployments, CHANGELOG): https://github.com/aerodrome-finance/slipstream ; Aerodrome v2 contracts: https://github.com/aerodrome-finance/contracts
10. Curve factories per chain: https://github.com/curvefi/curve-js/blob/master/src/constants/network_constants.ts (HEAD 2026-12-07)
11. Curve core (AMM code, prod deployments): https://github.com/curvefi/curve-core (HEAD 2026-09-21)
12. Fluid deployments and resolvers: https://github.com/Instadapp/fluid-contracts-public/blob/main/deployments/deployments.md , `contracts/periphery/resolvers/dexReserves/main.sol` (HEAD 2026-11-05)
13. LFJ Liquidity Book: https://github.com/lfj-gg/joe-v2/blob/main/src/interfaces/ILBPair.sol
14. Algebra pool state: https://github.com/cryptoalgebra/Algebra (`IAlgebraPoolState.sol`)
15. Across contracts (`broadcast/deployed-addresses.json`, `contracts/interfaces/ERC7683.sol`, SpokePool): https://github.com/across-protocol/contracts (HEAD 2026-12-08)
16. Circle CCTP contracts v2 (`TokenMessengerV2.sol`, `FinalityThresholds.sol`): https://github.com/circlefin/evm-cctp-contracts (HEAD 2026-06-18)
17. Stargate v2 deployments: https://github.com/stargate-protocol/stargate-v2/tree/main/packages/stg-evm-v2/deployments (HEAD 2026-12-11)
18. UniswapX (reactors; HEAD 2026-12-08): https://github.com/Uniswap/UniswapX
19. DefiLlama DEX volume overview: https://defillama.com/dexs [S]
20. DefiLlama Uniswap: https://defillama.com/protocol/uniswap [S]
21. DefiLlama BSC DEXes: https://defillama.com/dexs/chain/bsc [S]
22. DefiLlama Arbitrum DEXes: https://defillama.com/dexs/chain/arbitrum [S]
23. DefiLlama Base DEXes: https://defillama.com/dexs/chain/base [S]
24. DefiLlama Ethereum DEXes: https://defillama.com/dexs/chains/ethereum [S]
25. DefiLlama Fluid DEX: https://defillama.com/protocol/fluid-dex [S]
26. DefiLlama protocol rankings: https://defillama.com/protocols [S]
27. DefiLlama DEX aggregators: https://defillama.com/dex-aggregators [S]
28. DefiLlama Metric: https://defillama.com/protocol/metric [S]
29. The Defiant, "Dromos Labs merges Aerodrome and Velodrome into new DEX Aero": https://thedefiant.io/news/defi/dromos-labs-merges-aerodrome-and-velodrome-into-new-dex-aero [3P]
30. CoinMarketCap Academy, Aero merger: https://coinmarketcap.com/academy/article/aerodrome-velodrome-merge-aero [3P]
31. Balancer forum, orderly winddown proposal: https://forum.balancer.fi/t/bip-xxx-orderly-winddown-of-balancer-and-distribution-of-the-treasury/7107 [S]
32. Balancer winddown page: https://balancer.fi/ [S]
33. Coinpaprika, Balancer vote result: https://coinpaprika.com/education/balancer-wind-down-vote-result [3P]
34. PancakeSwap docs, Crosschain Swaps (+FAQ): https://docs.pancakeswap.finance/trade/crosschain-swaps , https://docs.pancakeswap.finance/trade/crosschain-swaps/faq [S]
35. Across blog, PancakeSwap crosschain swaps: https://across.to/blog/pancakeswap-crosschain-swaps [S]
36. Uniswap Help Center, "What are crosschain swaps?": https://support.uniswap.org/hc/en-us/articles/43793128689549-What-are-crosschain-swaps [S]
37. Uniswap developer docs, chained actions / Trading API: https://developers.uniswap.org/docs/trading/swapping-api/concepts/chained-actions [S]
38. The Block, Velodrome SuperSwaps: https://www.theblock.co/post/360689/velodrome-enables-native-cross-chain-swaps-for-its-dex-ecosystem-on-optimism-superchain [S]
39. Sushi, SushiXSwap FAQ: https://sushi.com/faq/product/SushiXSwap/sushixswap-faq [S]
40. Across docs, BNB Smart Chain migration guide: https://docs.across.to/guides/migration/bnb [S]
41. Across docs, speed / fast vs slow fills: https://docs.across.to/user-docs/how-across-works/speed [S]
42. Across docs, migrate from `/suggested-fees` to Swap API: https://docs.across.to/guides/migration/suggested-fees-to-swap [S]
43. Circle blog, CCTP V1 deprecation: https://www.circle.com/blog/cctp-version-updates [S]
44. Circle docs, CCTP supported chains and domains: https://developers.circle.com/cctp/concepts/supported-chains-and-domains [S]
45. Circle docs, finality and block confirmations: https://developers.circle.com/cctp/concepts/finality-and-block-confirmations [S]
46. Circle, CCTP product page (fees): https://www.circle.com/cross-chain-transfer-protocol [S]
47. Stargate docs, Taxi vs Bus: https://docs.stargate.finance/primitives/concepts/transport [S]
48. DefiLlama Stargate v2: https://defillama.com/protocol/stargate-v2 [S]
49. Relay docs, API overview / what is Relay: https://docs.relay.link/references/api/overview , https://docs.relay.link/what-is-relay.md [S]
50. deBridge docs FAQ: https://docs.debridge.com/home/resources/faq [S]
51. Wormhole blog, sunsetting Portal Legacy: https://wormhole.com/blog/sunsetting-portal-legacy-what-you-need-to-know [S]
52. Wormhole blog, Portal Swap powered by Mayan: https://wormhole.com/blog/wormhole-announces-portal-swap-powered-by-mayan [S]
53. DefiLlama Portal: https://defillama.com/protocol/portal [S]
54. Chainlink CCIP docs, rate limits: https://docs.chain.link/ccip/concepts/rate-limit-management/overview [S]
55. Hyperlane docs, Warp Routes: https://docs.hyperlane.xyz/docs/applications/warp-routes/overview [S]
56. Celer blog, cBridge Base expansion: https://blog.celer.network/2025/08/07/celer-is-expanding-cbridge-support-for-base/ [S]
57. Hop status reviews: https://bridgefees.com/blog/hop-protocol-review-2026 , https://coinradardaily.com/companies/hop [3P]
58. The Block, LayerZero on Kelp DAO exploit: https://www.theblock.co/news/ecosystems/2026-04-20-layerzero-kelp-dao-lazarus-398028 [S]
59. CoinDesk, Kelp DAO response: https://www.coindesk.com/tech/2026/04/20/kelp-dao-claims-layerzero-s-default-settings-are-what-actually-caused-the-usd290-million-disaster [S]
60. Bridge hack reviews: https://arxiv.org/html/2501.03423v1 , https://www.certik.com/resources/blog/cross-chain-bridge-attacks-explained [S]
61. Base docs, withdrawals: https://docs.base.org/specifications/base-protocol/bridging/withdrawals.md [S]
62. Arbitrum docs, BoLD: https://docs.arbitrum.io/bold/bold-gentle-introduction [S]
63. Cointelegraph, ParaSwap renamed Velora: https://cointelegraph.com/news/velora-is-now-para-swap-introduces [3P]
64. Blockworks, 1inch Fusion+: https://blockworks.co/news/1inch-fixing-cross-chain-swaps [3P]
65. Repo last-commit checks (`git clone --depth 1`), latest commit dates: hop-protocol/hop 2025-10-29; celer-network/sgn-v2-contracts 2026-05-25; synapsecns/sanguine 2026-09-28; stargate-protocol/stargate-v2 2026-12-11; wormhole-foundation/wormhole 2026-12-07; relayprotocol/relay-depository 2026-08-13; hyperlane-xyz/hyperlane-monorepo 2026-12-16; smartcontractkit/chainlink-ccip 2026-12-15 — all under https://github.com/ [V]
66. Fluid DEX v2: https://blog.instadapp.io/fluid-dex-v2/ , https://docs.fluid.instadapp.io/integrate/dex-v2-swaps.html [S]
67. The Block, Router Protocol shutdown: https://theblock.co/news/defi/2026-09-06-coinbase-backed-router-protocol-to-shut-down-burn-303-million-route-tokens-413618 [3P]
68. Coinpaprika, top DEX by volume (30 d shares citing DefiLlama): https://coinpaprika.com/education/top-dex-by-volume [3P]
