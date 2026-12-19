//! On-chain reads: v3 pool discovery and slot0 price (research.md R3–R5).

use alloy::{
    primitives::{Address, U256, aliases::U24},
    providers::DynProvider,
    sol,
};
use anyhow::{Result, anyhow};
use futures::future::try_join_all;

use crate::config::{DexKind, Token, Venue};
use crate::price::{UsdPrice, sqrt_price_to_quote};

sol! {
    #[sol(rpc)]
    interface IV3Factory {
        function getPool(address tokenA, address tokenB, uint24 fee) external view returns (address pool);
    }

    #[sol(rpc)]
    interface IUniswapV3Pool {
        function slot0() external view returns (uint160 sqrtPriceX96, int24 tick, uint16 observationIndex, uint16 observationCardinality, uint16 observationCardinalityNext, uint8 feeProtocol, bool unlocked);
        function liquidity() external view returns (uint128);
    }

    #[sol(rpc)]
    interface IERC20 {
        function balanceOf(address account) external view returns (uint256);
    }

    // Same as Uniswap except feeProtocol is uint32.
    #[sol(rpc)]
    interface IPancakeV3Pool {
        function slot0() external view returns (uint160 sqrtPriceX96, int24 tick, uint16 observationIndex, uint16 observationCardinality, uint16 observationCardinalityNext, uint32 feeProtocol, bool unlocked);
    }
}

impl DexKind {
    pub fn fee_tiers(self) -> &'static [u32] {
        match self {
            DexKind::UniswapV3 => &[100, 500, 3000, 10000],
            DexKind::PancakeV3 => &[100, 500, 2500, 10000],
        }
    }
}

/// The pool chosen for one asset on one venue (data-model.md Pool).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pool {
    pub address: Address,
    pub fee: u32,
    pub asset_is_token0: bool,
}

/// Pick the pool with the most active liquidity; zero address / zero liquidity are skipped, ties keep the first.
pub fn choose_most_liquid(candidates: &[(Address, u32, u128)]) -> Option<(Address, u32)> {
    let mut best: Option<(Address, u32, u128)> = None;
    for &(address, fee, liquidity) in candidates {
        if address.is_zero() || liquidity == 0 {
            continue;
        }
        if best.is_none_or(|(_, _, l)| liquidity > l) {
            best = Some((address, fee, liquidity));
        }
    }
    best.map(|(address, fee, _)| (address, fee))
}

/// Find the most liquid `asset`/`quote` pool on `venue` across its fee tiers. `Ok(None)` = no usable pool.
pub async fn discover_pool(
    provider: &DynProvider,
    venue: &Venue,
    asset: &Token,
    quote: &Token,
) -> Result<Option<Pool>> {
    let factory = IV3Factory::new(venue.factory, provider);
    let candidates = try_join_all(venue.kind.fee_tiers().iter().map(|&fee| {
        let factory = &factory;
        async move {
            let pool = factory
                .getPool(asset.address, quote.address, U24::from(fee))
                .call()
                .await?;
            let liquidity = if pool.is_zero() {
                0
            } else {
                IUniswapV3Pool::new(pool, provider)
                    .liquidity()
                    .call()
                    .await?
            };
            Ok::<_, anyhow::Error>((pool, fee, liquidity))
        }
    }))
    .await?;
    Ok(choose_most_liquid(&candidates).map(|(address, fee)| Pool {
        address,
        fee,
        asset_is_token0: asset.address < quote.address,
    }))
}

/// Current USD price of the asset in `pool`.
pub async fn read_price(
    provider: &DynProvider,
    kind: DexKind,
    pool: &Pool,
    asset_decimals: u8,
    quote_decimals: u8,
) -> Result<UsdPrice> {
    let sqrt_price_x96 = match kind {
        DexKind::UniswapV3 => {
            IUniswapV3Pool::new(pool.address, provider)
                .slot0()
                .call()
                .await?
                .sqrtPriceX96
        }
        DexKind::PancakeV3 => {
            IPancakeV3Pool::new(pool.address, provider)
                .slot0()
                .call()
                .await?
                .sqrtPriceX96
        }
    };
    sqrt_price_to_quote(
        U256::from(sqrt_price_x96),
        pool.asset_is_token0,
        asset_decimals,
        quote_decimals,
    )
    .ok_or_else(|| anyhow!("pool not initialized"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(n: u8) -> Address {
        Address::with_last_byte(n)
    }

    #[test]
    fn picks_highest_liquidity() {
        let c = [
            (addr(1), 500, 10),
            (addr(2), 3000, 50),
            (addr(3), 10000, 20),
        ];
        assert_eq!(choose_most_liquid(&c), Some((addr(2), 3000)));
    }

    #[test]
    fn skips_missing_and_empty_pools() {
        let c = [
            (Address::ZERO, 100, 0),
            (addr(1), 500, 0),
            (addr(2), 3000, 7),
        ];
        assert_eq!(choose_most_liquid(&c), Some((addr(2), 3000)));
        assert_eq!(
            choose_most_liquid(&[(Address::ZERO, 100, 0), (addr(1), 500, 0)]),
            None
        );
    }

    #[test]
    fn ties_keep_first() {
        let c = [(addr(1), 500, 9), (addr(2), 3000, 9)];
        assert_eq!(choose_most_liquid(&c), Some((addr(1), 500)));
    }
}
