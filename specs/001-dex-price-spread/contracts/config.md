# Contract: configuration file (TOML)

The built-in default is `crates/dex-spread/config/default.toml`; `--config` replaces it entirely.

```toml
[settings]
interval_secs = 5
timeout_secs = 3

[chains.arbitrum]
name = "Arbitrum"
chain_id = 42161
rpc_url = "https://arbitrum-one-rpc.publicnode.com"   # env RPC_URL_ARBITRUM overrides
quote = { symbol = "USDC", address = "0xaf88d065e77c8cC2239327C5EDb3A432268e5831", decimals = 6 }

[[venues]]
name = "Uniswap v3"
kind = "uniswap_v3"          # uniswap_v3 | pancake_v3
chain = "arbitrum"
factory = "0x1F98431c8aD98523631AE4a59f267346ea31F984"

[assets.ETH]
arbitrum = { symbol = "WETH", address = "0x82aF49447D8a07e3bd95BD0d56f35241523fBab1", decimals = 18 }
```

Validation errors (exit 2) name the path, e.g. `venues[2].chain: unknown chain "arbitrun"`,
`assets.BTC.base.address: invalid address`. Unknown keys are rejected.
Field rules: see [data-model.md](../data-model.md).
