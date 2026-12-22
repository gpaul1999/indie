//! RPC side of a chain scan: pool discovery and pinned-block reads through Multicall3
//! (research.md R4–R5). Read-only `eth_call`s only. Validated by quickstart.md, not unit tests.

use std::collections::BTreeMap;
use std::time::Duration;

use alloy::{
    primitives::{Address, Bytes, U256, aliases::U24},
    providers::{CallItem, DynProvider, Provider},
    sol_types::SolCall,
};
use anyhow::{Result, anyhow};
use futures::{StreamExt, TryStreamExt, stream};

use super::config::{ScanChain, ScanSettings};
use super::tokens::Asset;
use super::valuation::{NATIVE_ONLY, PoolState};
use crate::config::{DexKind, Token, Venue};
use crate::dex::{IERC20, IPancakeV3Pool, IUniswapV3Pool, IV3Factory};

/// Multicall chunks in flight per chain.
const IN_FLIGHT: usize = 4;

pub const CALL_FAILED: &str = "call failed";

/// What one chain's RPC phase produced (feeds data-model.md Coverage).
pub struct ChainFetch {
    pub block: u64,
    pub tokens: usize,
    pub candidates: usize,
    pub pools_found: usize,
    pub pools: Vec<PoolState>,
    pub dropped: BTreeMap<String, usize>,
    /// The pinned read failed once and was repeated at a fresh block.
    pub read_retried: bool,
}

struct Found {
    venue: usize,
    kind: DexKind,
    asset: usize,
    asset_token: Token,
    quote: Token,
    fee: u32,
    address: Address,
}

/// Discover every asset × venue × quote × fee-tier pool on `chain`, then read them at one pinned block.
pub async fn fetch_chain(
    provider: &DynProvider,
    chain: &ScanChain,
    venues: &[(usize, &Venue)],
    assets: &[Asset],
    settings: &ScanSettings,
    progress: impl Fn(String),
) -> Result<ChainFetch> {
    let quotes: Vec<&Token> = chain
        .stables
        .iter()
        .chain(std::iter::once(&chain.wrapped_native))
        .collect();

    // Discovery at `latest`.
    let listed: Vec<(usize, &Token)> = assets
        .iter()
        .filter_map(|a| a.members.get(&chain.chain_id).map(|t| (a.id, t)))
        .collect();
    let tokens = listed.len();
    // Without a listed wrapped native nothing would price the native quote; discover its stable pools.
    let native_only = (!listed
        .iter()
        .any(|(_, t)| t.address == chain.wrapped_native.address))
    .then_some((NATIVE_ONLY, &chain.wrapped_native));
    let mut candidates = Vec::new();
    for (asset, token) in listed.into_iter().chain(native_only) {
        for &(venue_idx, venue) in venues {
            for quote in quotes.iter().filter(|q| q.address != token.address) {
                for &fee in venue.kind.fee_tiers() {
                    candidates.push(Found {
                        venue: venue_idx,
                        kind: venue.kind,
                        asset,
                        asset_token: token.clone(),
                        quote: (*quote).clone(),
                        fee,
                        address: venue.factory, // replaced by the pool address below
                    });
                }
            }
        }
    }
    let calls = candidates
        .iter()
        .map(|c| {
            let input = IV3Factory::getPoolCall {
                tokenA: c.asset_token.address,
                tokenB: c.quote.address,
                fee: U24::from(c.fee),
            };
            (c.address, Bytes::from(input.abi_encode()))
        })
        .collect();
    // Unpinned: a factory's pool address for a pair never changes once set, and pinning it would
    // risk "archive access" rejections from free RPCs on a chain fast enough (e.g. Arbitrum) that a
    // large candidate list takes a while to get through in batches.
    let pools = multicall::<IV3Factory::getPoolCall>(provider, calls, None, settings).await?;
    let candidate_count = candidates.len();
    let found: Vec<Found> = candidates
        .into_iter()
        .zip(pools)
        .filter_map(|(mut c, pool)| {
            let pool = pool.filter(|p| !p.is_zero())?;
            c.address = pool;
            Some(c)
        })
        .collect();
    progress(format!(
        "{} candidates → {} pools",
        group(candidate_count),
        group(found.len())
    ));

    // Pinned reads; one retry at a fresh block (e.g. state pruned on a non-archive node).
    let mut block = provider.get_block_number().await?;
    let mut read_retried = false;
    let read = match read_pools(provider, &found, block, settings).await {
        Ok(read) => read,
        Err(first) => {
            read_retried = true;
            block = provider.get_block_number().await?;
            progress(format!(
                "read failed ({}); retrying at block {}",
                super::redact_url(&first.to_string(), &chain.rpc_url),
                group(block as usize)
            ));
            read_pools(provider, &found, block, settings).await?
        }
    };
    progress(format!("read at block {}", group(block as usize)));

    let mut dropped = BTreeMap::new();
    let mut states = Vec::with_capacity(found.len());
    for (f, r) in found.iter().zip(read) {
        match r {
            Some((sqrt_price_x96, bal_asset, bal_quote)) => states.push(PoolState {
                venue: f.venue,
                asset: f.asset,
                asset_token: f.asset_token.clone(),
                quote: f.quote.clone(),
                fee: f.fee,
                address: f.address,
                sqrt_price_x96,
                bal_asset,
                bal_quote,
            }),
            None => *dropped.entry(CALL_FAILED.to_string()).or_default() += 1,
        }
    }
    Ok(ChainFetch {
        block,
        tokens,
        candidates: candidate_count,
        pools_found: found.len(),
        pools: states,
        dropped,
        read_retried,
    })
}

/// `slot0` (kind-specific) and both token balances of every pool at `block`; `None` if any call failed.
async fn read_pools(
    provider: &DynProvider,
    found: &[Found],
    block: u64,
    settings: &ScanSettings,
) -> Result<Vec<Option<(U256, U256, U256)>>> {
    let (uni, pancake): (Vec<usize>, Vec<usize>) =
        (0..found.len()).partition(|&i| found[i].kind == DexKind::UniswapV3);
    let slot0 = |idx: &[usize], input: Bytes| -> Vec<(Address, Bytes)> {
        idx.iter()
            .map(|&i| (found[i].address, input.clone()))
            .collect()
    };
    let uni_calls = slot0(&uni, IUniswapV3Pool::slot0Call {}.abi_encode().into());
    let pancake_calls = slot0(&pancake, IPancakeV3Pool::slot0Call {}.abi_encode().into());
    let balance_calls = found
        .iter()
        .flat_map(|f| {
            let input = Bytes::from(IERC20::balanceOfCall { account: f.address }.abi_encode());
            [
                (f.asset_token.address, input.clone()),
                (f.quote.address, input),
            ]
        })
        .collect();

    let (uni_res, pancake_res, balances) = futures::try_join!(
        multicall::<IUniswapV3Pool::slot0Call>(provider, uni_calls, Some(block), settings),
        multicall::<IPancakeV3Pool::slot0Call>(provider, pancake_calls, Some(block), settings),
        multicall::<IERC20::balanceOfCall>(provider, balance_calls, Some(block), settings),
    )?;

    let mut sqrt: Vec<Option<U256>> = vec![None; found.len()];
    for (i, r) in uni.iter().zip(uni_res) {
        sqrt[*i] = r.map(|s| U256::from(s.sqrtPriceX96));
    }
    for (i, r) in pancake.iter().zip(pancake_res) {
        sqrt[*i] = r.map(|s| U256::from(s.sqrtPriceX96));
    }
    Ok(sqrt
        .into_iter()
        .zip(balances.chunks(2))
        .map(|(s, b)| Some((s?, b[0]?, b[1]?)))
        .collect())
}

/// Run `calls` through Multicall3 `aggregate3` at `block` (or the provider's own "latest" when
/// `None`), `batch_size` calls per request, at most `IN_FLIGHT` requests at a time, each request
/// waiting `request_gap_ms` before it starts (so each of the `IN_FLIGHT` slots pauses between
/// requests; the first `IN_FLIGHT` still start together), each bounded by the timeout and retried
/// once after 1 s. Per-call failures (revert, undecodable return) come back as `None`; a request that
/// fails twice fails the whole call.
pub(crate) async fn multicall<D: SolCall + 'static>(
    provider: &DynProvider,
    calls: Vec<(Address, Bytes)>,
    block: Option<u64>,
    settings: &ScanSettings,
) -> Result<Vec<Option<D::Return>>> {
    let timeout = Duration::from_secs(settings.request_timeout_secs);
    let gap = Duration::from_millis(settings.request_gap_ms);
    // Owned chunks: a closure over borrowed slices is not `Send` for every lifetime, which breaks
    // callers inside `tokio::spawn`.
    let chunks: Vec<Vec<(Address, Bytes)>> = calls
        .chunks(settings.batch_size.max(1))
        .map(<[_]>::to_vec)
        .collect();
    let results: Vec<Vec<Option<D::Return>>> = stream::iter(chunks)
        .map(|chunk| async move {
            // A scan has the whole watch_interval_secs to finish; spacing batches out, not just
            // capping concurrency, keeps free public RPCs from seeing a request burst.
            tokio::time::sleep(gap).await;
            let mut last = anyhow!("no attempt");
            for attempt in 0..2 {
                if attempt > 0 {
                    // Back off once; public endpoints rate-limit bursts.
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                let mut builder =
                    provider
                        .multicall()
                        .dynamic::<D>()
                        .extend_calls(chunk.iter().map(|(target, input)| {
                            CallItem::<D>::new(*target, input.clone()).with_failure_allowed()
                        }));
                if let Some(block) = block {
                    builder = builder.block(block.into());
                }
                match tokio::time::timeout(timeout, builder.aggregate3()).await {
                    Ok(Ok(out)) => return Ok(out.into_iter().map(Result::ok).collect()),
                    Ok(Err(e)) => last = e.into(),
                    Err(_) => last = anyhow!("timeout after {}s", timeout.as_secs()),
                }
            }
            Err(last)
        })
        .buffered(IN_FLIGHT)
        .try_collect()
        .await?;
    Ok(results.into_iter().flatten().collect())
}

fn group(n: usize) -> String {
    crate::format::group_thousands(&n.to_string())
}
