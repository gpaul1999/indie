//! Execution-cost estimates attached to a deviation alert: on-chain gas for the swap(s), and for
//! a cross-chain deviation, a bridge-fee quote. Best-effort only — a failed lookup just means
//! that part of the follow-up message is omitted; it never drops the price alert itself. The
//! bridge quote is a live network call (LI.FI, read-only, no API key); validated manually against
//! the real API, not by unit tests — same convention as `scan::fetch`.

use alloy::primitives::{Address, U256, U512, ruint::UintTryFrom};
use alloy::providers::{Provider, ProviderBuilder};
use anyhow::{Context, Result, anyhow};

use crate::price::UsdPrice;
use crate::scan::config::ScanChain;
use crate::scan::deviation::DeviationKind;

/// Gas units for one DEX swap transaction (Uniswap-v3-style "exact input" swap). A round-trip
/// arbitrage needs two: buy on the cheaper venue, sell on the pricier one. A generous
/// middle-of-the-road estimate — this is a cost *estimate* for a Telegram alert, not the exact
/// on-chain math the price/spread calculations use.
pub const SWAP_GAS_UNITS: u64 = 180_000;

/// Reference amount (USD) a bridge fee is quoted for; some bridges charge a percentage, so the
/// fee shown scales with this, not with the deviation's own TVL or an actual trade size.
pub const BRIDGE_REFERENCE_USD: u64 = 1_000;

/// One chain's USDC, for a bridge quote.
#[derive(Debug, Clone, Copy)]
pub struct BridgeToken {
    pub chain_id: u64,
    pub usdc: Address,
    pub decimals: u8,
}

/// `chain`'s USDC stable, if it lists one named exactly "USDC" — the token a bridge quote moves.
pub fn usdc_of(chain: &ScanChain) -> Option<BridgeToken> {
    chain
        .stables
        .iter()
        .find(|t| t.symbol == "USDC")
        .map(|t| BridgeToken {
            chain_id: chain.chain_id,
            usdc: t.address,
            decimals: t.decimals,
        })
}

/// USD cost of `SWAP_GAS_UNITS` gas at `gas_price_wei`, using `native_usd` (USD per whole native
/// coin, ×10^18 — `valuation::native_usd`'s unit). `None` on overflow (never happens in practice).
fn gas_cost_usd(gas_price_wei: u128, native_usd: UsdPrice) -> Option<UsdPrice> {
    let pow10 = |n: u32| U512::from(10u8).pow(U512::from(n));
    let cost_wei = U512::from(gas_price_wei) * U512::from(SWAP_GAS_UNITS);
    let usd = cost_wei * U512::from(native_usd) / pow10(18);
    UsdPrice::uint_try_from(usd).ok()
}

/// `swap_gas_cost_usd`, or `None` if either input is missing or the lookup fails.
async fn gas_or_none(rpc: Option<&str>, native: Option<UsdPrice>) -> Option<UsdPrice> {
    match (rpc, native) {
        (Some(rpc), Some(native)) => swap_gas_cost_usd(rpc, native).await.ok(),
        _ => None,
    }
}

/// Current gas price on `rpc_url`, converted to the USD cost of one swap.
pub async fn swap_gas_cost_usd(rpc_url: &str, native_usd: UsdPrice) -> Result<UsdPrice> {
    let url = rpc_url.parse().context("invalid rpc_url")?;
    let provider = ProviderBuilder::new().connect_http(url).erased();
    let gas_price = provider.get_gas_price().await.context("eth_gasPrice")?;
    gas_cost_usd(gas_price, native_usd).ok_or_else(|| anyhow!("overflow"))
}

/// Bridge fee (protocol fee + relayer/gas fee on the source chain) to move `BRIDGE_REFERENCE_USD`
/// of USDC from `from` to `to`, via LI.FI's public quote API (li.quest, no API key needed). Sums
/// `estimate.feeCosts` and `estimate.gasCosts`' `amountUSD` for the cheapest route LI.FI finds.
/// Those are LI.FI's own USD estimates (decimal strings from a third-party quote, already an
/// approximation) — parsed as `f64` is appropriate here, unlike the exact integer price math.
pub async fn bridge_fee_usd(
    client: &reqwest::Client,
    from: &BridgeToken,
    to: &BridgeToken,
) -> Result<UsdPrice> {
    // Multicall3's address — never sends a transaction, only lets LI.FI simulate a quote.
    let quote_address: Address = "0xcA11bde05977b3631167028862bE2a173976CA11"
        .parse()
        .expect("valid address literal");
    let amount = 10u128.pow(u32::from(from.decimals)) * u128::from(BRIDGE_REFERENCE_USD);
    let url = format!(
        "https://li.quest/v1/quote?fromChain={}&toChain={}&fromToken={}&toToken={}&\
         fromAddress={quote_address}&fromAmount={amount}&order=CHEAPEST",
        from.chain_id, to.chain_id, from.usdc, to.usdc,
    );
    let resp = client
        .get(&url)
        .send()
        .await
        .context("li.quest")?
        .error_for_status()
        .context("li.quest")?;
    let body: serde_json::Value = resp.json().await.context("li.quest: bad json")?;
    let estimate = body
        .get("estimate")
        .ok_or_else(|| anyhow!("li.quest: no estimate in response"))?;
    let mut total_usd = 0.0f64;
    for key in ["feeCosts", "gasCosts"] {
        for item in estimate
            .get(key)
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            if let Some(usd) = item
                .get("amountUSD")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<f64>().ok())
            {
                total_usd += usd;
            }
        }
    }
    let cents = (total_usd * 100.0).round().clamp(0.0, u64::MAX as f64) as u64;
    Ok(UsdPrice::from(cents) * U256::from(10u8).pow(U256::from(16u8)))
}

/// Best-effort cost to actually execute a deviation: gas for both legs, and — cross-chain only —
/// a bridge quote. A missing input (`None`) or a failed lookup simply leaves that field `None`.
#[derive(Debug, Default)]
pub struct ExecutionCost {
    pub low_gas_usd: Option<UsdPrice>,
    pub high_gas_usd: Option<UsdPrice>,
    pub bridge_usd: Option<UsdPrice>,
}

#[allow(clippy::too_many_arguments)]
pub async fn estimate(
    client: &reqwest::Client,
    kind: DeviationKind,
    low_rpc: Option<&str>,
    low_native: Option<UsdPrice>,
    low_usdc: Option<BridgeToken>,
    high_rpc: Option<&str>,
    high_native: Option<UsdPrice>,
    high_usdc: Option<BridgeToken>,
) -> ExecutionCost {
    let (low_gas_usd, high_gas_usd) = tokio::join!(
        gas_or_none(low_rpc, low_native),
        gas_or_none(high_rpc, high_native)
    );
    let bridge_usd = if kind == DeviationKind::CrossChain {
        match (low_usdc, high_usdc) {
            (Some(from), Some(to)) => bridge_fee_usd(client, &from, &to).await.ok(),
            _ => None,
        }
    } else {
        None
    };
    ExecutionCost {
        low_gas_usd,
        high_gas_usd,
        bridge_usd,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usd(whole: u64) -> UsdPrice {
        U256::from(whole) * U256::from(10u8).pow(U256::from(18u8))
    }

    #[test]
    fn gas_cost_converts_wei_to_usd_via_native_price() {
        // 180,000 gas × 50 gwei = 0.009 ETH; at $3,000/ETH that's $27.
        let gas_price_wei = 50_000_000_000u128; // 50 gwei
        let cost = gas_cost_usd(gas_price_wei, usd(3_000)).unwrap();
        assert_eq!(cost, usd(27));
    }

    #[test]
    fn gas_cost_is_none_on_overflow() {
        assert_eq!(gas_cost_usd(u128::MAX, UsdPrice::MAX), None);
    }
}
