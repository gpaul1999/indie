# Token list snapshots

Embedded in the binary for reproducible scans (specs/002-multichain-spread-scanner/research.md R1).
Refresh by downloading newer versions from the same sources and updating this table.

| File | Source | Version | sha256 |
|---|---|---|---|
| `pancakeswap-arbitrum-default.json` | GitHub `pancakeswap/token-list` @ `2630b51` (`lists/pancakeswap-arbitrum-default.json`) | 0.0.38 | `07ceffd9beda7317…` |
| `pancakeswap-base-default.json` | GitHub `pancakeswap/token-list` @ `2630b51` (`lists/pancakeswap-base-default.json`) | 0.0.17 | `a21a8501915de1ae…` |
| `pancakeswap-eth-default.json` | GitHub `pancakeswap/token-list` @ `2630b51` (`lists/pancakeswap-eth-default.json`) | 1.0.63 | `79eeb46fbe3d6f19…` |
| `pancakeswap-extended.json` | GitHub `pancakeswap/token-list` @ `2630b51` (`lists/pancakeswap-extended.json`) | 2.16.245 | `a53df1241f87bb7e…` |
| `uniswap-default.tokenlist.json` | npm `@uniswap/default-token-list` 23.0.0 (`build/uniswap-default.tokenlist.json`) | 23.0.0 | `46bde08dab2a3721…` |
| `coingecko-merged.json` | Built by `merge_coingecko.py` from CoinGecko's 7 per-chain token lists (`tokens.coingecko.com/<platform>/all.json`) plus `api.coingecko.com/api/v3/coins/list?include_platform=true` (2026-12-20). One entry per chain for every CoinGecko coin with a verified contract on ≥ 2 of the project's chains; `extensions.bridgeInfo` cross-references the others, keyed by CoinGecko's coin id (not symbol), so unrelated tokens that merely share a symbol never merge into one asset. decimals come from each chain's own list, not guessed. | ad hoc (CoinGecko coin list, 2026-12-20) | `13423e0966b3aceb…` |
