# Implementation Plan: Telegram watch

**Spec**: [spec.md](./spec.md) | **Date**: 2026-12-19

## Summary

`dex-spread watch` loops the 002 scan every `settings.watch_interval_secs`. `scan::run` takes a callback that
receives each chain's new deviations as soon as that chain finishes (`deviation::new_deviations`). The callback
formats one message per deviation (`notify::format_deviation`) and puts it on an unbounded channel. One sender
task (`notify::run_sender`) sends the messages to the Telegram Bot API ≥ 1.1 s apart and drops messages of a
cycle that a newer cycle has replaced. The config file is re-read before every cycle.

## Technical Context

**New dependency**: `reqwest` 0.13, `default-features = false`, feature `rustls`. It is the same version alloy
already pulls in, so it adds no new crates to the build. It is used only for the outbound `sendMessage` call;
a hand-written HTTP/TLS client would be more code and less safe.

**Configuration**: interval and thresholds in the scan config file (`watch_interval_secs`, `min_spread_bps`,
`min_tvl_usd`, `suspect_spread_bps`). Credentials only from the env vars `TELEGRAM_BOT_TOKEN` and
`TELEGRAM_CHAT_ID`. `TELEGRAM_API_URL` overrides `https://api.telegram.org` for tests or a self-hosted Bot API.

**Testing**: message format, startup message, 429 retry, error text without the token, and stale-cycle
dropping are unit tests (a local mock HTTP server). The loop was checked end-to-end on anvil + a mock Bot API
(spec.md validation log).

## Constitution Check

| Principle | How |
|---|---|
| I. Simplicity First | one subcommand, one module `notify.rs`; no queue, database or dedup (the user chose resend every cycle) |
| II. Test-First | pure formatting and sender logic tested first; network only at `Telegram::send` |
| III. Surgical Changes | `scan::run` gained a callback; `scan` and `--once` output unchanged (FR-308) |
| IV. Exact Financial Math | messages reuse the 002 formatters on `U256` values |
| V. Chain-Agnostic by Config | thresholds, chains and interval come from the config file, re-read every cycle |
| VI. Read-Only | Telegram is an outbound notification only; no keys, signing or transactions. Secrets come from env and are kept out of logs (token never in URLs of logged errors, RPC URLs redacted) |

No violations.
