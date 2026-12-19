//! sqrtPriceX96 → USD price with exact integer math (research.md R3, Constitution IV).

use alloy::primitives::{U256, U512, ruint::UintTryFrom};

/// USD amount scaled by 10^18.
pub type UsdPrice = U256;

pub const USD_DECIMALS: u8 = 18;

/// 1 USD as `UsdPrice` (10^18).
pub fn one_usd() -> UsdPrice {
    U256::from(10u8).pow(U256::from(USD_DECIMALS))
}

/// Price of 1 asset unit in quote units ×10^18 from a v3 pool's `sqrtPriceX96` (USD when the quote is a stable).
/// `None` when `sqrt_price_x96` is zero (uninitialized pool).
pub fn sqrt_price_to_quote(
    sqrt_price_x96: U256,
    asset_is_token0: bool,
    asset_decimals: u8,
    quote_decimals: u8,
) -> Option<UsdPrice> {
    if sqrt_price_x96.is_zero() {
        return None;
    }
    let pow10 = |n: u8| U512::from(10u8).pow(U512::from(n));
    let sqrt = U512::from(sqrt_price_x96);
    // sqrt < 2^160 ⇒ sqrt² < 2^320; times 10^(36+18) still fits in 512 bits.
    let raw_x192 = sqrt * sqrt; // token1_raw / token0_raw × 2^192
    let q192 = U512::from(1u8) << 192;
    let numerator_scale = pow10(asset_decimals) * pow10(USD_DECIMALS);
    let price = if asset_is_token0 {
        raw_x192 * numerator_scale / (q192 * pow10(quote_decimals))
    } else {
        q192 * numerator_scale / (raw_x192 * pow10(quote_decimals))
    };
    UsdPrice::uint_try_from(price).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pow10(n: u8) -> U512 {
        U512::from(10u8).pow(U512::from(n))
    }

    /// Build a sqrtPriceX96 for a human `price` (quote per asset) — the inverse of the function under test.
    fn sqrt_x96_for(price: u64, asset_is_token0: bool, da: u8, dq: u8) -> U256 {
        let q192 = U512::from(1u8) << 192;
        let p = U512::from(price);
        // raw price = token1_raw / token0_raw
        let raw_x192: U512 = if asset_is_token0 {
            p * pow10(dq) * q192 / pow10(da)
        } else {
            pow10(da) * q192 / (p * pow10(dq))
        };
        U256::from(raw_x192.root(2))
    }

    fn assert_close(price: u64, asset_is_token0: bool, da: u8, dq: u8) {
        let sqrt = sqrt_x96_for(price, asset_is_token0, da, dq);
        let got = sqrt_price_to_quote(sqrt, asset_is_token0, da, dq).unwrap();
        let expected = U256::from(price) * U256::from(10u8).pow(U256::from(USD_DECIMALS));
        let diff = if got > expected {
            got - expected
        } else {
            expected - got
        };
        // The test vector itself is rounded by the integer square root; allow 1 part per billion.
        assert!(
            diff <= expected / U256::from(1_000_000_000u64),
            "price {price}: got {got}, expected {expected}"
        );
    }

    #[test]
    fn weth_usdc_asset_token0() {
        assert_close(3000, true, 18, 6);
    }

    #[test]
    fn weth_usdc_asset_token1() {
        assert_close(3000, false, 18, 6);
    }

    #[test]
    fn wbtc_usdc_8_and_6_decimals() {
        assert_close(100_000, true, 8, 6);
        assert_close(100_000, false, 8, 6);
    }

    #[test]
    fn btcb_usdt_18_and_18_decimals() {
        assert_close(100_000, true, 18, 18);
        assert_close(100_000, false, 18, 18);
    }

    #[test]
    fn exact_one_to_one() {
        // sqrtPriceX96 = 2^96 means raw price 1; equal decimals → exactly 1 USD.
        let one = sqrt_price_to_quote(U256::from(1u8) << 96, true, 6, 6).unwrap();
        assert_eq!(one, U256::from(10u8).pow(U256::from(18u8)));
    }

    #[test]
    fn zero_sqrt_price_is_none() {
        assert_eq!(sqrt_price_to_quote(U256::ZERO, false, 18, 6), None);
    }

    #[test]
    fn one_usd_is_ten_to_the_eighteen() {
        assert_eq!(one_usd(), U256::from(1_000_000_000_000_000_000u64));
    }
}
