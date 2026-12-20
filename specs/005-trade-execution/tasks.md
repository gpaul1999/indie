# Tasks: 005 trade execution

Test-first: each "Test +" task writes failing tests before the code. Nothing is implemented until the user
has reviewed spec.md (answers and defaults D1–D13).

## Phase 0: Prerequisites
- [ ] T500 Review fixes from 2026-12-20:
  - `Estimate::is_complete()` used for execution;
  - stale `suspect` in `specs/002…/contracts/{output,cli-scan}.md`;
  - `request_gap_ms` comment in `scan/fetch.rs`.
- [ ] T501 Constitution v2.0.0: replace principle VI with "Guarded Execution" (plan.md), sync impact report, CLAUDE.md

## Phase 1: Config and wallet
- [ ] T502 Test + `[execution]` settings and validation, `Venue.router`, `ScanChain.send_rpc_url`, ladder 10 → 1000 in `scan/config.rs`; values in `config/scan.toml` (research R1)
- [ ] T503 Test + `wallet.rs`: key from env, redacted Debug/Display, address; signing provider per chain (alloy `signer-local`); `send_rpc_url` for sending
- [ ] T504 Test + balances: ERC-20 `balanceOf` + native, one Multicall3 per chain; capital in USD; gas reserve

## Phase 2: Safety checks
- [ ] T505 `contracts/TransferProbe.sol` + committed runtime bytecode; test + `probe.rs` decode and pass/fail rule
- [ ] T506 Test + trade planning (pure): size, budget, buy/sell `amountOutMinimum` (rounding tightens), realized net from balance deltas
- [ ] T507 Test + LI.FI execution quote: `transactionRequest`/`approvalAddress` validation against the Diamond, `/status` parsing (COMPLETED, PARTIAL, REFUNDED, FAILED)

## Phase 3: Execution
- [ ] T508 Test + exact approvals (allowance read, reset to 0 when non-zero, approve exact, revoke after failure)
- [ ] T509 Swap step: `multicall(deadline, [exactInputSingle])`, `eth_estimateGas` simulation, send, receipt, received = balance delta
- [ ] T510 Same-chain trade state machine (wrap if needed → buy → re-quote → sell); dry_run plan message
- [ ] T511 Cross-chain: bridge step + `/status` polling + resume into the sell
- [ ] T512 Ask flow: inline keyboard, `getUpdates` loop (configured chat only), timeout → sell back (D13); `/pause` `/resume` `/status`
- [ ] T513 Gate: one trade at a time, cooldown, daily-loss pause, rebuilt from `trades.jsonl`; journal writing

## Phase 4: Watch integration and messages
- [ ] T514 Test + step messages (tx link per chain explorer), final realized vs estimate; wire executor into `watch`

## Phase 5: Validation and docs
- [ ] T515 Anvil e2e SC-501 / SC-502 (mocks in plan.md)
- [ ] T516 Verify live on the VPS: state-override support of each RPC (R3), Flashbots Protect receipts (R4)
- [ ] T517 Live V501 (same-chain) / V502 (cross-chain) with `max_trade_usd = 20` after 24 h `dry_run` (pending user)
- [ ] T518 README (setup, key handling, modes, commands), `.env.example` (`WALLET_PRIVATE_KEY`), systemd unit hardening, CLAUDE.md, DEVLOG
