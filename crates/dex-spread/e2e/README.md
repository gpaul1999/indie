# End-to-end tests of automatic trading (specs/005)

`watch` runs against two local anvil chains (Ethereum = chain 1 on :8545, Base = 8453 on :8546) seeded with
mock tokens, v3 pools, quoters, routers and the LI.FI bridge, and against mock LI.FI (:9101) and Telegram
(:9102) servers. Nothing leaves the machine. The wallet is anvil's public test account #0, never a real key.

Needs: anvil and cast ([Foundry](https://getfoundry.sh)), solc ≥ 0.8.20, python3, and a debug build
(`cargo build`).

```bash
crates/dex-spread/e2e/build.sh
```

```bash
crates/dex-spread/e2e/run.sh same same none none live
```

`run.sh <name> <config> <scenario> <press> <mode>` writes everything to `e2e/runs/<name>/` and ends with
`ALL PASS` or the failed checks: realized net recomputed from the journal's balance changes, journal balances
equal to the chain, every allowance back to 0, one message per transaction (each a reply to the alert), no
key, bot token or RPC secret in any output.

| Argument | Values |
|---|---|
| config | `same` (UNI Ethereum Uniswap → PancakeSwap), `cross` (UNI Base → Ethereum through the mock bridge) |
| scenario | `none`; `trap` (the sell pool's price drops right after the buy); `tax` (1 % transfer tax); `honeypot` (selling blocked); `preheld` (the wallet holds 50 UNI on Base before the trade) |
| press | the answer to "Bán ngay / Giữ": `none` (time out → sell back), `sell`, `hold` |
| mode | `dry_run`, `live` |

Environment: `ANVIL`, `CAST`, `SOLC` (binaries, default from `PATH`); `LIFI_MODE=fail_norefund` (the bridge
fails and nothing comes back) or `stall` (the source chain stops mining after the bridge quote, so the next
transaction gets no receipt; about 6 minutes); `CMD=/status` (a chat command after the trade);
`WALLET_ENV=WALLET_ADDRESS=0x…` (watch-only wallet); `WAIT` (seconds to wait for the trade, default 240).

`run_restart.sh <name>` kills `watch` while the bridge is pending and starts it again: it must start paused
with the checklist and not trade.

The runs used to validate 005 are listed in `specs/005-trade-execution/spec.md` (validation log).
