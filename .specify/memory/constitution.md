<!-- Sync Impact Report
Version: 2.0.0 → 2.1.0 (MINOR: principle VI expanded with read-only exchange API keys, specs/006-cex-prices)
Earlier: 1.0.0 → 2.0.0 (MAJOR: VI. Read-Only Operation → VI. Guarded Execution, specs/005-trade-execution)
Templates: no change needed. Follow-up: CLAUDE.md structure line updated.
-->
# Indie Constitution

## Core Principles

### I. Simplicity First
Every change MUST be the minimum code that solves the stated problem.
- No features, options or configurability beyond what the current spec asks for.
- No abstractions (traits, generics, layers) for a single concrete use; introduce one only when a
  second real use exists.
- No error handling for scenarios that cannot occur.

Rationale: speculative code is the most common source of bloat and bugs in agent-written code.

### II. Test-First for Core Logic (NON-NEGOTIABLE)
Pure logic — price math, decimal normalization, spread calculation, config parsing — MUST have
tests written before the implementation, and those tests MUST fail before they pass.
- `cargo test` MUST pass on every commit.
- Network I/O (RPC calls) is kept at the edges so core logic is testable without a network.

Rationale: price and spread numbers are only useful if they are provably correct.

### III. Surgical Changes
Every changed line MUST trace directly to the task at hand.
- Do not reformat, refactor or "improve" unrelated code.
- Remove only the dead code your own change created; mention other dead code instead of deleting it.

Rationale: small, focused diffs are reviewable and keep regressions traceable.

### IV. Exact Financial Math
Prices MUST be derived from raw on-chain values (e.g. Uniswap v3 `sqrtPriceX96`) using exact
integer or fixed-point arithmetic (`U256` / big integers).
- Token decimals MUST be applied explicitly from configuration or on-chain `decimals()`, never assumed.
- Floating point (`f64`) is allowed only at the display boundary, never in core calculation.
- Any rounding MUST be explicit and tested.

Rationale: silent float rounding or wrong decimals produce plausible-looking but wrong spreads.

### V. Chain-Agnostic by Configuration
All EVM chain access goes through `alloy`. Chains (RPC URL, chain ID), DEXes (factory / pool
addresses, fee tiers) and tokens (address and decimals per chain) MUST be configuration, not code.
- Adding a new EVM chain or token MUST NOT require code changes when it uses an already
  supported DEX type.

Rationale: the project is multichain by design; per-chain code paths do not scale.

### VI. Guarded Execution
Reading public data is the default; transactions are allowed only under these rules.
- Signing happens only in `watch` with `execution.mode = "live"`. Every other command and mode never signs.
- Exactly one wallet key, from env `WALLET_PRIVATE_KEY` (or the gitignored `.env`). Never in code, config,
  the repository, logs, messages, error text or files written by the program.
- Token approvals only to the router / bridge addresses pinned in config, for the exact amount of the step;
  never unlimited; left at 0 after a failed or abandoned step.
- Every swap carries `amountOutMinimum` and a deadline; every transaction is simulated before it is signed.
- Hard limits (max size per trade, daily loss) are enforced in code, and every transaction is reported to the
  operator.
- RPC URLs that embed API keys MUST come from environment variables, never committed files.
- Exchange API keys are optional, **read-only**, and come only from env (or the gitignored `.env`); the
  program calls only market-data and coin-info GET endpoints of an exchange, never an order, transfer or
  withdrawal endpoint. Keys, signatures and signed URLs never appear in logs, messages, errors or files.

Rationale: execution is the point of the research (specs/005), but a bug must not be able to drain the
wallet or grant lasting access to it.

## Technology & Tooling Constraints

- Language: Rust (stable toolchain), organized as a Cargo workspace.
- EVM access: `alloy`. Async runtime: `tokio`.
- Formatting: `cargo fmt` MUST produce no diff.
- Linting: `cargo clippy --all-targets -- -D warnings` MUST pass.
- New dependencies MUST be justified in the feature plan; prefer well-maintained, widely used crates.

## Development Workflow & Quality Gates

- Features follow Spec Kit: `/speckit-specify` → `/speckit-plan` → `/speckit-tasks` →
  `/speckit-implement`.
- Before a change is considered done: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`
  and `cargo test` all pass.
- Each completed task adds one line to `DEVLOG.md`.

## Governance

This constitution supersedes other practices for this project; `CLAUDE.md` provides runtime
guidance for agents and MUST stay consistent with it.
- Amendments are made via `/speckit-constitution`, recorded with a version bump and a DEVLOG entry.
- Versioning: MAJOR for removing or redefining a principle, MINOR for adding a principle or section
  or materially expanding guidance, PATCH for clarifications and wording.
- Every plan (`/speckit-plan`) MUST include a constitution check; any violation MUST be justified
  in the plan's complexity tracking or the design changed.

**Version**: 2.1.0 | **Ratified**: 2026-12-16 | **Last Amended**: 2026-12-26
