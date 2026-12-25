# Feature 005: Automatic trade execution

**Status**: planned, awaiting user review · **Builds on**: 004-execution-profit · **Date**: 2026-12-20

## Goal
When `watch` finds a deviation whose 004 estimate is fully priced and profitable, execute it from one hot
wallet: buy on the cheaper pool, bridge if the venues are on different chains, sell on the dearer pool. Every
on-chain step is reported on Telegram. The profit floor is enforced on-chain through each swap's
`amountOutMinimum`, so a trade that would no longer pay is reverted or not sent.

## Request (user, 2026-12-20)
- The service holds the private key of **one** wallet and reads its balances on each chain.
- For alerts that are profitable and feasible, trade with the balance available, at the size and profit
  estimated before.
- Approve only the DEX router / bridge, only for the exact amount of each trade; nothing extra.
- Notify success for every step.

### Answers to the planning questions (2026-12-20)
| # | Question | Answer |
|---|---|---|
| 1 | Automatic or confirm each trade? | **Fully automatic** |
| 2 | Which deviations? | **Same-chain and cross-chain** |
| 3 | Limits | **Max 1,000 USD per trade**; estimates should use small sizes: 10 / 20 / 50 / 100 / … |
| 4 | Capital held per chain | DEX pools mostly quote in ETH (wrapped native), not USDC/USDT; "cần xem xét thêm" → proposal D4 below |
| 5 | Which tokens? | **Every token the scan covers** (suspect spreads are already dropped) → safeguard D6 below |
| 6 | A leg fails halfway | **Ask the user first; no answer within 5 minutes → sell back** |
| 7 | Which chains? | **All chains**, Ethereum mainnet included → safeguard D7 below |
| 8 | Slippage tolerance | **Derived from the estimated profit margin**; if slippage would leave no profit, don't trade |
| 9 | Key storage | VPS, **plaintext `.env`** |

## Defaults chosen (to review)
| # | Question | Default | Why |
|---|---|---|---|
| D1 | Mode | `execution.mode = "off"` unless set; `"dry_run"` does everything except signing (messages say "sẽ thực hiện"); `"live"` sends | Nothing is ever sent by accident; dry-run on the VPS first |
| D2 | Size ladder | `trade_sizes_usd = [10, 20, 50, 100, 200, 500, 1000]`; `execution.max_trade_usd = 1000` | Answer 3 |
| D3 | Minimum profit | `execution.min_profit_usd = 1` (net after every cost, at the worst price the swaps accept) | A 0-profit trade is pure risk |
| D4 | Capital | Trade only with the low pool's **quote token** as held. If it is the wrapped native (WETH/WBNB/WPOL/WAVAX) and short, wrap native coin, keeping `execution.gas_reserve_usd = 10` of native for gas. If it is a stable and short → skip (no auto-conversion in v1). The sale proceeds stay in the high pool's quote token | Matches answer 4 without adding a third swap; trading size = min(best size, capital) |
| D5 | Slippage | Budget = estimated net − `min_profit_usd`. Buy: `amountOutMinimum` = quoted × (1 − budget/2 ÷ size). Sell: `amountOutMinimum` = the amount that leaves exactly `min_profit_usd` after the actual cost so far. Cross-chain: the bridge's slippage gets half of what the buy leaves (budget/4, at most 3 %), so the sell keeps the rest. No budget → no trade | Answer 8, enforced on-chain |
| D6 | Scam tokens | Before buying, a **transfer probe**: one `eth_call` with a code override that flash-borrows the asset from each pool and sends it back, measuring what arrives. Any transfer tax or blocked transfer → skip. Tolerance 0.01 % (1 bp), for tokens that round by a few wei; a real tax is ≥ 0.1 % | The suspect filter only drops spreads > 50 %; it cannot see honeypots or taxed tokens, which can show a normal 3 % spread. Read-only, no allowlist needed |
| D7 | Ethereum MEV | Send Ethereum transactions through Flashbots Protect (`send_rpc_url = "https://rpc.flashbots.net"`); any chain can set `send_rpc_url` | A public mainnet swap with a slippage allowance is a sandwich target; reverted Protect txs cost no gas |
| D8 | Concurrency | One trade at a time for the whole process; other deviations meanwhile are skipped (logged) | No balance or nonce races; v1 |
| D9 | Repeats | After a failed or abandoned trade, the same asset is skipped for `execution.cooldown_secs = 3600` | Stops a failure loop; a successful trade needs none (the next cycle re-quotes) |
| D10 | Daily loss | `execution.max_daily_loss_usd = 50`: realized losses in the last 24 h reaching it pause execution (Telegram notice right after the trade that reached it, not as a reply to an alert) | Bounds the damage of a bug or a bad market |
| D11 | Kill switch | Telegram `/pause` and `/resume` from the configured chat; `/status` shows mode, balances and the open trade | You can stop it from the phone |
| D12 | Bridge wait | Poll LI.FI `/status` every 15 s; after `execution.bridge_timeout_secs = 1800` notify and keep polling up to 2 h | Bridges usually take 1–20 min |
| D13 | Sell-back | After 5 min without an answer (`execution.ask_timeout_secs = 300`): sell where the token is (destination chain → high pool; source chain after a refund → low pool), accepting at most `execution.sell_back_slippage_bps = 100` below a fresh quote | Answer 6; the limit still blocks a sandwich |

## Requirements
- **FR-501**: Execution runs only inside `watch`, only when `execution.mode` is `dry_run` or `live`. `live`
  needs env `WALLET_PRIVATE_KEY`; the key is never written to logs, Telegram, errors or files. `dry_run`
  also works with only the public env `WALLET_ADDRESS` (watch-only, cannot sign; added 2026-12-25).
- **FR-502**: Candidates: a 004 estimate that is **complete** (no unpriced cost, bridge quoted or not
  needed) with net ≥ `min_profit_usd`, an asset not cooling down, no trade in progress, execution not paused.
  Since 2026-12-25 the estimate itself runs the transfer probe on both pools when it looks profitable, and
  treats LI.FI's "invalid or in deny list" as a red flag: such an asset gets a "🚫 bỏ qua" reply instead of
  the profit estimate and is never a candidate (execution still probes again at the traded size).
- **FR-503**: Before any transaction: wallet balances (quote token, native for gas on every chain involved)
  are read; size = min(best size, capital, `max_trade_usd`); both legs are re-quoted at that size, plus the
  bridge for cross-chain; the transfer probe passes; the re-quoted net still ≥ `min_profit_usd`.
- **FR-504**: Approvals: `approve(spender, exact amount)` per leg; the spender must be the venue's `router` in
  config or the LI.FI Diamond (research R3); a non-zero leftover allowance is set to 0 first; after a failed or
  abandoned leg the allowance is reset to 0. Never `max` / unlimited.
- **FR-505**: Swaps go through the venue's router (`exactInputSingle`, recipient = the wallet), wrapped in
  `multicall(deadline, …)` with `deadline` = now + 120 s and `amountOutMinimum` from D5. Each transaction is
  simulated (`eth_estimateGas`) before it is signed; a failed simulation aborts that step.
- **FR-506**: Cross-chain: LI.FI `/quote` with the wallet as `fromAddress`/`toAddress` and the exact amount
  bought; its `transactionRequest.to` must be the LI.FI Diamond on that chain and `chainId` the source chain;
  `/status` is polled until `DONE`/`FAILED`. `REFUNDED` and `FAILED` go to the ask flow (FR-508) on the
  source chain. `PARTIAL` (another token arrived) is reported and left to the operator: the bot has no pool data
  to sell that token (decided during implementation, 2026-12-22).
- **FR-507**: Every transaction gets a Telegram message, as a reply to the deviation alert: step, amounts,
  tx hash with explorer link; failures with the reason. The last message gives the realized net profit from
  balance changes (gas and L2 fees included) next to the estimate.
- **FR-508**: Ask flow: if after a leg the next one cannot meet its minimum (price moved, bridge
  partial/refunded/failed, revert), Telegram asks with buttons **Bán ngay** / **Giữ**. Only the configured
  chat counts. No answer in `ask_timeout_secs` → sell back (D13). **Giữ** → the bot leaves the position to the
  user.
- **FR-509**: Every trade is appended to `out_dir/trades.jsonl`: deviation (both venues with price and quote
  token, spread), estimate, steps with tx hashes, balance changes, realized net, outcome. A `/resume` appends a
  `{"resumed_at": …}` line, so a restart keeps not counting the losses before it.
- **FR-510**: `max_daily_loss_usd`, `cooldown_secs`, `/pause` `/resume` `/status` as in D9–D11. A restart
  starts unpaused, with the daily-loss window rebuilt from `trades.jsonl`, unless a live trade was interrupted
  (`out_dir/open_trade.json` present): then it starts paused and lists what to check (added 2026-12-25 after
  review). A transaction without receipt, a bridge without refund or past 2 h, or unreadable final balances also
  pause execution until `/resume`.
- **FR-511**: `dry_run` runs FR-502 – FR-503 and the probe for real, then sends one "sẽ thực hiện" message
  with the planned transactions instead of signing them. That message and the "⏭" skip reason go out at most
  once per alert per `cooldown_secs`, since the alert itself repeats every cycle.

## Success criteria
- **SC-501**: On anvil (mock routers, tokens, bridge, LI.FI and Telegram), a same-chain and a cross-chain
  trade end with the realized net equal to an independent recomputation, allowances 0 afterwards, one
  Telegram message per transaction.
- **SC-502**: On anvil, a price move after the buy triggers the ask flow; the timeout sells back; a taxed and a
  honeypot token are skipped by the probe; the key never appears in output.
- **SC-503**: On the VPS, 24 h of `dry_run` with real RPCs, then `live` with `max_trade_usd = 20`, one
  same-chain and one cross-chain trade with the expected messages (V501–V502).

## Out of scope (v1)
- An own on-chain executor contract (atomic same-chain buy + sell in one transaction).
- Inventory mode (pre-positioned tokens on both chains, rebalancing later).
- Auto-converting between stables and wrapped native; automatic rebalancing between chains.
- Encrypted keystore (answer 9: plaintext `.env`; see plan "Key handling").

## Tasks
See [tasks.md](./tasks.md).

## Validation log
| Date | Scenario | Result |
|---|---|---|
| 2026-12-22 | Anvil e2e, same-chain live (Ethereum Uniswap UNI/WETH 6.00 → PancakeSwap UNI/USDC 6.12): wrap, approve, buy, approve, sell | Pass: realized +9.35 USD (est. +8.42) = independent recomputation; allowances 0; 5 tx, 5 messages, all replies to the alert |
| 2026-12-22 | Anvil e2e, cross-chain live (Base Uniswap 5.94 → mock LI.FI bridge → Ethereum PancakeSwap 6.12) | Pass: 7 tx / 7 messages, realized +10.66 USD (est. +9.13) = recomputation; allowances 0 incl. the Diamond |
| 2026-12-22 | Anvil e2e, price moves after the buy (router trap drops the sell pool to 5.90) | Pass: ask with buttons; no answer → sold back after `ask_timeout_secs` (-26.82 USD, `sold_back`); "Giữ" → token held (`held`); "Bán ngay" → sold back; a stranger chat's press and `/pause` ignored |
| 2026-12-22 | Anvil e2e, 1 % transfer-tax token / honeypot token | Pass: both skipped by the transfer probe before any transaction |
| 2026-12-22 | Anvil e2e, dry_run + `/status` | Pass: one "🧪 Dry run" plan message, no transaction; `/status` shows mode, address, loss |
| 2026-12-22 | All e2e outputs (stdout, stderr, Telegram, LI.FI log, journal) | Pass: wallet key, bot token and RPC API keys absent |
| 2026-12-25 | Review fixes re-run: all scenarios above on the rebuilt binary | Pass, same numbers |
| 2026-12-25 | Anvil e2e, wallet already holds 50 UNI on Base, LI.FI reports FAILED with no refund | Pass: the 50 UNI are not sold; trade `held`, execution paused, `open_trade.json` kept |
| 2026-12-25 | Anvil e2e, service killed while the bridge is pending, then restarted | Pass: "⛔ … chưa kết thúc" with the checklist, starts paused (`/status`), the next cycle does not trade |
| 2026-12-25 | Anvil e2e, source chain stops mining after the LI.FI quote (approve without receipt) | Pass: after 5 min no further transaction (no revoke), trade `held`, paused with the tx link |
| 2026-12-25 | Remaining review items: all 13 scenarios re-run from the committed harness `crates/dex-spread/e2e/` (realized net recomputed with losses rounded up) | Pass, same numbers as before |
| 2026-12-25 | Anvil e2e, dry_run with only `WALLET_ADDRESS` + `/status` | Pass: same 🧪 plan as with the key; `/status` lists balances per chain |
| 2026-12-25 | Anvil e2e, live with only `WALLET_ADDRESS` | Pass: one ⏭ "cần WALLET_PRIVATE_KEY", no transaction |
| 2026-12-25 | Anvil e2e, failed bridge without refund (loss 1,000 USD > 50) | Pass: ⛔ daily-loss notice right after the trade, as its own message |
| 2026-12-25 | Only actionable pairs + silent cycle line: anvil e2e same, cross, tax, dry | Pass: one 📊 message (deviation + estimate or 🚫), tx messages reply to it, silent 🔍 line each cycle |
| 2026-12-25 | Probe at estimate time: anvil e2e tax, honeypot, same, cross | Pass: tax/honeypot get one "🚫 bỏ qua" reply and no 💰 estimate, no trade; same/cross unchanged (+9.35 / +10.66) |
