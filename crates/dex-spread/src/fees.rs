//! Execution costs for the `watch` profit estimate (specs/004): gas per swap at the chain's live gas
//! price plus the L2 data fee (research R3–R4), and LI.FI bridge quotes for the exact token and amount
//! (research R5). Read-only: `eth_call`s and an HTTP GET quote; nothing is signed or sent.

use alloy::consensus::{SignableTransaction, TxEip1559};
use alloy::primitives::{
    Address, Bytes, TxKind, U256, U512, address, aliases::U24, keccak256, ruint::UintTryFrom,
};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::sol_types::SolCall;
use anyhow::{Context, Result, anyhow, bail};

use crate::dex::{IGasPriceOracle, INodeInterface, IV3SwapRouter};
use crate::price::{USD_DECIMALS, UsdPrice};
use crate::scan::config::{L1Fee, ScanChain};

/// Gas a router swap costs on top of QuoterV2's `gasEstimate`: base transaction, router logic and the
/// input-token transfer, which the quoter never executes (research R4).
pub const SWAP_OVERHEAD_GAS: u64 = 65_000;

const OP_GAS_PRICE_ORACLE: Address = address!("0x420000000000000000000000000000000000000F");
const ARB_NODE_INTERFACE: Address = address!("0x00000000000000000000000000000000000000C8");

/// What one swap transaction costs on a chain besides its execution gas units, read once per scan cycle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GasContext {
    pub gas_price_wei: u128,
    /// L2 data fee of a typical swap transaction, in wei; zero on an L1.
    pub l1_fee_wei: U256,
}

/// USD cost of one swap: `(pool_gas + SWAP_OVERHEAD_GAS) × gas price + L2 data fee`, valued at
/// `native_usd` (USD ×10^18 per whole native coin of `native_decimals`). Rounded down; `None` on overflow.
pub fn swap_gas_usd(
    pool_gas: u64,
    ctx: &GasContext,
    native_usd: UsdPrice,
    native_decimals: u8,
) -> Option<UsdPrice> {
    let wei = U512::from(pool_gas.checked_add(SWAP_OVERHEAD_GAS)?) * U512::from(ctx.gas_price_wei)
        + U512::from(ctx.l1_fee_wei);
    let usd = wei * U512::from(native_usd) / U512::from(10u8).pow(U512::from(native_decimals));
    UsdPrice::uint_try_from(usd).ok()
}

/// A realistic `SwapRouter02.exactInputSingle` call (wrapped native → first stable) to price the L2 data
/// fee, which depends on the transaction's size, not on its values (research R3). Returns `(to, calldata)`.
pub fn sample_swap_call(chain: &ScanChain) -> (Address, Bytes) {
    // Arbitrary but incompressible addresses, like real ones; this transaction is never sent.
    let router = Address::from_slice(&keccak256(b"dex-spread sample router")[12..]);
    let recipient = Address::from_slice(&keccak256(b"dex-spread sample recipient")[12..]);
    let stable = chain.stables.first().map_or(Address::ZERO, |s| s.address);
    let call = IV3SwapRouter::exactInputSingleCall {
        params: IV3SwapRouter::ExactInputSingleParams {
            tokenIn: chain.wrapped_native.address,
            tokenOut: stable,
            fee: U24::from(500u32),
            recipient,
            amountIn: U256::from(1_234_567_890_123_456_789u128),
            amountOutMinimum: U256::from(4_567_891_234u64),
            sqrtPriceLimitX96: Default::default(),
        },
    };
    (router, call.abi_encode().into())
}

/// The unsigned EIP-1559 encoding OP-stack's `GasPriceOracle.getL1Fee` expects (research R3).
pub fn unsigned_tx(chain_id: u64, gas_price_wei: u128, to: Address, input: Bytes) -> Bytes {
    TxEip1559 {
        chain_id,
        nonce: 1_234,
        gas_limit: 250_000,
        max_fee_per_gas: gas_price_wei.saturating_mul(2),
        max_priority_fee_per_gas: gas_price_wei / 10,
        to: TxKind::Call(to),
        value: U256::ZERO,
        access_list: Default::default(),
        input,
    }
    .encoded_for_signing()
    .into()
}

/// Gas price and L2 data fee on `chain` now (`chain.l1_fee` picks the fee API).
pub async fn gas_context(chain: &ScanChain) -> Result<GasContext> {
    let url = chain.rpc_url.parse().context("invalid rpc_url")?;
    let provider = ProviderBuilder::new().connect_http(url).erased();
    let gas_price_wei = provider.get_gas_price().await.context("eth_gasPrice")?;
    let (to, data) = sample_swap_call(chain);
    let l1_fee_wei = match chain.l1_fee {
        None => U256::ZERO,
        Some(L1Fee::OpStack) => {
            let tx = unsigned_tx(chain.chain_id, gas_price_wei, to, data);
            IGasPriceOracle::new(OP_GAS_PRICE_ORACLE, &provider)
                .getL1Fee(tx)
                .call()
                .await
                .context("GasPriceOracle.getL1Fee")?
        }
        Some(L1Fee::Arbitrum) => {
            let r = INodeInterface::new(ARB_NODE_INTERFACE, &provider)
                .gasEstimateL1Component(to, false, data)
                .call()
                .await
                .context("NodeInterface.gasEstimateL1Component")?;
            U256::from(r.gasEstimateForL1) * r.baseFee
        }
    };
    Ok(GasContext {
        gas_price_wei,
        l1_fee_wei,
    })
}

/// LI.FI's public quote API (research R5).
pub const LIFI_API: &str = "https://li.quest/v1";
/// Multicall3's address: LI.FI needs a sender to build a quote; nothing is ever sent from it.
const QUOTE_FROM_ADDRESS: Address = address!("0xcA11bde05977b3631167028862bE2a173976CA11");

/// LI.FI client: base URL (`LIFI_API` or `LIFI_API_URL` for tests) and optional `LIFI_API_KEY`.
#[derive(Clone)]
pub struct Lifi {
    pub client: reqwest::Client,
    pub base_url: String,
    pub api_key: Option<String>,
}

/// Moving one token amount to another chain, as LI.FI quotes it.
#[derive(Debug, Clone, PartialEq)]
pub struct BridgeQuote {
    /// What arrives, destination token base units; fees with `included: true` are already deducted.
    pub to_amount: U256,
    /// Paid on top: bridge transaction gas plus fees with `included: false`, USD ×10^18.
    pub extra_usd: UsdPrice,
    pub tool: String,
    pub duration_secs: u64,
}

impl Lifi {
    /// Quote bridging `amount` of `from` (chain id, token) to `to`.
    pub async fn quote(
        &self,
        from: (u64, Address),
        to: (u64, Address),
        amount: U256,
    ) -> Result<BridgeQuote> {
        let url = format!(
            "{}/quote?fromChain={}&toChain={}&fromToken={}&toToken={}&fromAmount={amount}\
             &fromAddress={QUOTE_FROM_ADDRESS}&order=CHEAPEST",
            self.base_url.trim_end_matches('/'),
            from.0,
            to.0,
            from.1,
            to.1,
        );
        let mut request = self.client.get(&url);
        if let Some(key) = &self.api_key {
            request = request.header("x-lifi-api-key", key);
        }
        let response = request
            .send()
            .await
            .map_err(|e| anyhow!("li.quest: {}", e.without_url()))?;
        let status = response.status();
        let body: serde_json::Value = response
            .text()
            .await
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        if !status.is_success() {
            let message = body["message"].as_str().unwrap_or("no message");
            bail!("li.quest: HTTP {status}: {message}");
        }
        parse_bridge_quote(&body)
    }
}

/// Read a LI.FI `/quote` response (research R5). A cost without a parseable `amountUSD` is an error, so
/// an unknown cost is never counted as zero.
pub fn parse_bridge_quote(body: &serde_json::Value) -> Result<BridgeQuote> {
    let estimate = body
        .get("estimate")
        .ok_or_else(|| anyhow!("li.quest: no estimate in response"))?;
    let to_amount = estimate["toAmount"]
        .as_str()
        .and_then(|s| U256::from_str_radix(s, 10).ok())
        .ok_or_else(|| anyhow!("li.quest: bad estimate.toAmount"))?;
    let gas = estimate["gasCosts"].as_array().into_iter().flatten();
    let fees = estimate["feeCosts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["included"].as_bool() != Some(true));
    let mut extra_usd = UsdPrice::ZERO;
    for cost in gas.chain(fees) {
        extra_usd += cost["amountUSD"]
            .as_str()
            .and_then(parse_usd)
            .ok_or_else(|| anyhow!("li.quest: cost without amountUSD"))?;
    }
    let tool = body["toolDetails"]["name"]
        .as_str()
        .or(estimate["tool"].as_str())
        .unwrap_or("?")
        .to_string();
    let duration_secs = estimate["executionDuration"]
        .as_u64()
        .or_else(|| {
            estimate["executionDuration"]
                .as_f64()
                .map(|d| d.round() as u64)
        })
        .unwrap_or(0);
    Ok(BridgeQuote {
        to_amount,
        extra_usd,
        tool,
        duration_secs,
    })
}

/// Exact decimal USD string (`"12"`, `"0.105"`) → USD ×10^18; digits beyond 18 decimals are dropped.
pub fn parse_usd(text: &str) -> Option<UsdPrice> {
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(frac) {
        return None;
    }
    let scale = usize::from(USD_DECIMALS);
    let frac = format!("{:0<scale$}", &frac[..frac.len().min(scale)]);
    U256::from_str_radix(&format!("{whole}{frac}"), 10).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::config::ScanConfig;
    use crate::test_http::{client, mock};

    fn usd(whole: u64) -> UsdPrice {
        U256::from(whole) * U256::from(10u8).pow(U256::from(18u8))
    }

    #[test]
    fn parse_usd_is_exact() {
        assert_eq!(parse_usd("12"), Some(usd(12)));
        assert_eq!(
            parse_usd("0.105"),
            Some(U256::from(105_000_000_000_000_000u64))
        );
        assert_eq!(
            parse_usd("1.0000000000000000019"),
            Some(usd(1) + U256::from(1u8))
        );
        assert_eq!(parse_usd("0"), Some(U256::ZERO));
        for bad in ["", ".5", "-1", "1e5", "1.2.3", "abc", "1. 5"] {
            assert_eq!(parse_usd(bad), None, "{bad}");
        }
    }

    fn lifi_body() -> serde_json::Value {
        serde_json::json!({
            "tool": "across",
            "toolDetails": { "name": "Across" },
            "estimate": {
                "tool": "across",
                "fromAmount": "1000000000000000000000",
                "toAmount": "998000000000000000000",
                "toAmountMin": "993010000000000000000",
                "executionDuration": 62,
                "feeCosts": [
                    { "name": "LP fee", "amountUSD": "0.20", "included": true },
                    { "name": "Relayer fee", "amountUSD": "0.105", "included": false }
                ],
                "gasCosts": [
                    { "type": "SEND", "amountUSD": "0.5" },
                    { "type": "APPROVE", "amountUSD": "0.0123456789" }
                ]
            }
        })
    }

    #[test]
    fn bridge_quote_counts_gas_and_only_non_included_fees() {
        let q = parse_bridge_quote(&lifi_body()).unwrap();
        assert_eq!(q.to_amount, U256::from(998u64) * usd(1));
        // 0.105 + 0.5 + 0.0123456789; the included 0.20 is already out of toAmount.
        assert_eq!(q.extra_usd, parse_usd("0.6173456789").unwrap());
        assert_eq!(q.tool, "Across");
        assert_eq!(q.duration_secs, 62);
    }

    #[test]
    fn bridge_quote_errors_instead_of_guessing() {
        assert!(parse_bridge_quote(&serde_json::json!({})).is_err());
        let mut b = lifi_body();
        b["estimate"]["toAmount"] = "12.5".into();
        assert!(parse_bridge_quote(&b).is_err());
        let mut b = lifi_body();
        b["estimate"]["gasCosts"][0]
            .as_object_mut()
            .unwrap()
            .remove("amountUSD");
        assert!(parse_bridge_quote(&b).is_err());
    }

    #[test]
    fn swap_gas_adds_overhead_and_l2_fee() {
        // (115,000 + 65,000) gas × 50 gwei = 0.009 ETH, + 0.001 ETH L2 fee = 0.01 ETH × 3,000 USD = 30 USD.
        let ctx = GasContext {
            gas_price_wei: 50_000_000_000,
            l1_fee_wei: U256::from(1_000_000_000_000_000u64),
        };
        assert_eq!(swap_gas_usd(115_000, &ctx, usd(3_000), 18), Some(usd(30)));
        let l1 = GasContext {
            l1_fee_wei: U256::ZERO,
            ..ctx
        };
        assert_eq!(swap_gas_usd(115_000, &l1, usd(3_000), 18), Some(usd(27)));
        assert_eq!(swap_gas_usd(u64::MAX, &l1, usd(3_000), 18), None);
    }

    #[test]
    fn sample_swap_is_a_full_size_router_call() {
        let config = ScanConfig::default_config();
        let base = &config.chains["base"];
        let (to, data) = sample_swap_call(base);
        assert_eq!(data.len(), 4 + 7 * 32);
        let tx = unsigned_tx(base.chain_id, 10_000_000, to, data);
        assert_eq!(tx[0], 0x02, "EIP-1559 type byte");
        assert!((260..320).contains(&tx.len()), "{}", tx.len());
    }

    fn lifi(base: String, key: Option<&str>) -> Lifi {
        Lifi {
            client: client(),
            base_url: base,
            api_key: key.map(String::from),
        }
    }

    #[tokio::test]
    async fn lifi_quote_sends_exact_query_and_optional_key() {
        let body = lifi_body().to_string();
        let body: &'static str = Box::leak(body.into_boxed_str());
        let (base, server) = mock(vec![(200, body), (200, body)]).await;
        let (from, to) = (
            (8453, Address::with_last_byte(1)),
            (1, Address::with_last_byte(2)),
        );
        let q = lifi(base.clone(), Some("KEY123"))
            .quote(from, to, U256::from(5u8))
            .await
            .unwrap();
        assert_eq!(q.tool, "Across");
        lifi(base, None)
            .quote(from, to, U256::from(5u8))
            .await
            .unwrap();
        let reqs = server.await.unwrap();
        let first = reqs[0].lines().next().unwrap();
        for part in [
            "GET /quote?fromChain=8453&toChain=1",
            &format!("fromToken={}", Address::with_last_byte(1)),
            &format!("toToken={}", Address::with_last_byte(2)),
            "fromAmount=5&",
            "order=CHEAPEST",
        ] {
            assert!(first.contains(part), "{first} lacks {part}");
        }
        assert!(reqs[0].to_lowercase().contains("x-lifi-api-key: key123"));
        assert!(!reqs[1].to_lowercase().contains("x-lifi-api-key"));
    }

    #[tokio::test]
    async fn lifi_errors_carry_the_message_not_the_key() {
        let (base, _server) = mock(vec![(
            404,
            r#"{"message":"No available quotes for the requested transfer","code":1002}"#,
        )])
        .await;
        let err = lifi(base, Some("KEY123"))
            .quote((1, Address::ZERO), (10, Address::ZERO), U256::from(1u8))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("404") && err.contains("No available quotes"),
            "{err}"
        );
        assert!(!err.contains("KEY123"));
        let err = lifi("http://127.0.0.1:9".into(), Some("KEY123"))
            .quote((1, Address::ZERO), (10, Address::ZERO), U256::from(1u8))
            .await
            .unwrap_err();
        assert!(!format!("{err:#}").contains("KEY123"));
    }
}
