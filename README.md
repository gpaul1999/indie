# indie — DEX price research tools (Rust)

One binary, `dex-spread`, in `crates/dex-spread/`. It reads on-chain state through public JSON-RPC
`eth_call`s. The only exception is `watch` with `execution.mode = "live"`: it trades from one wallet whose key
you provide (see [Automatic trading](#automatic-trading-watch-specs005)). Everything else never signs or sends
a transaction.

- `dex-spread` (no subcommand): price of a few configured assets on several DEXes and chains, with min/max/spread
  (feature 001, `specs/001-dex-price-spread/`).
- `dex-spread scan`: multichain spread scanner (feature 002, `specs/002-multichain-spread-scanner/`).

## Scanner

`scan` takes every token from the vendored token lists (Uniswap default list, PancakeSwap lists, and a
CoinGecko-derived cross-chain list, see `crates/dex-spread/data/tokenlists/SOURCES.md`). It groups the
same token across chains using the lists' `bridgeInfo`, then looks up its Uniswap v3 and PancakeSwap v3
pools against each chain's stablecoins and
wrapped native token on 7 EVM chains (Ethereum, Arbitrum, Base, BNB Chain, Optimism, Polygon, Avalanche).
For each pool it reads the price and both token balances at one pinned block per chain. It then reports
every pair of venues, cross-chain and same-chain, where the same token's USD price differs, with the
spread % and the TVL (USD) on both sides.

```bash
cargo run --release -p dex-spread -- scan
```

```bash
cargo run --release -p dex-spread -- scan --chains arbitrum,base --min-tvl-usd 1000000 --min-spread-bps 100 --top 50
```

```bash
cargo run --release -p dex-spread -- scan --config my-scan.toml --token-list my.tokenlist.json --out research/scans
```

| Option | Default | Meaning |
|---|---|---|
| `--config <PATH>` | built-in `crates/dex-spread/config/scan.toml` | chains, RPC URLs, quotes (stables + wrapped native), venues, settings |
| `--token-list <PATH>` (repeatable) | built-in snapshots | replace the token universe (Token Lists JSON) |
| `--chains <k1,k2>` | all | scan only these chain keys |
| `--min-tvl-usd <USD>` | 50000 | minimum pool TVL on **both** sides |
| `--min-spread-bps <BPS>` | 300 (3 %) | minimum spread |
| `--top <N>` | 30 | rows printed; the files always contain every row |
| `--out <DIR>` | `scans` | output folder |

Spreads above 50 % (`suspect_spread_bps`) are dropped, not reported. They are near-certainly a wrong
token mapping or a dust pool, not an opportunity.

**RPC endpoints**: the defaults are public publicnode.com endpoints. Override any chain with
`RPC_URL_<CHAIN KEY>`, for example `RPC_URL_ETHEREUM=https://…`. Keep URLs that contain API keys in
environment variables, never in the config file.

**Output**: progress lines go to stderr. Stdout gets the ranked table, then a per-chain coverage summary
(block, candidates, pools found/read, dropped pools by reason, skipped chains with the reason). Every
scan also writes `scans/scan-<UTC>.csv` (one row per deviation) and `scans/scan-<UTC>.json` (settings,
token lists, coverage, all venue prices, deviations). Existing files are never overwritten. Formats:
`specs/002-multichain-spread-scanner/contracts/output.md`.

**Exit codes**: 0 = scan finished (even if some chains were skipped); 1 = no chain could be scanned or
the files could not be written; 2 = invalid option or config. The error message names the entry.

**How prices are computed**: exact integer math (U256/U512) from `sqrtPriceX96`. A pool quoted in the
wrapped native token is converted to USD through that chain's deepest wrapped-native/stablecoin pool,
and stablecoins are taken as exactly 1 USD. Each venue's price for an asset comes from its highest-TVL
pool. TVL is the pool's token balances × USD prices. See `specs/002-multichain-spread-scanner/research.md`.

Contracts: [CLI](specs/002-multichain-spread-scanner/contracts/cli-scan.md) ·
[config](specs/002-multichain-spread-scanner/contracts/scan-config.md) ·
[output files](specs/002-multichain-spread-scanner/contracts/output.md).

## Watch job → Telegram

`dex-spread watch` runs the scanner in a loop, every `settings.watch_interval_secs` (default 600 = 10 min),
and sends a Telegram message **only for the deviations worth acting on**: one message per pair, the
deviation (asset, spread %, cross-/same-chain, and for both sides chain · DEX · fee, pair, price, TVL, pool
address and block) followed by its estimated profit. A pair is estimated as soon as both of its chains have
been read, without waiting for the whole scan. Every cycle sends every such pair again; there is no
deduplication. The thresholds are the scan's `min_spread_bps`, `min_tvl_usd` and `suspect_spread_bps`
(see above — spreads above it are dropped).

At the end of each cycle a **silent** line (no sound or vibration) shows the job is alive, since profitable
pairs are rare: "🔍 Vòng quét #12 xong · 7/7 chain · 85 cặp lệch giá · vòng sau ~10:30 UTC". If it stops
coming, the job is down or stuck. Estimates still running when the scan ends may arrive after it.

The estimate is the **profit of executing the deviation** (buy on the cheaper pool, bridge if the chains
differ, sell on the dearer pool), built from live quotes rather than the spot price; a pair whose estimate is
a loss, or failed (no quote, no gas price), is not sent at all. A profitable-looking estimate is checked first: the
**transfer probe** (a read-only `eth_call`, see Automatic trading) runs on both pools, and a LI.FI answer
"token … is invalid or in deny list" counts too. A taxed, honeypot or refused token gets one line instead,
"🚫 … bỏ qua, không giao dịch: …", and is never traded:

- **Swaps, slippage included**: each pool's own QuoterV2 (`quoteExactInputSingle`, the simulation DEX
  interfaces use for "you receive"), for every size in `settings.trade_sizes_usd` (default 10 → 1,000
  USD); the reply shows the most profitable size, the amounts in and out and the fill price vs the spot
  price. A size the pool cannot fill (quote hits the price limit) is skipped.
- **Gas**: the quoter's gas estimate + 65,000 for router/token transfers, at the chain's `eth_gasPrice`;
  on Base/Optimism (`l1_fee = "op_stack"`) and Arbitrum (`l1_fee = "arbitrum"`) plus the L1 data fee
  read from the chain's own oracle.
- **Bridge** (cross-chain only, and only when the trade is still profitable before it): a LI.FI quote for
  the exact amount bought (`li.quest`, cheapest route); the sell leg is quoted again with what arrives,
  and LI.FI's gas and not-already-deducted fees are subtracted. Optional `LIFI_API_KEY` raises its rate limit.

A cost that cannot be priced is never counted as zero: the message names it ("⚠ Chưa tính …") and marks the
result "chưa đủ chi phí". Quotes are taken at the latest block, a few seconds after the deviation's block. Details: `specs/004-execution-profit/`.

1. In Telegram, open **@BotFather** → `/newbot` → copy the token.
2. Send any message to your new bot, then open `https://api.telegram.org/bot<TOKEN>/getUpdates` in a browser
   and copy `message.chat.id`.
3. Run:

```bash
cp crates/dex-spread/config/scan.toml my-scan.toml   # edit thresholds / interval / chains here
```
```bash
cp .env.example .env   # fill in TELEGRAM_BOT_TOKEN and TELEGRAM_CHAT_ID; .env is gitignored
```
```bash
cargo run --release -p dex-spread -- watch --config my-scan.toml
```

`.env`, if present in the working directory, is loaded before the config; a variable already set in the
environment wins over `.env`.

- **Config changes without restart**: the `--config` file is re-read before every cycle. An invalid edit is
  logged and the last valid config is kept. Without `--config`, the built-in config is used, and changing it
  needs a rebuild. `watch` accepts only `--config` and `--token-list`. Thresholds, chains and interval are
  set in the file only, so a command-line value can never override a later edit.
- **Messages**: a start message confirms the setup. If no chain at all can be scanned in a cycle, a warning
  is sent. Messages go out ≥ 1.1 s apart; a Telegram 429 is waited out and retried. Telegram errors are
  logged and never stop the job. If a cycle produces more messages than fit before the next cycle
  (about 500 at 10 minutes), the unsent ones are dropped when the next cycle starts, since that cycle
  resends every pair still deviating. One notice says how many were dropped.
- **Secrets**: the bot token, chat id and any RPC URL with an API key come only from environment variables.
  They never appear in logs: RPC URLs in error messages are replaced by `<rpc_url>`.
- `TELEGRAM_API_URL` (optional) replaces `https://api.telegram.org`, e.g. for a self-hosted Bot API server or tests.
- `watch` writes no CSV/JSON files (use `scan` for those), except `out_dir/trades.jsonl` when it trades.
  Progress and one summary line per cycle go to stderr.
- **Keep it running**: on a Linux server, use the systemd unit in [`deploy/dex-spread-watch.service`](deploy/dex-spread-watch.service)
  (install steps at its top; it restarts on failure and after reboots). On a laptop, run it in `tmux`/`screen`;
  it stops while the laptop sleeps.

## Exchange prices and DEX↔CEX pairs (`watch`, specs/006)

`watch` also reads five centralized exchanges (Binance, OKX, Bybit, KuCoin, Gate), **observe only**: it never
places an order, deposits or withdraws there, and the automatic trading below never uses these estimates.

- **Matching**: a token matches an exchange coin only by its **contract address on a network** the exchange
  lists, never by ticker (tickers collide and get renamed, e.g. Binance's `1MBABYDOGE` = 10^6 BABYDOGE). Each
  exchange names networks its own way; `[cex.networks.<exchange>]` in scan.toml maps them to chain keys
  (built-in guesses otherwise). Names an exchange uses that are not mapped are logged once per refresh:
  "network names not in [cex.networks.kucoin] …". Add the ones that are our chains.
- **Keys**: KuCoin and Gate need none. Binance, OKX and Bybit publish contracts and withdrawal fees only to a
  signed call, so they are used only with a **read-only** API key in `.env` (`BINANCE_API_KEY`/`_SECRET`,
  `OKX_API_KEY`/`_SECRET`/`_PASSPHRASE`, `BYBIT_API_KEY`/`_SECRET`); `GATE_API_KEY`/`_SECRET` adds Gate's
  withdrawal fees. When creating the key on the exchange, enable **reading only**: no trading, no withdrawals.
  The program only calls market-data and coin-info GET endpoints; keys and signatures are never logged.
  After the first coin refresh, one message lists each exchange: "✓ KuCoin: N mạng token khớp" or why it is off.
- **What you see**:
  - every DEX pair message gets `🏦 Giá sàn: KuCoin … · Gate … USD` (mid of bid/ask);
  - a cross-chain pair also gets **"🏦 Qua sàn …"**: buy on the cheap DEX, deposit to the exchange on that chain,
    withdraw on the dear chain (withdrawal fee, deposit confirmations, deposit gas), sell on the dear DEX.
    A pair is sent if the LI.FI estimate or this route pays. LI.FI's "deny list" no longer blocks on its own;
    the transfer probe decides (a taxed token also loses on the deposit);
  - **DEX↔CEX pairs**: after each scan, per token and exchange, the deepest DEX pool is compared with the
    exchange's bid (DEX cheaper: buy on the DEX, deposit, sell on the exchange) or ask (exchange cheaper: buy
    there, withdraw, sell on the DEX), with the same `min_spread_bps` / `suspect_spread_bps`. Candidates are
    estimated with QuoterV2 on the DEX side and the exchange's order book (taker fee `taker_fee_bps`), and sent
    only when profitable or blocked by the probe. The cycle line counts them ("· N cặp DEX↔sàn").
- **Settings** (`[cex]`): `enabled` (`[]` = off), `min_volume_usd` (ignore thin exchange pairs),
  `taker_fee_bps`, `max_depth_calls` (order books per exchange per cycle), `refresh_secs` (coin data refresh).
  Withdrawal fees given as a minimum plus a rate are added (an upper bound). Not modelled: price moves during
  the transfer time.
- `CEX_API_URL` (tests only) replaces every exchange host.

## Automatic trading (`watch`, specs/005)

`watch` can execute the alerts whose estimate is **complete** (every cost priced, bridge quoted or not
needed) and nets at least `execution.min_profit_usd`: buy on the cheaper pool, bridge with LI.FI if the
chains differ, sell on the dearer pool, from one wallet. Off by default.

**Modes** (`[execution] mode` in the config, re-read every cycle):
- `off` (default): never trades.
- `dry_run`: reads balances, re-quotes, runs the transfer probe, then replies "🧪 Dry run: sẽ giao dịch …" with
  the planned transactions. Nothing is signed. Needs only the wallet's public address (`WALLET_ADDRESS`)
  to read its balances; the key is not needed.
- `live`: sends the transactions.

**Before the first transaction** of each trade, the bot:
1. reads the wallet: the cheaper pool's quote token, plus native coin above `gas_reserve_usd` if that token is
   the wrapped native (it wraps what is missing). A stable that is short is not converted, so the trade is
   skipped.
2. sizes the trade: min(best size of the estimate, capital, `max_trade_usd` = 1,000).
3. re-quotes both legs and the bridge at that size.
4. checks native gas on each chain.
5. runs a **transfer probe**: one `eth_call` flash-borrows the asset from each pool and sends it back. A
   transfer tax or a honeypot shows up here and the trade is skipped.

A failed check replies "⏭ Không giao dịch …" with the reason. The alert repeats every cycle, so this reply (and
the dry-run plan) is sent at most once per alert per `cooldown_secs`.

**Safety rules**, enforced in code (constitution principle VI):
- Approvals go only to the venue's `router` in config or the LI.FI Diamond (`execution.lifi_diamond`), for
  the exact amount, never unlimited. A leftover allowance is set back to 0 after the trade, and before the
  bot asks "Bán ngay / Giữ".
- Each swap goes through `multicall(deadline = now + 120 s, [exactInputSingle])` with `amountOutMinimum`.
  The buy gives up at most half of the profit above `min_profit_usd`. The sell's minimum is computed at sell
  time so the trade still keeps `min_profit_usd` after everything spent.
- Each transaction is simulated before it is signed. Ethereum transactions go to Flashbots Protect
  (`send_rpc_url`) against sandwiches.
- One trade at a time.
- After a failed or abandoned trade, the asset is skipped for `cooldown_secs`.
- Realized losses of `max_daily_loss_usd` within 24 h pause trading, with a ⛔ message right after the trade
  that reached it.

**Messages**: one reply to the alert per transaction (step, amounts, explorer link), and a final line with the
realized net (from balance changes, gas and bridge fees included) next to the estimate. Every live trade is
appended to `out_dir/trades.jsonl` (both venues with their prices, the spread, the estimate, every step with
its tx hash, the balance changes, the realized net and the outcome); on restart the daily-loss window and the
last `/resume` are rebuilt from it.

**When a later leg cannot pay** (price moved after the buy, bridge refunded/failed, a revert), the bot asks with
buttons **Bán ngay** / **Giữ**:
- No answer within `ask_timeout_secs` (300): it sells back where the token is, accepting at most
  `sell_back_slippage_bps` below a fresh quote. The timer starts when the question is queued, so keep it well
  above a few seconds.
- **Giữ**: the token is left to you.

A bridge that delivers another token than asked (LI.FI `PARTIAL`) is reported and left to you, since the bot
has no pool data for that token.

**When the bot cannot be sure what happened**, it stops and pauses trading (⛔ message listing what to check, then
`/resume`):
- A transaction gets no receipt within 5 minutes. It may still be mined later, and the next transaction could
  reuse its nonce, so nothing more is sent, not even an approval revoke.
- A bridge fails with no refund seen, runs past 2 hours, or delivers another token.
- The final balances cannot be read. The result is then never counted as 0.
- The service stopped in the middle of a live trade. `out_dir/open_trade.json`, written when a trade starts and
  removed when it ends cleanly, is found on the next start, which then starts paused. `/resume` removes it.

Refunds and arrivals are measured as balance changes since the trade started, so tokens the wallet already held
are never sold.

**Chat commands** (only from `TELEGRAM_CHAT_ID`):
- `/pause`, `/resume`: stop and restart trading. `/resume` also restarts the daily-loss count, and still does
  after a restart.
- `/status`: mode, paused or not, wallet address, 24 h loss, open trade, and the wallet's native coin, wrapped
  native and stablecoin balances on every chain.

**The wallet key** (`WALLET_PRIVATE_KEY`, plaintext in `.env` or the systemd env file) controls the wallet:
- Use a **dedicated wallet** holding only the trading capital and a little native coin on each chain for gas.
- Restrict the file: `chmod 600`, owned by root. systemd reads `EnvironmentFile=` as root before starting the
  service under its own unprivileged user.
- The key is read once and never logged, sent or written; `/status` shows only the address. Anyone with root on
  the server still controls the wallet.
- Start with `dry_run` for a day, then `live` with a small `max_trade_usd` (e.g. 20).

## Development

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

End-to-end tests of automatic trading on two local anvil chains with mock pools, routers, LI.FI and
Telegram: `crates/dex-spread/e2e/README.md`.
