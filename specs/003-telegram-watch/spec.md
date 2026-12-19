# Feature 003: Telegram watch job

**Status**: implemented · **Builds on**: 002-multichain-spread-scanner · **Date**: 2026-12-19

## Goal
Run the 002 scanner continuously, every 10 minutes, and push every price deviation to the researcher's
Telegram as soon as it is known, so nobody has to watch the service.

## Decisions (from the user, 2026-12-19)
| Question | Answer |
|---|---|
| Repeat alerts for a pair still deviating next cycle? | **Yes — resend every cycle** (no deduplication) |
| Alert thresholds | **Same as the scan** (`min_spread_bps`, `min_tvl_usd`, suspect rows included), editable in the config file without code changes |
| How the job runs | **`dex-spread watch`**: long-running loop (systemd/Docker restart it) |
| Message grouping | **One message per deviation pair, sent as soon as that pair is known** — not after the whole scan |

## Requirements
- **FR-301**: `dex-spread watch [--config PATH] [--token-list PATH]...` repeats the scan every `settings.watch_interval_secs`
  (default 600, ≥ 60), measured start-to-start; a cycle longer than the interval starts the next one immediately.
- **FR-302**: Each chain is still read at one pinned block (002 FR-011). A deviation is sent as soon as both of its
  chains are done: same-chain pairs right after that chain, cross-chain pairs when the second chain finishes.
  Within one such batch, messages go out highest spread first.
- **FR-303**: One Telegram message per deviation: asset, spread %, cross-/same-chain, suspect flag, and for each side
  chain · DEX · fee, pair, price USD, TVL USD, pool address, block.
- **FR-304**: The config file is re-read at the start of every cycle (`--config`), so threshold/interval/chain changes
  apply without restart; an invalid edit is logged and the last valid config is kept. At startup an invalid config
  exits 2.
- **FR-305**: Credentials only from environment: `TELEGRAM_BOT_TOKEN`, `TELEGRAM_CHAT_ID`; missing → exit 2. The token
  never appears in logs (request errors are logged without URL). Optional `TELEGRAM_API_URL` replaces the Bot API
  base URL (self-hosted server, tests).
- **FR-306**: Telegram failures never stop the job: HTTP 429 waits `retry_after` and retries (up to 3 attempts), other
  errors are logged to stderr. Messages are paced ≥ 1.1 s apart (Telegram per-chat limit). Deviation messages
  still queued when the next cycle starts are dropped (that cycle resends them) and one notice reports the count,
  so the backlog cannot grow across cycles.
- **FR-307**: A startup message confirms the job is running (chains, interval, thresholds); a cycle in which no chain
  could be scanned sends a warning message.
- **FR-308**: `dex-spread scan` and `dex-spread` without a subcommand (001) behave as before. `watch` writes no CSV/JSON files.

Read-only (Constitution VI) is unchanged: Telegram is an outbound HTTPS notification, no keys/signing/transactions.

## Tasks
- [X] T301 Test + add `ScanSettings.watch_interval_secs` (default 600, validate ≥ 60) in `src/scan/config.rs`, `config/scan.toml`
- [X] T302 Test + implement `deviation::new_deviations(done, new, settings)` in `src/scan/deviation.rs`
- [X] T303 `scan::run(config, lists, on_new)` streams new deviations per finished chain (FuturesUnordered) in `src/scan/mod.rs`
- [X] T304 Test + implement `notify::format_deviation` and `notify::Telegram` (pacing, 429, no token in errors) in `src/notify.rs`
- [X] T305 `watch` subcommand in `src/main.rs`: env credentials, startup message, loop with per-cycle config reload, channel to a sender task
- [X] T306 README section, `deploy/dex-spread-watch.service`, CLAUDE.md, DEVLOG
- [X] T307 Gates (`fmt --check`, `clippy -D warnings`, `test`) + offline end-to-end (anvil + mock Telegram server)
- [X] T310 Code-review fixes (2026-12-19): redact RPC URL also on the read-retry log line (`fetch.rs`) and in 001
  `--once` reasons; `watch` takes only `--config`/`--token-list` (CLI values no longer shadow file edits on
  reload); stale-cycle messages dropped with a notice (`notify::run_sender`); unused tokio `signal` feature removed
- [X] T309 Redact RPC URLs (API keys) from chain error reasons — they now reach journald logs (`redact_url`, `src/scan/mod.rs`)
- [X] T311 Minor review fixes (2026-12-19): shared helpers `format::first_line`, `spread::{spread_bp100, bps_to_bp100}`,
  `price::one_usd`, `config::rpc_env_var` replace duplicated code; startup message lists suspect threshold and
  interval in giây when not whole minutes (`notify::format_startup`); `coverage.read_retried` in terminal + JSON;
  wrapped-native/stable pools discovered even when no token list holds the wrapped native (`NATIVE_ONLY`);
  `sqrt_price_to_usd` → `sqrt_price_to_quote`; named consts for HTTP timeout and default `retry_after`; plan.md
- [ ] T308 Live run with a real bot on the user's machine (pending user)

## Validation log
| Date | Scenario | Result |
|---|---|---|
| 2026-12-19 | 2 anvil chains (ids 1, 8453) with mock pools + local mock Bot API (`TELEGRAM_API_URL`), `watch --config` with interval 60 s, `--chains ethereum,base`, 3 cycles | start message, then 3 deviation messages (3.03 %, 2.00 %, 1.01 %, highest first, 1.1 s apart); cycle 2 after editing `min_spread_bps = 250` sent only the 3.03 % pair; invalid edit (`= 0`) before cycle 3 logged "config reload failed, keeping the previous config" and cycle 3 used 250; cycles exactly 60 s apart; token absent from stderr |
| 2026-12-19 | Both RPCs on closed ports | start message + "không quét được chain nào" warning, job continues |
| 2026-12-19 | Missing `TELEGRAM_*` env / `--chains solana` | exit 2 with message |
| 2026-12-19 | `RPC_URL_POLYGON=http://127.0.0.1:9/?apikey=SECRET … scan` | reason shows `<rpc_url>`, `SECRET` absent from stderr and JSON |
| 2026-12-19 | After review fixes: `--once` with `RPC_URL_ETHEREUM=…?apikey=SECRET` on a closed port; `watch --config` (2-chain file) on anvil + mock Bot API with `apikey=SECRET` in the Ethereum URL | `--once` rows show `<rpc_url>`; watch sent start + 3 deviations (3.03 %, 2.00 %, 1.01 %); `SECRET` absent from all output; `watch --min-spread-bps` rejected by the CLI |
| 2026-12-19 | After minor fixes (T311): anvil chains + token list with UNI only (no WETH) via `scan --token-list`; `watch --config` on anvil + mock Bot API, `apikey=SECRET` in the Ethereum URL | scan: UNI/WETH pools priced through the WETH/USDC pool discovered as native-only, the same 3 deviations, WETH not reported, `read_retried: false` in JSON; watch start message lists the suspect threshold (`mỗi 1 phút … suspect > 50.00%`), 3 deviations 1.1 s apart; `SECRET` and the token absent from output |
