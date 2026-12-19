# Feature 004: Execution cost and estimated profit per deviation

**Status**: implemented, live validation pending user · **Builds on**: 003-telegram-watch · **Date**: 2026-12-20

## Goal
For every deviation alert, tell the researcher what actually executing it would return: how much of the
asset each swap really gives at the pools' current liquidity (including price impact and pool fee), what the
gas, L2 data fee and bridge cost, and the resulting net profit, for the trade size that earns the most.

## Request (user, 2026-12-20)
1. "cần chỉnh sửa để biết mức phí chuẩn hơn, lệch ít thôi": the execution-cost follow-up must be more accurate.
2. "lợi nhuận ước tính nếu thực hiện giao dịch … dựa trên dữ liệu thật … bao gồm cả trượt giá, các sàn dex
   thường có ước tính số coin nhận được khi giao dịch, sử dụng cách tương tự": estimated profit from live data,
   slippage included, using the same method DEX interfaces use to show "you receive".

The user was asleep while this was built; open questions were settled with the defaults below (each one is a
config value or easy to change) and are listed for review.

## Defaults chosen (to review)
| Question | Default | Why |
|---|---|---|
| How to get "you receive" | The DEX's own on-chain **QuoterV2** (`quoteExactInputSingle`) via `eth_call` at `latest` | What Uniswap/PancakeSwap interfaces call; simulates the real swap through every tick, pool fee included |
| Trade size | Try a ladder `settings.trade_sizes_usd` (default 100 … 100,000 USD, 10 steps), report the size with the highest net profit | Profit vs size has a maximum (fixed gas vs growing slippage); a ladder finds it with 2 batched calls |
| Route | Buy the asset on the cheaper venue with that pool's quote token, sell it on the dearer venue for that pool's quote token; cross-chain: bridge **the asset itself** with LI.FI for the exact amount bought | Shortest real path; LI.FI's `toAmount` is what actually arrives |
| Value of quote tokens | Stables = 1 USD, wrapped native = the chain's native USD price from the same scan cycle | Same valuation as the scan |
| Gas per swap | QuoterV2 `gasEstimate` (pool swap) + 65,000 (base tx 21,000 + router + input-token transfer) × current `eth_gasPrice` | Replaces the old flat 180,000 per swap |
| L2 data fee | OP-stack (Base, Optimism): `GasPriceOracle.getL1Fee` on a real unsigned swap tx; Arbitrum: `NodeInterface.gasEstimateL1Component` × L2 base fee | Previously missing; these are the chains' own fee APIs |
| Bridge cost | LI.FI quote for the actual token and amount: arrival amount (`toAmount`, fees with `included: true` already deducted) + `gasCosts` + fees with `included: false` | Previously a fixed 1,000 USDC quote, counted twice for included fees |
| When to ask LI.FI | Only for the best size whose profit before bridging is > 0 | One request per promising cross-chain alert; LI.FI's public limits are not documented in reach |
| Unprofitable | Still reply, with the best (least bad) size and why | The user wants to know an alert is not worth it |

## Requirements
- **FR-401**: For each deviation alert sent by `watch`, a follow-up message is sent as a Telegram reply to it.
  It never delays or drops the alert (best-effort, background).
- **FR-402**: Swap outputs come from the venue's QuoterV2 (`venues[].quoter`) at the latest block, for every
  size in `settings.trade_sizes_usd`, both legs batched through Multicall3. A venue without `quoter` → the
  follow-up says the estimate is unavailable and why.
- **FR-403**: Cross-chain: the amount bought is converted to the destination token's decimals for the pre-bridge
  estimate; for the chosen size, LI.FI quotes bridging that exact amount of the asset, and the sell leg is quoted
  again with LI.FI's `toAmount`.
- **FR-404**: Net profit (USD) = sell output × quote USD − buy input × quote USD − gas of both swaps (incl. L2 data
  fee) − bridge gas − non-included bridge fees. Exact integer math (Constitution IV); LI.FI's decimal USD strings
  are parsed exactly, no `f64`.
- **FR-405**: Gas per chain (gas price, L2 data fee) is read at most once per chain per scan cycle. Chain type for
  the L2 data fee is config (`chains.<k>.l1_fee = "op_stack" | "arbitrum"`).
- **FR-406**: The follow-up shows: chosen size; per leg venue, amount in → amount out, average fill price and its %
  difference from the alerted price; bridge tool, duration, arrival amount and extra cost; gas per chain; net profit
  and % of size. If no size is profitable: the best size and its loss. Missing parts (no native price for gas, no
  bridge route, LI.FI error) are named, never silently treated as zero.
- **FR-407**: At most 4 estimates run at once; a failing RPC or LI.FI call only affects that estimate.
- **FR-408**: Read-only (Constitution VI): quoter, fee oracles and LI.FI are `eth_call`/HTTP GET quotes; nothing is
  signed or sent. Optional env `LIFI_API_KEY` (header `x-lifi-api-key`) is never logged; `LIFI_API_URL` overrides
  the API base for tests.
- **FR-409**: `scan` output, `--once` table and the deviation alert text are unchanged.

## Out of scope
Multi-hop routes or aggregators on the swap legs, MEV/priority fees, token approvals (one-time), executing trades.

## Success criteria
- **SC-401**: On anvil with mock pools, the follow-up's numbers equal an independent recomputation from the mock
  quoter's outputs, gas and bridge response (exact to the cent).
- **SC-402**: On the user's machine with public RPCs, a same-chain and a cross-chain alert each get a follow-up whose
  buy amount is within 0.5 % of the DEX interface's "you receive" for the same size and pool (V401–V402).

## Tasks
See [tasks.md](./tasks.md).

## Validation log
| Date | Scenario | Result |
|---|---|---|
| 2026-12-19 | SC-401 anvil (ethereum + base, MockQuoter = constant product at the pool's price, mock OP GasPriceOracle 5e12 wei, mock LI.FI ×0.998 + 0.60 USD, mock Telegram) | Pass: same-chain +8.32 USD @ 1,000; cross 1.01 % −0.75 USD @ 250 (bridge not asked); cross 3.03 % +9.00 USD @ 1,000 after bridge — all amounts, gas (0.53 / 0.60) and nets equal the Python recomputation. LI.FI asked once, with the exact amount bought and the key header. |
| 2026-12-19 | Failure paths (LI.FI down, no L1 oracle) | Pass: "Cầu: chưa có báo giá …", "⚠ Chưa tính: gas Base: …", "· chưa đủ chi phí"; no unpriced cost counted as 0. RPC secret, bot token and LI.FI key absent from stdout/stderr/messages. |
| — | SC-402 live V401/V402 | Pending user (T416). |
