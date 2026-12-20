# Implementation Plan: Automatic trade execution

**Spec**: [spec.md](./spec.md) · **Research**: [research.md](./research.md) · **Date**: 2026-12-20

## Summary
Add an executor to `watch`: it takes a fully priced, profitable 004 estimate and turns it into a short
sequence of approve / swap / bridge transactions from one wallet. Before any transaction it re-checks the
trade (balances, fresh quotes, transfer probe). Each swap carries an `amountOutMinimum` that keeps the trade at
or above `min_profit_usd`. Each step is reported as a Telegram reply to the alert. When a later leg can no
longer pay, the executor asks on Telegram and sells back after 5 minutes without an answer.

## Gate: constitution amendment (must land first, T501)
Principle VI ("Read-Only Operation") forbids keys and signing. This feature needs **v2.0.0** (MAJOR: a
redefined principle). Proposed text:

> ### VI. Guarded Execution
> Reading public data is the default; transactions are allowed only under these rules.
> - Signing happens only in `watch` with `execution.mode = "live"`. Every other command and mode never signs.
> - Exactly one wallet key, from env `WALLET_PRIVATE_KEY` (or the gitignored `.env`). Never in code, config,
>   the repository, logs, messages, error text or files written by the program.
> - Token approvals only to the router / bridge addresses pinned in config, for the exact amount of the step;
>   never unlimited; left at 0 after a failed or abandoned step.
> - Every swap carries `amountOutMinimum` and a deadline; every transaction is simulated before it is signed.
> - Hard limits (max size per trade, daily loss) are enforced in code, and every transaction is reported to the
>   operator.
>
> Rationale: execution is the point of the research, but a bug must not be able to drain the wallet or
> grant lasting access to it.

## Flow
```
004 estimate complete & net ≥ min_profit ─► gate (mode, paused, busy, cooldown, daily loss)
  ─► balances (quote token low, native gas on each chain) ─► size = min(best, capital, max_trade_usd)
  ─► re-quote buy + sell (+ LI.FI) at size; net ≥ min_profit? ─► transfer probe (low & high pool)
  ─► dry_run: send "sẽ thực hiện" plan, stop
  ─► live:
     [wrap native if quote = wrapped native and short]
     approve(quote_low → router_low, amount_in) ─► swap buy (minOut_buy) ─► received = balance delta
     same-chain:  re-quote sell(received); minOut_sell = cost so far + min_profit
                  approve(asset → router_high, received) ─► swap sell (minOut_sell)
     cross-chain: LI.FI quote(received, wallet) ; to/approvalAddress == Diamond ; net ≥ min_profit
                  approve(asset → Diamond, received) ─► send LI.FI tx ─► poll /status
                  DONE/COMPLETED: re-quote sell(arrived); minOut_sell ; approve ─► swap sell
     any "cannot meet minimum" / revert / PARTIAL / REFUNDED / FAILED ─► ask flow (Bán ngay | Giữ, 5 min → sell back)
  ─► realized net from balance deltas (native included: gas + L2 fee + bridge value) ─► Telegram + trades.jsonl
```
Leftover allowance after any failed step → `approve(spender, 0)`.

## Modules
| File | Change |
|---|---|
| `scan/config.rs` | `[execution]` section (mode, max_trade_usd, min_profit_usd, gas_reserve_usd, max_daily_loss_usd, cooldown_secs, ask_timeout_secs, sell_back_slippage_bps, bridge_timeout_secs) with validation; `Venue.router`; `ScanChain.send_rpc_url`; default ladder 10 → 1000 |
| `config/scan.toml` | routers (research R1), `send_rpc_url` for ethereum, `[execution]` defaults with `mode = "off"` |
| `wallet.rs` (new) | key from env behind a type whose `Debug`/`Display` print only the address; per-chain signing provider; balances (ERC-20 + native) |
| `probe.rs` (new) + `contracts/TransferProbe.sol` | the R3 probe: compiled runtime bytecode committed next to its source and the solc version; `eth_call` with code override; decode result |
| `execute.rs` (new) | state machine of one trade (steps above); pure planning functions (size, minOut, budget split, realized net) kept separate from the async I/O |
| `fees.rs` | LI.FI: quote with wallet + `transactionRequest`, `/status` polling |
| `notify.rs` | step messages, ask message with inline keyboard, `getUpdates` long-poll for button presses and `/pause` `/resume` `/status` (configured chat only) |
| `profit.rs` | `Estimate::is_complete()` (no notes, bridge Quoted/NotNeeded); expose the chosen trade's quotes |
| `main.rs` | executor task (one at a time) fed by the estimates; Telegram update loop |
| `Cargo.toml` | alloy features `signer-local`, `network` (+ state-override types): existing dependency |

## Exact math (Constitution IV)
- Budget (USD ×10^18) = net_est − min_profit. Buy share = budget/2; the buy's minOut =
  quoted_out − ⌈quoted_out × share ÷ in_usd⌉. Rounding always tightens the limit, never loosens it.
- Sell minOut (in quote_high units) = ⌈(in_usd + realized costs so far + remaining est. gas + min_profit) ×
  10^dec ÷ usd(quote_high)⌉.
- Realized net = Σ USD(balance deltas of the quote tokens) + USD(native delta) at the cycle's prices.

## Key handling (answer 9: plaintext `.env` on the VPS)
Mitigations, written into the README:
- A dedicated wallet holding only trading capital.
- `.env` mode 600, owned by the service user.
- systemd `EnvironmentFile=` with `ProtectHome`, `NoNewPrivileges`.
- The key is read once, never logged or echoed; `/status` shows only the address.

## Testing
- **Unit, test-first**: config rules; size/budget/minOut/realized-net math; LI.FI tx validation (wrong `to`,
  wrong chain, wrong approvalAddress); `/status` parsing; probe decode; Telegram update parsing (other chat
  ignored); key redaction (`format!("{:?}")` has no key).
- **Anvil e2e (SC-501/502)**, all in the scratchpad:
  - two anvil chains;
  - `MockERC20` with transfers and allowances, plus taxed and honeypot variants;
  - `MockRouter` (IV3SwapRouter, constant product as in the 004 MockQuoter) and pools supporting `flash`;
  - mock LI.FI whose `transactionRequest` targets a `MockBridge` at the Diamond address, burning on chain A
    while the mock mints on chain B and serves `/status`;
  - mock Telegram with `getUpdates` (button press and timeout with `ask_timeout_secs = 5`).
- **Live (SC-503)**: VPS, 24 h `dry_run`, then `live` with `max_trade_usd = 20`.

## Risks accepted in v1
- Legs are separate transactions: between the buy and the sell the price can move. Bounded by minOut plus the
  ask flow, not eliminated (an own atomic executor contract is out of scope).
- Cross-chain trades hold the asset for the bridge time.
- The plaintext key on the VPS: anyone with root on the VPS controls the wallet.
- LI.FI is trusted for routing; the checks pin only the contract address and the amounts.
