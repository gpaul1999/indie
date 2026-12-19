# Contract: scan configuration (TOML)

```toml
[settings]
min_tvl_usd = 50000
min_spread_bps = 100
suspect_spread_bps = 5000
top = 30
out_dir = "scans"
batch_size = 300
request_timeout_secs = 20

[chains.polygon]
name = "Polygon"
chain_id = 137
rpc_url = "https://polygon-bor-rpc.publicnode.com"
wrapped_native = { symbol = "WPOL", address = "0x0d500B1d8E8eF31E21C99d1Db9A6444d3ADf1270", decimals = 18 }
stables = [
  { symbol = "USDC", address = "0x3c499c542cEF5E3811e1192ce70d8cC03d5c3359", decimals = 6 },
  { symbol = "USDT", address = "0xc2132D05D31c914a87C6611C10748AEb04B58e8F", decimals = 6 },
]

[[venues]]
name = "Uniswap v3"
kind = "uniswap_v3"
chain = "polygon"
factory = "0x1F98431c8aD98523631AE4a59f267346ea31F984"
```
Unknown keys are rejected. Field rules: [data-model.md](../data-model.md) (ScanSettings, ScanChain, ScanVenue).
Errors name the path, e.g. `chains.polygon.stables[1].address: invalid address`.
