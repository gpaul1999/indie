# Research: 004 execution profit

Docs sites (docs.uniswap.org, developer.pancakeswap.finance, docs.li.fi) are not reachable from the build
container, so every fact below comes from the projects' own source code (GitHub raw or the published npm
package), read on 2026-12-20.

## R1. "You receive" on Uniswap/PancakeSwap v3 = QuoterV2
- Interface (Uniswap `v3-periphery/contracts/interfaces/IQuoterV2.sol`, identical in PancakeSwap
  `pancake-v3-contracts/projects/v3-periphery/contracts/interfaces/IQuoterV2.sol`):
  `quoteExactInputSingle((address tokenIn, address tokenOut, uint256 amountIn, uint24 fee, uint160 sqrtPriceLimitX96))
  returns (uint256 amountOut, uint160 sqrtPriceX96After, uint32 initializedTicksCrossed, uint256 gasEstimate)`.
- It calls `pool.swap` and reverts inside the callback with the result, so it runs every tick crossing and the
  pool fee exactly as a real swap would; it is not `view`, but works through `eth_call` and inside Multicall3
  `aggregate3` (plain `call`).
- `gasEstimate = gasBefore - gasleft()` around `pool.swap` (`QuoterV2.sol` line 136–148). It covers the swap and the
  pool's output transfer, not the base transaction, router or the input-token transfer (paid in the callback, which
  the quoter reverts) → add a fixed overhead (R4).
- With `sqrtPriceLimitX96 = 0` an exact-input quote that runs out of liquidity stops at the price limit and returns
  the output for the part it could swap, while we account the full input → the profit is understated, never
  overstated. A result whose `sqrtPriceX96After` hits MIN/MAX sqrt ratio ±1 is marked "not enough liquidity".

## R2. QuoterV2 addresses
| Chain | Uniswap v3 QuoterV2 | PancakeSwap v3 QuoterV2 |
|---|---|---|
| Ethereum (1) | 0x61fFE014bA17989E743c5F6cB21bF9697530B21e | 0xB048Bbc1Ee6b733FFfCFb9e9CeF7375518e25997 |
| Arbitrum (42161) | 0x61fFE014bA17989E743c5F6cB21bF9697530B21e | 0xB048Bbc1Ee6b733FFfCFb9e9CeF7375518e25997 |
| Optimism (10) | 0x61fFE014bA17989E743c5F6cB21bF9697530B21e | — |
| Polygon (137) | 0x61fFE014bA17989E743c5F6cB21bF9697530B21e | — |
| Base (8453) | 0x3d4e44Eb1374240CE5F1B871ab261CD16335B76a | 0xB048Bbc1Ee6b733FFfCFb9e9CeF7375518e25997 |
| BNB Chain (56) | 0x78D78E420Da98ad378D7799bE8f4AF69033EB077 | 0xB048Bbc1Ee6b733FFfCFb9e9CeF7375518e25997 |
| Avalanche (43114) | 0xbe0F5544EC67e9B3b2D979aaA43f18Fd87E6257F | — |

Sources: Uniswap `smart-order-router/src/util/addresses.ts` `QUOTER_V2_ADDRESSES` (same-address map for
`NETWORKS_WITH_SAME_UNISWAP_ADDRESSES` = mainnet, Optimism, Arbitrum, Polygon; BNB/Avalanche/Base from
`sdk-core/src/addresses.ts` `quoterAddress`) — the router behind Uniswap's own interface. PancakeSwap:
`@pancakeswap/smart-router@7.8.1` `V3_QUOTER_ADDRESSES` (chains 1, 56, 42161, 8453), cross-checked with
`pancake-v3-contracts/deployments/{bscMainnet,eth}.json` `"QuoterV2"`.

## R3. L2 data fee
- **OP stack** (Base, Optimism): predeploy `GasPriceOracle` at `0x420000000000000000000000000000000000000F`,
  `getL1Fee(bytes _data) view returns (uint256)`, `_data` = "Unsigned fully RLP-encoded transaction"
  (optimism `contracts-bedrock/src/L2/GasPriceOracle.sol`). Returns wei of the native coin, paid on top of L2
  execution gas.
- **Arbitrum**: virtual contract `NodeInterface` at `0x00000000000000000000000000000000000000C8` (only via
  `eth_call`, not inside Multicall3): `gasEstimateL1Component(address to, bool contractCreation, bytes data)
  returns (uint64 gasEstimateForL1, uint256 baseFee, uint256 l1BaseFeeEstimate)` (nitro-contracts
  `src/node-interface/NodeInterface.sol`). L1 cost in wei ≈ `gasEstimateForL1 × baseFee`.
- The sample transaction is a real `SwapRouter02.exactInputSingle` call (`IV3SwapRouter.ExactInputSingleParams`:
  tokenIn, tokenOut, fee, recipient, amountIn, amountOutMinimum, sqrtPriceLimitX96) between the chain's wrapped
  native and its first stable, wrapped in an EIP-1559 envelope. The fee depends on size, not on the token values,
  so one sample per chain per cycle is enough.

## R4. Gas overhead per swap (65,000)
21,000 intrinsic + ≈ 3,000 calldata (228 bytes) + ≈ 10,000 router logic + ≈ 30,000 input `transferFrom`
(allowance + 2 balances, cold) ≈ 64,000, rounded to 65,000. Approvals are one-time and excluded.

## R5. LI.FI quote (`GET https://li.quest/v1/quote`)
From `@lifi/types` `src/step.ts` and `@lifi/sdk@4.16.0`:
- Query: `fromChain, toChain, fromToken, toToken, fromAmount (base units), fromAddress`; existing code also sends
  `order=CHEAPEST` (kept).
- `estimate`: `tool, fromAmount, toAmount, toAmountMin, fromAmountUSD?, toAmountUSD?, executionDuration` (seconds),
  `feeCosts[]: {name, percentage, token, amount, amountUSD, included}`,
  `gasCosts[]: {type, price, estimate, limit, amount, amountUSD, token}`.
- `included`: the SDK's balance check (`core/tasks/helpers/checkBalance.ts`) needs `fromAmount + gasCosts +
  feeCosts where !included` and comments "Included fees are already part of fromAmount — don't count twice".
  So: `toAmount` already reflects included fees; gas and non-included fees are paid on top.
- API key header: `x-lifi-api-key` (`utils/request.ts`); HTTP 429 maps to `RateLimitExceeded`
  (`errors/httpError.ts`). The numeric public limit is not stated in these sources → ask LI.FI at most once per
  promising cross-chain alert and let 429 skip the bridge part.
- The old code parsed `amountUSD` with `f64` (Constitution IV allows floats only at display) → replaced by an exact
  decimal-string parser.
