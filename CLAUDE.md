# CLAUDE.md
Behavioral guidelines to reduce common LLM coding mistakes. Merge with project-specific instructions as needed.
**Tradeoff:** These guidelines bias toward caution over speed. For trivial tasks, use judgment.

## 1. Think Before Coding
**Don't assume. Don't hide confusion. Surface tradeoffs.**

Before implementing:
- State your assumptions explicitly. If uncertain, ask.
- If multiple interpretations exist, present them - don't pick silently.
- If a simpler approach exists, say so. Push back when warranted.
- If something is unclear, stop. Name what's confusing. Ask.

## 2. Simplicity First
**Minimum code that solves the problem. Nothing speculative.**

- No features beyond what was asked.
- No abstractions for single-use code.
- No "flexibility" or "configurability" that wasn't requested.
- No error handling for impossible scenarios.
- If you write 200 lines and it could be 50, rewrite it.

Ask yourself: "Would a senior engineer say this is overcomplicated?" If yes, simplify.

## 3. Surgical Changes
**Touch only what you must. Clean up only your own mess.**

When editing existing code:
- Don't "improve" adjacent code, comments, or formatting.
- Don't refactor things that aren't broken.
- Match existing style, even if you'd do it differently.
- If you notice unrelated dead code, mention it - don't delete it.

When your changes create orphans:
- Remove imports/variables/functions that YOUR changes made unused.
- Don't remove pre-existing dead code unless asked.

The test: Every changed line should trace directly to the user's request.

## 4. Goal-Driven Execution
**Define success criteria. Loop until verified.**

Transform tasks into verifiable goals:
- "Add validation" → "Write tests for invalid inputs, then make them pass"
- "Fix the bug" → "Write a test that reproduces it, then make it pass"
- "Refactor X" → "Ensure tests pass before and after"

For multi-step tasks, state a brief plan:
```
1. [Step] → verify: [check]
2. [Step] → verify: [check]
3. [Step] → verify: [check]
```

Strong success criteria let you loop independently. Weak criteria ("make it work") require constant clarification.

## 5. Session Start
**Read project files before doing anything.**

At the start of every session, read in this order:
1. `CLAUDE.md` in the project root — project memory: stack, structure, decisions, known issues
2. `DEVLOG.md` — what was done recently

Do not browse the file tree, ask questions, or write code until these are read.
If any of these files don't exist yet, create them before proceeding.

---
**These guidelines are working if:** fewer unnecessary changes in diffs, fewer rewrites due
to overcomplication, clarifying questions come before implementation rather than after mistakes,
and each new session starts with full context in under a minute.

---
**Companion files** (maintained per-project, not here):
- `CLAUDE.md` — project memory: stack, structure, conventions, known issues, module status
- `DEVLOG.md` — change history: one line per task, entries older than 7 days auto-deleted,
  compress to summary line when exceeding 30 lines

---

# Project memory

## Stack
- **Language: Rust** (stable toolchain, edition 2024), Cargo workspace (`crates/*`). alloy 2.8 (`signer-local` only for 005 execution), tokio, clap, comfy-table, csv, serde_json, jiff; hmac/sha2/base64 for 006 exchange request signing.
- Base rules & skill catalog: https://github.com/gpaul1999/base-project-require-skills (guidelines above are copied from its `CLAUDE.md`).

## Structure
- `.claude/skills/` — installed agent skills (committed, so every session has them).
- `.specify/` — spec-kit templates, scripts and `memory/constitution.md`.
- `.mcp.json` — project MCP servers (Playwright).
- `crates/dex-spread/` — the only crate; binary `dex-spread` (read-only except `watch` with `execution.mode = "live"` — Constitution VI, Guarded Execution).
  - `src/{config,dex,price,spread,format}.rs` — feature 001 monitor (`dex-spread` without subcommand, one table then exit); `dex.rs` holds the `sol!` bindings.
  - `src/scan/` — feature 002 scanner (`scan` subcommand): `config` (scan.toml, validation, CLI overrides),
    `tokens` (token lists → assets via union-find on bridgeInfo), `fetch` (Multicall3 discovery + pinned reads, RPC),
    `valuation` (USD price/TVL, pool choice), `deviation` (venue pairs, filters, sort), `report` (table, CSV, JSON).
  - `config/default.toml` (001), `config/scan.toml` (002), `data/tokenlists/` (vendored snapshots + SOURCES.md).
  - `src/notify.rs` — feature 003: Telegram message format + client (429 retry, token never in errors).
  - `src/fees.rs` — feature 004 cost inputs: per-chain gas context (`eth_gasPrice` + L2 L1-data fee via OP
    GasPriceOracle / Arbitrum NodeInterface, `l1_fee` in scan.toml), LI.FI bridge quote client (`li.quest`,
    optional env `LIFI_API_KEY`, never logged).
  - `src/profit.rs` — feature 004 profit estimate per deviation: QuoterV2 quotes (venue `quoter` in scan.toml)
    for each `settings.trade_sizes_usd`, best net size, bridge + re-quote cross-chain; sent as a Telegram reply.
  - feature 005 automatic trading (`[execution]` in scan.toml, mode off/dry_run/live):
    `src/wallet.rs` (the one key from env `WALLET_PRIVATE_KEY`, Debug shows only the address; balances,
    allowance, `send` = fill/simulate + sign + raw send via `send_rpc_url` or rpc + receipt; `watch_only` from
    env `WALLET_ADDRESS` for `dry_run`);
    `src/probe.rs` + `contracts/TransferProbe.sol` (+ committed `.bin-runtime`, solc 0.8.28): flash-borrow
    transfer probe via `eth_call` code override; `src/execute/` — `plan.rs` (pure size/minOut/budget/realized-net
    math, approval steps, gas needs), `gate.rs` (pause, cooldown, daily loss, `/resume` from `out_dir/trades.jsonl`),
    `mod.rs` (Executor: gate, `/pause` `/resume` `/status`, notices, journal, `open_trade.json` restart marker),
    `run.rs` (one trade: checks before it, balances, report), `steps.rs` (wrap, exact approvals, router
    `multicall(deadline,[exactInputSingle])`, LI.FI bridge + `/status`, ask flow with Telegram buttons, sell-back),
    `text.rs` (messages). LI.FI tx quote/status in `fees.rs`.
  - feature 006 CEX prices (`[cex]` in scan.toml, observe only): `src/cex/` — `mod.rs` (`Exchange`, `CexBook`
    matching by (network → chain, contract), `Cex` refresh of coins hourly / tickers per cycle, status lines),
    `exchanges.rs` (paths + pure parsers of the five APIs), `client.rs` (HTTP, signed GETs with optional read-only
    keys from env, never logged), `book.rs` (exact decimals, multiplier, order-book walk, fees), `parse.rs`,
    `opportunity.rs` (DEX↔CEX candidates). `profit.rs`: `CexRoute` (cross-chain via an exchange) and
    `estimate_dex_cex`; `notify.rs`: price line, route section, `format_dex_cex`.
  - `e2e/` — anvil e2e harness for 005/006 (mock contracts, seed, mock LI.FI/Telegram/exchanges, `run.sh`, see its README).
- `deploy/dex-spread-watch.service` — systemd unit for `dex-spread watch`.
- `.env.example` — template for `TELEGRAM_BOT_TOKEN`/`TELEGRAM_CHAT_ID`/`RPC_URL_<CHAIN>`; copy to `.env`
  (gitignored) — `watch`/`scan` load it via `dotenvy` before reading env vars.
- `specs/NNN-*/` — spec-kit artifacts per feature; `docs/research/` — research notes.
- `README.md` — usage.

## Module status
- 001 dex-price-spread: MVP (US1) done; US2 (refreshing table) dropped 2026-12-19 — `watch` (003) covers it,
  `--once` flag and `settings.interval_secs` removed; US3 config validation not implemented.
- 002 multichain-spread-scanner: all code tasks done (US1–US3); live-RPC validation (V1–V9) pending on the
  user's machine — see `specs/002-multichain-spread-scanner/checklists/validation.md`.
- 003 telegram-watch: `dex-spread watch` done (loop, per-chain streaming; since 2026-12-25 only actionable pairs
  (deviation + estimate in one message) plus a silent "🔍 Vòng quét" line per cycle; config reload per cycle,
  Telegram via env `TELEGRAM_BOT_TOKEN`/`TELEGRAM_CHAT_ID`); live run with a real bot pending user (T308).
- 004 execution-profit: done (T401–T415); live check against real quoters/LI.FI pending user (T416).
- 005 trade-execution: done (T500–T515, T518), anvil e2e passed; live checks on the VPS pending user (T516–T517).
- 006 cex-prices: done (T601–T614), anvil e2e with a mock exchange passed; live check on the VPS pending user
  (T615: exchange reachability, network-name tables, OKX fields — research §7).

## Known issues
- The cloud container's proxy blocks the public RPC hosts; live runs happen locally or with `RPC_URL_<CHAIN>`.
- Public RPCs may still rate-limit/overload a full scan under load even with `settings.request_gap_ms`
  pacing and the smaller default `batch_size`; a flaky chain (seen on Polygon) is best fixed with an own
  RPC URL (`RPC_URL_<CHAIN>`).

## Skills & toolkits
Follow the routing table in https://github.com/gpaul1999/base-project-require-skills/blob/main/skills/README.md (§0).
Installed here:
- **Spec-driven implement** → `spec-kit` v1.5.1: `/speckit-constitution → /speckit-specify → /speckit-plan → /speckit-tasks → /speckit-implement` (optional: `/speckit-clarify`, `/speckit-analyze`, `/speckit-checklist`, `/speckit-converge`).
- **Coding discipline** → `mattpocock` toolkit (upstream `mattpocock/skills` @ `8b78b53`; the `gpaul1999/skills` fork was not reachable at install time). Use only:
  `tdd`, `diagnosing-bugs`, `code-review`, `domain-modeling`, `codebase-design`, `research`, `resolving-merge-conflicts`.
  AVOID its spec-pipeline group (`to-spec`, `to-tickets`, `wayfinder`, `implement`, `triage`, `setup-*`) — spec-kit covers that —
  and `prototype`. TypeScript-only skills (`setup-ts-deep-modules`, `migrate-to-shoehorn`) don't apply to Rust.
- **E2E test / browser / screenshot** → skill `playwright-e2e` (auto), MCP `@playwright/mcp@0.0.77` in `.mcp.json`.
  Only relevant once the project has a web UI. In headless/cloud containers add `--headless` to the server args.

Only use installed toolkits; if one is needed but not installed (gstack, markitdown, taste-skill, marketingskills, html-anything), ask the user to install it first.
