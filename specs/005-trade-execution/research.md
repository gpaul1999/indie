# Research: 005 trade execution

Sources were read from GitHub raw and npm packages (the docs hosts are blocked from the build container).
Items marked **verify live** must be checked on the VPS before `live` (tasks T516–T517).

## R1. Swap routers
Both venues expose the same `IV3SwapRouter` interface, already bound in `dex.rs`:
`exactInputSingle((tokenIn, tokenOut, fee, recipient, amountIn, amountOutMinimum, sqrtPriceLimitX96))`
with **no deadline field**; the deadline comes from `multicall(uint256 deadline, bytes[] data)`.

| Chain | Uniswap SwapRouter02 | PancakeSwap SmartRouter |
|---|---|---|
| ethereum | 0x68b3465833fb72A70ecDF485E0e4C7bD8665Fc45 | 0x13f4EA83D0bd40E75C8222255bc855a974568Dd4 |
| arbitrum | 0x68b3465833fb72A70ecDF485E0e4C7bD8665Fc45 | 0x32226588378236Fd0c7c4053999F88aC0e5cAc77 |
| optimism | 0x68b3465833fb72A70ecDF485E0e4C7bD8665Fc45 | — |
| polygon | 0x68b3465833fb72A70ecDF485E0e4C7bD8665Fc45 | — |
| base | 0x2626664c2603336E57B271c5C0b26F421741e481 | 0x678Aa4bF4E210cf2166753e054d5b7c31cc7fa86 |
| bnb | 0xB971eF87ede563556b2ED4b1C0b0019111Dd85d2 | 0x13f4EA83D0bd40E75C8222255bc855a974568Dd4 |
| avalanche | 0xbb00FF08d01D300023C629E8fFfFcb65A5a578cE | — |

Sources: `Uniswap/sdk-core` `src/addresses.ts` (`swapRouter02Address`; chains without one fall back to
`0x68b3…Fc45` in `SWAP_ROUTER_02_ADDRESSES`); `@pancakeswap/smart-router@7.8.1` `SMART_ROUTER_ADDRESSES`,
whose ABI (`evm.mjs`) has the same `IV3SwapRouter.ExactInputSingleParams` field order. PancakeSwap's older
v3 `SwapRouter` (0x1b81D678…eB14, with a deadline in the struct) is not used, so one code path serves both.

## R2. LI.FI execution
- `GET /v1/quote` with the real wallet as `fromAddress` (and `toAddress`) returns `transactionRequest`
  (`to`, `data`, `value`, `gasLimit`, `chainId`) and `estimate.approvalAddress`. `value` can be > 0 when a
  bridge fee is paid in native coin; it is part of the cost (`feeCosts` with `included: false`).
- The LI.FI Diamond is `0x1231DEB6f5749EF6cE6943a275A1D3E7486F4EaE` on all seven chains
  (`lifinance/contracts` `deployments/{mainnet,bsc,arbitrum,optimism,base,polygon,avalanche}.json`,
  `LiFiDiamond`). Rule: `transactionRequest.to` and `approvalAddress` must equal it, else abort.
- `GET /v1/status?txHash=…&fromChain=…&toChain=…` → `status` ∈ NOT_FOUND, INVALID, PENDING, DONE, FAILED;
  `substatus` for DONE ∈ COMPLETED, PARTIAL (another token was delivered), REFUNDED; `receiving.amount` and
  `receiving.token` give what arrived (`@lifi/types` `src/api.ts`, `GetStatusRequest`, `StatusResponse`).
- `slippage` query parameter (fraction, default 0.005): set from the D5 budget share for the bridge.

## R3. Transfer probe (scam-token safeguard)
Problem: a token with a transfer tax or a sell block quotes normally in QuoterV2. QuoterV2 reverts inside the
swap callback before the input is ever transferred, so it never sees the tax.

Probe: one `eth_call` to a throw-away address whose code is replaced (state override) by `TransferProbe`:
1. `pool.flash(probe, amount0, amount1, data)` borrows a small amount of the asset from the pool;
2. in `uniswapV3FlashCallback` / `pancakeV3FlashCallback` it records the balance received (buy-side tax), then
   `transfer`s it back to the pool and records the pool's balance increase (sell-side tax / block);
3. it reverts with the three numbers, and the outer `try/catch` returns them (QuoterV2's revert-with-data
   pattern). Nothing is ever sent.
Pass = received == borrowed and pool increase == sent. Run on the low pool and on the high pool.
**Verify live**: the RPCs accept the `eth_call` state-override parameter. If one does not, the probe counts as
failed and the trade is skipped.

## R4. MEV protection on Ethereum
Flashbots Protect RPC `https://rpc.flashbots.net` accepts `eth_sendRawTransaction`. The tx skips the public
mempool, and a tx that would revert is not included, so it costs no gas. Inclusion can take a few blocks.
**Verify live**: receipt polling through our normal RPC sees the tx once included, and a stuck tx clears after
its deadline.
L2s (Base, Optimism, Arbitrum) use a sequencer without a public mempool. BNB and Polygon have public mempools:
`send_rpc_url` is configurable per chain, with no default there.

## R5. Signing in Rust
alloy 2.8 features `signer-local` (`PrivateKeySigner`) and `network` (`EthereumWallet`) plus
`ProviderBuilder::new().wallet(..)`: recommended fillers for nonce, gas limit, EIP-1559 fees and chain id.
These are features of the existing alloy dependency; no new crate. State overrides for R3 need alloy's
`rpc-types` (`state::StateOverride`); exact feature names are to be confirmed when compiling (T503).
