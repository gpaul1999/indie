//! Execution costs for the `watch` profit estimate (specs/004): gas per swap at the chain's live gas
//! price plus the L2 data fee (research R3–R4), and LI.FI bridge quotes for the exact token and amount
//! (research R5); for specs/005 execution, LI.FI quotes with a ready transaction and transfer status.
//! Nothing here signs or sends: `wallet.rs` does.

use alloy::consensus::{SignableTransaction, TxEip1559};
use alloy::primitives::{
    Address, Bytes, TxHash, TxKind, U256, U512, address, aliases::U24, keccak256,
    ruint::UintTryFrom,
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
    tx_gas_usd(
        pool_gas.checked_add(SWAP_OVERHEAD_GAS)?,
        ctx,
        native_usd,
        native_decimals,
    )
}

/// USD cost of one transaction of `gas` units: `gas × gas price + L2 data fee`, rounded down.
pub fn tx_gas_usd(
    gas: u64,
    ctx: &GasContext,
    native_usd: UsdPrice,
    native_decimals: u8,
) -> Option<UsdPrice> {
    let wei = U512::from(gas) * U512::from(ctx.gas_price_wei) + U512::from(ctx.l1_fee_wei);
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
        let body = self
            .get(&format!(
                "/quote?fromChain={}&toChain={}&fromToken={}&toToken={}&fromAmount={amount}\
                 &fromAddress={QUOTE_FROM_ADDRESS}&order=CHEAPEST",
                from.0, to.0, from.1, to.1,
            ))
            .await?;
        parse_bridge_quote(&body)
    }

    /// Quote with a ready transaction for `wallet` (sender and receiver), at most `slippage_bps` below
    /// `toAmount` (specs/005 FR-506). The transaction is checked against the LI.FI Diamond.
    pub async fn quote_tx(
        &self,
        from: (u64, Address),
        to: (u64, Address),
        amount: U256,
        wallet: Address,
        slippage_bps: u32,
        diamond: Address,
    ) -> Result<BridgeTx> {
        let body = self
            .get(&format!(
                "/quote?fromChain={}&toChain={}&fromToken={}&toToken={}&fromAmount={amount}\
                 &fromAddress={wallet}&toAddress={wallet}&slippage={}&order=CHEAPEST",
                from.0,
                to.0,
                from.1,
                to.1,
                slippage_param(slippage_bps),
            ))
            .await?;
        parse_bridge_tx(&body, from.0, diamond)
    }

    /// Where the bridge transfer `tx_hash` (sent on `from_chain`) stands.
    pub async fn status(
        &self,
        tx_hash: TxHash,
        from_chain: u64,
        to_chain: u64,
    ) -> Result<BridgeStatus> {
        let body = self
            .get(&format!(
                "/status?txHash={tx_hash}&fromChain={from_chain}&toChain={to_chain}"
            ))
            .await?;
        Ok(parse_status(&body))
    }

    /// GET `path_query` from the API as JSON; errors name the status and LI.FI's message, never the key.
    async fn get(&self, path_query: &str) -> Result<serde_json::Value> {
        let url = format!("{}{path_query}", self.base_url.trim_end_matches('/'));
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
        Ok(body)
    }
}

/// LI.FI's contract on every supported chain (specs/005 research R2); the only bridge spender allowed.
pub const LIFI_DIAMOND: Address = address!("0x1231DEB6f5749EF6cE6943a275A1D3E7486F4EaE");

/// A bridge quote with the transaction that executes it.
#[derive(Debug, Clone, PartialEq)]
pub struct BridgeTx {
    pub quote: BridgeQuote,
    pub to: Address,
    pub data: Bytes,
    /// Native coin sent with the transaction (bridge fees paid in native), wei.
    pub value: U256,
}

/// Read and check a `/quote` response with `transactionRequest`: the transaction and the token approval must
/// both target the LI.FI Diamond, on `chain_id`.
/// `diamond`: the LI.FI Diamond pinned in config; the transaction and approval must target it.
pub fn parse_bridge_tx(
    body: &serde_json::Value,
    chain_id: u64,
    diamond: Address,
) -> Result<BridgeTx> {
    let quote = parse_bridge_quote(body)?;
    let tx = body
        .get("transactionRequest")
        .ok_or_else(|| anyhow!("li.quest: no transactionRequest"))?;
    let address_at = |v: &serde_json::Value, what: &str| {
        v.as_str()
            .and_then(|a| a.parse::<Address>().ok())
            .ok_or_else(|| anyhow!("li.quest: bad {what}"))
    };
    let to = address_at(&tx["to"], "transactionRequest.to")?;
    if to != diamond {
        bail!("li.quest: transaction target {to} is not the LI.FI Diamond");
    }
    let approval = address_at(&body["estimate"]["approvalAddress"], "approvalAddress")?;
    if approval != diamond {
        bail!("li.quest: approval address {approval} is not the LI.FI Diamond");
    }
    if tx["chainId"].as_u64() != Some(chain_id) {
        bail!(
            "li.quest: transaction is for chain {}, not {chain_id}",
            tx["chainId"]
        );
    }
    let data = tx["data"]
        .as_str()
        .and_then(|d| d.parse::<Bytes>().ok())
        .ok_or_else(|| anyhow!("li.quest: bad transactionRequest.data"))?;
    let value = match tx["value"].as_str() {
        None => U256::ZERO,
        Some(v) => v
            .parse::<U256>()
            .map_err(|_| anyhow!("li.quest: bad transactionRequest.value"))?,
    };
    Ok(BridgeTx {
        quote,
        to,
        data,
        value,
    })
}

/// A bridge transfer's state per LI.FI `/status` (research R2).
#[derive(Debug, Clone, PartialEq)]
pub enum BridgeStatus {
    /// Not found yet, or in progress.
    Pending,
    /// Delivered: `amount` of `token` on the destination chain.
    Done {
        amount: U256,
        token: Address,
    },
    /// Delivered, but another token than requested (bridge low on liquidity).
    Partial {
        amount: U256,
        token: Address,
    },
    /// Not delivered; the funds were returned on the source chain.
    Refunded,
    Failed(String),
}

pub fn parse_status(body: &serde_json::Value) -> BridgeStatus {
    let received = || {
        let amount = body["receiving"]["amount"]
            .as_str()
            .and_then(|a| U256::from_str_radix(a, 10).ok())?;
        let token = body["receiving"]["token"]["address"]
            .as_str()
            .and_then(|t| t.parse::<Address>().ok())?;
        Some((amount, token))
    };
    match (body["status"].as_str(), body["substatus"].as_str()) {
        (Some("DONE"), Some("REFUNDED")) => BridgeStatus::Refunded,
        (Some("DONE"), sub) => match received() {
            Some((amount, token)) if sub == Some("PARTIAL") => {
                BridgeStatus::Partial { amount, token }
            }
            Some((amount, token)) => BridgeStatus::Done { amount, token },
            None => BridgeStatus::Pending,
        },
        (Some("FAILED"), _) => BridgeStatus::Failed(
            body["substatusMessage"]
                .as_str()
                .unwrap_or("bridge failed")
                .to_string(),
        ),
        _ => BridgeStatus::Pending,
    }
}

/// Basis points as the decimal fraction LI.FI's `slippage` parameter takes (50 → `0.0050`).
pub fn slippage_param(bps: u32) -> String {
    format!("{}.{:04}", bps / 10_000, bps % 10_000)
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
        // An approval (60,000 gas) on the same chain: 0.003 ETH + 0.001 ETH L2 fee = 12 USD.
        assert_eq!(tx_gas_usd(60_000, &ctx, usd(3_000), 18), Some(usd(12)));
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

    fn tx_body() -> serde_json::Value {
        let mut b = lifi_body();
        b["estimate"]["approvalAddress"] = LIFI_DIAMOND.to_string().into();
        b["transactionRequest"] = serde_json::json!({
            "to": LIFI_DIAMOND.to_string(),
            "data": "0xdeadbeef",
            "value": "0x0de0b6b3a7640000",
            "chainId": 8453,
            "gasLimit": "0x061a80"
        });
        b
    }

    #[test]
    fn bridge_tx_is_read_and_pinned_to_the_diamond() {
        let t = parse_bridge_tx(&tx_body(), 8453, LIFI_DIAMOND).unwrap();
        // The Diamond comes from config: any other address is refused.
        assert!(parse_bridge_tx(&tx_body(), 8453, Address::with_last_byte(7)).is_err());
        assert_eq!(t.to, LIFI_DIAMOND);
        assert_eq!(t.data, Bytes::from(vec![0xde, 0xad, 0xbe, 0xef]));
        assert_eq!(t.value, U256::from(10u64).pow(U256::from(18u8)));
        assert_eq!(t.quote.to_amount, U256::from(998u64) * usd(1));
        let wrong = |path: &[&str], v: serde_json::Value| {
            let mut b = tx_body();
            let mut x = &mut b;
            for k in &path[..path.len() - 1] {
                x = &mut x[*k];
            }
            x[path[path.len() - 1]] = v;
            parse_bridge_tx(&b, 8453, LIFI_DIAMOND)
                .unwrap_err()
                .to_string()
        };
        let other = Address::with_last_byte(7).to_string();
        assert!(
            wrong(&["transactionRequest", "to"], other.clone().into())
                .contains("not the LI.FI Diamond")
        );
        assert!(wrong(&["estimate", "approvalAddress"], other.into()).contains("approval"));
        assert!(wrong(&["transactionRequest", "chainId"], 1.into()).contains("chain"));
        assert!(wrong(&["transactionRequest", "data"], "zz".into()).contains("data"));
        assert!(
            parse_bridge_tx(&lifi_body(), 8453, LIFI_DIAMOND).is_err(),
            "no transactionRequest"
        );
    }

    #[test]
    fn bridge_status_is_classified() {
        let token = Address::with_last_byte(9);
        let done = |sub: &str| {
            serde_json::json!({
                "status": "DONE", "substatus": sub,
                "receiving": { "amount": "12345", "token": { "address": token.to_string() } }
            })
        };
        assert_eq!(
            parse_status(&done("COMPLETED")),
            BridgeStatus::Done {
                amount: U256::from(12_345u64),
                token
            }
        );
        assert_eq!(
            parse_status(&done("PARTIAL")),
            BridgeStatus::Partial {
                amount: U256::from(12_345u64),
                token
            }
        );
        assert_eq!(parse_status(&done("REFUNDED")), BridgeStatus::Refunded);
        for pending in ["NOT_FOUND", "INVALID", "PENDING"] {
            assert_eq!(
                parse_status(&serde_json::json!({ "status": pending })),
                BridgeStatus::Pending
            );
        }
        assert_eq!(
            parse_status(
                &serde_json::json!({ "status": "FAILED", "substatusMessage": "slippage" })
            ),
            BridgeStatus::Failed("slippage".into())
        );
        // DONE without a readable amount is not trusted as delivered.
        assert_eq!(
            parse_status(&serde_json::json!({ "status": "DONE", "substatus": "COMPLETED" })),
            BridgeStatus::Pending
        );
    }

    #[test]
    fn slippage_is_a_decimal_fraction() {
        assert_eq!(slippage_param(50), "0.0050");
        assert_eq!(slippage_param(1), "0.0001");
        assert_eq!(slippage_param(10_000), "1.0000");
    }

    #[tokio::test]
    async fn lifi_tx_quote_and_status_queries() {
        let body: &'static str = Box::leak(tx_body().to_string().into_boxed_str());
        let status = r#"{"status":"PENDING"}"#;
        let (base, server) = mock(vec![(200, body), (200, status)]).await;
        let l = lifi(base, None);
        let wallet = Address::with_last_byte(0xaa);
        let t = l
            .quote_tx(
                (8453, Address::with_last_byte(1)),
                (1, Address::with_last_byte(2)),
                U256::from(5u8),
                wallet,
                40,
                LIFI_DIAMOND,
            )
            .await
            .unwrap();
        assert_eq!(t.to, LIFI_DIAMOND);
        let hash = alloy::primitives::TxHash::with_last_byte(3);
        assert_eq!(
            l.status(hash, 8453, 1).await.unwrap(),
            BridgeStatus::Pending
        );
        let reqs = server.await.unwrap();
        let first = reqs[0].lines().next().unwrap();
        for part in [
            &format!("fromAddress={wallet}"),
            &format!("toAddress={wallet}"),
            "slippage=0.0040",
            "fromAmount=5&",
        ] {
            assert!(first.contains(part), "{first} lacks {part}");
        }
        let second = reqs[1].lines().next().unwrap();
        assert!(
            second.starts_with(&format!(
                "GET /status?txHash={hash}&fromChain=8453&toChain=1"
            )),
            "{second}"
        );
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
