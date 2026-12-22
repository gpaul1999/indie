//! Pool valuation in USD and per-venue pool choice (research.md R6, data-model.md PoolCandidate/VenuePrice).

use alloy::primitives::{Address, U256, U512, ruint::UintTryFrom};

use super::config::ScanChain;
use crate::config::Token;
use crate::price::{USD_DECIMALS, UsdPrice, one_usd, sqrt_price_to_quote};

/// A pool read at the chain's pinned block (data-model.md PoolCandidate after reads).
#[derive(Debug, Clone)]
pub struct PoolState {
    pub venue: usize,
    pub asset: usize,
    pub asset_token: Token,
    pub quote: Token,
    pub fee: u32,
    pub address: Address,
    pub sqrt_price_x96: U256,
    pub bal_asset: U256,
    pub bal_quote: U256,
}

impl PoolState {
    pub fn asset_is_token0(&self) -> bool {
        self.asset_token.address < self.quote.address
    }
}

/// The chosen pool of one asset on one venue, with everything the report needs (data-model.md VenuePrice).
#[derive(Debug, Clone, PartialEq)]
pub struct VenuePrice {
    pub asset: usize,
    pub asset_label: String,
    pub venue: usize,
    pub chain_key: String,
    pub chain_name: String,
    pub dex: String,
    pub fee: u32,
    pub pair: String,
    pub pool: Address,
    pub price_usd: UsdPrice,
    pub tvl_usd: UsdPrice,
    pub block: u64,
    /// The pool's two tokens and the quote's USD price, to quote and value a swap (specs/004).
    pub asset_token: Token,
    pub quote_token: Token,
    pub quote_usd: UsdPrice,
}

/// A token for tests that only need a symbol and decimals.
#[cfg(test)]
pub(crate) fn test_token(symbol: &str, decimals: u8) -> Token {
    Token {
        symbol: symbol.into(),
        address: Address::ZERO,
        decimals,
    }
}

/// `PoolState.asset` of a wrapped-native/stable pool read only to price the wrapped native, because no
/// asset from the token lists holds it on that chain (custom `--token-list`). Never becomes a VenuePrice.
pub const NATIVE_ONLY: usize = usize::MAX;

pub const NO_QUOTE_PRICE: &str = "no quote price";
pub const ZERO_LIQUIDITY: &str = "zero liquidity";
pub const OVERFLOW: &str = "overflow";
pub const IMPLAUSIBLE_PRICE: &str = "implausible price";

/// No real token trades anywhere near this many USD per unit; a pool pricing above it has an extreme
/// tick with near-zero liquidity on one side, not a market price (seen e.g. on unused low-liquidity
/// fee tiers). Generous on purpose: it must never reject a real price.
const MAX_PLAUSIBLE_PRICE_USD: u64 = 1_000_000_000;

/// Asset price in quote units ×10^18; `None` for an uninitialized pool.
pub fn pool_price_in_quote(p: &PoolState) -> Option<U256> {
    sqrt_price_to_quote(
        p.sqrt_price_x96,
        p.asset_is_token0(),
        p.asset_token.decimals,
        p.quote.decimals,
    )
}

/// USD price of a quote token: stables are 1 USD, the wrapped native uses `native`.
pub fn quote_usd(quote: &Token, chain: &ScanChain, native: Option<UsdPrice>) -> Option<UsdPrice> {
    if chain.stables.iter().any(|s| s.address == quote.address) {
        Some(one_usd())
    } else if chain.wrapped_native.address == quote.address {
        native
    } else {
        None
    }
}

/// Wrapped-native USD price from the highest-TVL wrapped-native/stable pool among `pools`.
pub fn native_usd(pools: &[PoolState], chain: &ScanChain) -> Option<UsdPrice> {
    pools
        .iter()
        .filter(|p| {
            p.asset_token.address == chain.wrapped_native.address
                && chain.stables.iter().any(|s| s.address == p.quote.address)
        })
        .filter_map(|p| value_pool(p, Some(one_usd())).ok())
        .max_by_key(|&(_, tvl)| tvl)
        .map(|(price, _)| price)
}

/// `(price_usd, tvl_usd)` of a pool, or the reason it is dropped.
pub fn value_pool(
    p: &PoolState,
    quote_usd: Option<UsdPrice>,
) -> Result<(UsdPrice, UsdPrice), &'static str> {
    let quote_usd = quote_usd.ok_or(NO_QUOTE_PRICE)?;
    let in_quote = pool_price_in_quote(p).ok_or(ZERO_LIQUIDITY)?;
    let pow10 = |n: u8| U512::from(10u8).pow(U512::from(n));
    let price = U512::from(in_quote) * U512::from(quote_usd) / pow10(USD_DECIMALS);
    if price > U512::from(MAX_PLAUSIBLE_PRICE_USD) * pow10(USD_DECIMALS) {
        return Err(IMPLAUSIBLE_PRICE);
    }
    let tvl = U512::from(p.bal_asset) * price / pow10(p.asset_token.decimals)
        + U512::from(p.bal_quote) * U512::from(quote_usd) / pow10(p.quote.decimals);
    let price = UsdPrice::uint_try_from(price).map_err(|_| OVERFLOW)?;
    let tvl = UsdPrice::uint_try_from(tvl).map_err(|_| OVERFLOW)?;
    if tvl.is_zero() {
        return Err(ZERO_LIQUIDITY);
    }
    Ok((price, tvl))
}

/// Highest TVL; ties → lower fee tier, then lower pool address.
pub fn choose_venue_pool(candidates: &[VenuePrice]) -> Option<&VenuePrice> {
    candidates.iter().min_by(|a, b| {
        b.tvl_usd
            .cmp(&a.tvl_usd)
            .then(a.fee.cmp(&b.fee))
            .then(a.pool.cmp(&b.pool))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(n: u8) -> Address {
        Address::with_last_byte(n)
    }

    fn token(symbol: &str, n: u8, decimals: u8) -> Token {
        Token {
            symbol: symbol.into(),
            address: a(n),
            decimals,
        }
    }

    fn e(n: u8) -> U256 {
        U256::from(10u8).pow(U256::from(n))
    }

    fn usd(whole: u64) -> UsdPrice {
        U256::from(whole) * e(18)
    }

    /// sqrtPriceX96 for a whole-number `price` (quote per asset).
    fn sqrt_for(price: u64, asset: &Token, quote: &Token) -> U256 {
        let pow10 = |n: u8| U512::from(10u8).pow(U512::from(n));
        let q192 = U512::from(1u8) << 192;
        let p = U512::from(price);
        let (da, dq) = (asset.decimals, quote.decimals);
        let raw_x192: U512 = if asset.address < quote.address {
            p * pow10(dq) * q192 / pow10(da)
        } else {
            pow10(da) * q192 / (p * pow10(dq))
        };
        U256::from(raw_x192.root(2))
    }

    fn pool(
        asset: &Token,
        quote: &Token,
        price: u64,
        bal_asset: U256,
        bal_quote: U256,
    ) -> PoolState {
        PoolState {
            venue: 0,
            asset: 0,
            asset_token: asset.clone(),
            quote: quote.clone(),
            fee: 500,
            address: a(0x77),
            sqrt_price_x96: sqrt_for(price, asset, quote),
            bal_asset,
            bal_quote,
        }
    }

    fn assert_close(got: U256, expected: U256) {
        let diff = if got > expected {
            got - expected
        } else {
            expected - got
        };
        assert!(
            diff <= expected / U256::from(1_000_000_000u64),
            "got {got}, expected {expected}"
        );
    }

    fn chain() -> ScanChain {
        ScanChain {
            name: "Test".into(),
            chain_id: 1,
            rpc_url: String::new(),
            wrapped_native: token("WETH", 0x50, 18),
            stables: vec![token("USDC", 0x60, 6), token("USDT", 0x40, 18)],
            l1_fee: None,
            send_rpc_url: None,
            explorer: None,
        }
    }

    #[test]
    fn price_in_quote_uses_quote_decimals_both_orders() {
        let wbtc = token("WBTC", 0x10, 8);
        let weth = token("WETH", 0x50, 18);
        assert_close(
            pool_price_in_quote(&pool(&wbtc, &weth, 33, U256::ZERO, U256::ZERO)).unwrap(),
            usd(33),
        );
        let late = token("ZZZ", 0x90, 8);
        assert_close(
            pool_price_in_quote(&pool(&late, &weth, 33, U256::ZERO, U256::ZERO)).unwrap(),
            usd(33),
        );
        let mut uninit = pool(&wbtc, &weth, 33, U256::ZERO, U256::ZERO);
        uninit.sqrt_price_x96 = U256::ZERO;
        assert_eq!(pool_price_in_quote(&uninit), None);
    }

    #[test]
    fn quote_usd_for_stables_and_native() {
        let c = chain();
        assert_eq!(quote_usd(&c.stables[0], &c, None), Some(usd(1)));
        assert_eq!(
            quote_usd(&c.wrapped_native, &c, Some(usd(3000))),
            Some(usd(3000))
        );
        assert_eq!(quote_usd(&c.wrapped_native, &c, None), None);
        assert_eq!(
            quote_usd(&token("DAI", 0x33, 18), &c, Some(usd(3000))),
            None
        );
    }

    #[test]
    fn native_usd_takes_highest_tvl_native_stable_pool() {
        let c = chain();
        let weth = &c.wrapped_native;
        let small = pool(weth, &c.stables[0], 2900, e(18), U256::from(2900) * e(6));
        // 18-decimal stable (BNB-style) with much more liquidity
        let big = pool(
            weth,
            &c.stables[1],
            3000,
            U256::from(100) * e(18),
            U256::from(300_000) * e(18),
        );
        // not a native/stable pool: ignored even if huge
        let other = pool(&token("UNI", 0x20, 18), &c.stables[0], 7, e(30), e(30));
        assert_close(native_usd(&[small, big, other], &c).unwrap(), usd(3000));
        assert_eq!(native_usd(&[], &c), None);
    }

    #[test]
    fn value_pool_mixed_decimals() {
        // WBTC (8) quoted in WETH (18) at 33 WETH; WETH = 3,000 USD → 99,000 USD.
        let wbtc = token("WBTC", 0x10, 8);
        let weth = token("WETH", 0x50, 18);
        let p = pool(
            &wbtc,
            &weth,
            33,
            U256::from(2) * e(8),
            U256::from(10) * e(18),
        );
        let (price, tvl) = value_pool(&p, Some(usd(3000))).unwrap();
        assert_close(price, usd(99_000));
        // 2 × 99,000 + 10 × 3,000
        assert_close(tvl, usd(228_000));
        // USDC (6) quote at 1 USD
        let usdc = token("USDC", 0x60, 6);
        let p = pool(&wbtc, &usdc, 100_000, e(8), U256::from(50_000) * e(6));
        let (price, tvl) = value_pool(&p, Some(usd(1))).unwrap();
        assert_close(price, usd(100_000));
        assert_close(tvl, usd(150_000));
    }

    #[test]
    fn value_pool_drop_reasons() {
        let wbtc = token("WBTC", 0x10, 8);
        let weth = token("WETH", 0x50, 18);
        let p = pool(&wbtc, &weth, 33, e(8), e(18));
        assert_eq!(value_pool(&p, None), Err(NO_QUOTE_PRICE));
        let mut uninit = p.clone();
        uninit.sqrt_price_x96 = U256::ZERO;
        assert_eq!(value_pool(&uninit, Some(usd(3000))), Err(ZERO_LIQUIDITY));
        let empty = pool(&wbtc, &weth, 33, U256::ZERO, U256::ZERO);
        assert_eq!(value_pool(&empty, Some(usd(3000))), Err(ZERO_LIQUIDITY));
    }

    /// An extreme tick (e.g. a near-empty, unused fee tier) can price the asset at an absurd number
    /// of USD per unit; `value_pool` must drop it instead of reporting a garbage price and TVL.
    #[test]
    fn value_pool_rejects_implausible_price() {
        let link = token("LINK", 0x10, 18);
        let usdt = token("USDT", 0x40, 6);
        let p = pool(&link, &usdt, 10_000_000_000, e(18), e(6));
        assert_eq!(value_pool(&p, Some(usd(1))), Err(IMPLAUSIBLE_PRICE));
    }

    fn vp(fee: u32, pool: u8, tvl: u64) -> VenuePrice {
        VenuePrice {
            asset: 0,
            asset_label: "X".into(),
            venue: 0,
            chain_key: "ethereum".into(),
            chain_name: "Ethereum".into(),
            dex: "Uniswap v3".into(),
            fee,
            pair: "X/USDC".into(),
            pool: a(pool),
            price_usd: usd(1),
            tvl_usd: usd(tvl),
            block: 1,
            asset_token: test_token("X", 18),
            quote_token: test_token("USDC", 6),
            quote_usd: crate::price::one_usd(),
        }
    }

    #[test]
    fn choose_venue_pool_max_tvl_then_fee_then_address() {
        let c = [vp(500, 3, 10), vp(3000, 2, 50), vp(100, 1, 20)];
        assert_eq!(choose_venue_pool(&c).unwrap().fee, 3000);
        let c = [vp(3000, 1, 50), vp(500, 2, 50)];
        assert_eq!(choose_venue_pool(&c).unwrap().fee, 500);
        let c = [vp(500, 9, 50), vp(500, 4, 50)];
        assert_eq!(choose_venue_pool(&c).unwrap().pool, a(4));
        assert_eq!(choose_venue_pool(&[]), None);
    }
}
