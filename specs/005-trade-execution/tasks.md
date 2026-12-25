# Tasks: 005 trade execution

Test-first: each "Test +" task writes failing tests before the code. Nothing is implemented until the user
has reviewed spec.md (answers and defaults D1–D13).

## Phase 0: Prerequisites
- [X] T500 Review fixes from 2026-12-20:
  - `Estimate::is_complete()` used for execution;
  - stale `suspect` in `specs/002…/contracts/{output,cli-scan}.md`;
  - `request_gap_ms` comment in `scan/fetch.rs`.
- [X] T501 Constitution v2.0.0: replace principle VI with "Guarded Execution" (plan.md), sync impact report, CLAUDE.md

## Phase 1: Config and wallet
- [X] T502 Test + `[execution]` settings and validation, `Venue.router`, `ScanChain.send_rpc_url`, ladder 10 → 1000 in `scan/config.rs`; values in `config/scan.toml` (research R1)
- [X] T503 Test + `wallet.rs`: key from env, redacted Debug/Display, address; signing provider per chain (alloy `signer-local`); `send_rpc_url` for sending
- [X] T504 Test + balances: ERC-20 `balanceOf` + native per chain (one call per token, not one Multicall3:
  a trade reads at most 6 balances, and the realized net compares reads made after each receipt); capital in USD; gas reserve

## Phase 2: Safety checks
- [X] T505 `contracts/TransferProbe.sol` + committed runtime bytecode; test + `probe.rs` decode and pass/fail rule
- [X] T506 Test + trade planning (pure): size, budget, buy/sell `amountOutMinimum` (rounding tightens), realized net from balance deltas
- [X] T507 Test + LI.FI execution quote: `transactionRequest`/`approvalAddress` validation against the Diamond, `/status` parsing (COMPLETED, PARTIAL, REFUNDED, FAILED)

## Phase 3: Execution
- [X] T508 Test + exact approvals (allowance read, reset to 0 when non-zero, approve exact, revoke after failure)
- [X] T509 Swap step: `multicall(deadline, [exactInputSingle])`, `eth_estimateGas` simulation, send, receipt, received = balance delta
- [X] T510 Same-chain trade state machine (wrap if needed → buy → re-quote → sell); dry_run plan message
- [X] T511 Cross-chain: bridge step + `/status` polling + resume into the sell
- [X] T512 Ask flow: inline keyboard, `getUpdates` loop (configured chat only), timeout → sell back (D13); `/pause` `/resume` `/status`
- [X] T513 Gate: one trade at a time, cooldown, daily-loss pause, rebuilt from `trades.jsonl`; journal writing

## Phase 4: Watch integration and messages
- [X] T514 Test + step messages (tx link per chain explorer), final realized vs estimate; wire executor into `watch`

## Phase 5: Validation and docs
- [X] T515 Anvil e2e SC-501 / SC-502 (mocks in plan.md)
- [ ] T516 (pending user) Verify live on the VPS: state-override support of each RPC (R3), Flashbots Protect receipts (R4)
- [ ] T517 Live V501 (same-chain) / V502 (cross-chain) with `max_trade_usd = 20` after 24 h `dry_run` (pending user)
- [X] T518 README (setup, key handling, modes, commands), `.env.example` (`WALLET_PRIVATE_KEY`), systemd unit hardening, CLAUDE.md, DEVLOG

## Review fixes (2026-12-25)
- [X] T519 Money safety: same-chain gas includes the sell; no gas counted as 0; bridge refund/arrival as change
  since the start; no receipt → halt and pause; `open_trade.json` restart marker; final read retried, unknown
  net pauses; allowances revoked before the ask flow; `approval_steps` tests
- [X] T520 Split `execute/mod.rs` into `run.rs` (checks, balances, report), `steps.rs` (transactions), `text.rs`
  (messages); pure helpers in `plan.rs`; `Approval` type; one `settle` for send/swap
- [X] T521 `/status` balances per chain (D11); `WALLET_ADDRESS` watch-only for `dry_run` (FR-501); journal
  deviation prices and spread (FR-509); daily-loss notice right after the trade (D10); `/resume` persisted
  (FR-510); skip / dry-run notices once per alert per `cooldown_secs` (FR-511); `execution.lifi_diamond` in
  config (FR-504/506); losses round up in the realized net (Constitution IV)
- [X] T522 Commit the anvil e2e harness: `crates/dex-spread/e2e/`
- [X] T523 Transfer probe and LI.FI deny-list check at estimate time (`profit::token_problem`): "🚫 bỏ qua" reply
  instead of a fake profit for taxed / honeypot / refused tokens (seen live: BABYDOGE BNB → Ethereum)
- [X] T524 Watch sends only actionable pairs: one message = deviation + estimate (profitable or 🚫 blocked),
  trade messages reply to it; silent "🔍 Vòng quét #n xong" line per cycle (`disable_notification`)
