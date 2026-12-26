//! Centralized exchanges (specs/006), read-only: bulk tickers each cycle, coin/network data hourly, order
//! books for candidates. A DEX token matches an exchange coin only by (network → chain, contract address).
//! No order, transfer or withdrawal endpoint exists here (constitution VI).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use alloy::primitives::{Address, U256};
use serde::Deserialize;

use crate::price::UsdPrice;
use crate::scan::config::ScanConfig;
use book::{Dec, token_price};

pub mod book;
mod client;
mod exchanges;
pub mod opportunity;
mod parse;

pub use client::CexClient;
pub use exchanges::{CoinNetwork, Ticker, WithdrawFee};

/// The five exchanges of specs/006.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Exchange {
    Binance,
    Okx,
    Bybit,
    Kucoin,
    Gate,
}

impl Exchange {
    pub const ALL: [Exchange; 5] = [
        Exchange::Binance,
        Exchange::Okx,
        Exchange::Bybit,
        Exchange::Kucoin,
        Exchange::Gate,
    ];

    /// For messages.
    pub fn name(self) -> &'static str {
        match self {
            Exchange::Binance => "Binance",
            Exchange::Okx => "OKX",
            Exchange::Bybit => "Bybit",
            Exchange::Kucoin => "KuCoin",
            Exchange::Gate => "Gate",
        }
    }

    /// As written in scan.toml.
    pub fn key(self) -> &'static str {
        match self {
            Exchange::Binance => "binance",
            Exchange::Okx => "okx",
            Exchange::Bybit => "bybit",
            Exchange::Kucoin => "kucoin",
            Exchange::Gate => "gate",
        }
    }

    /// Exchange network name → chain key, used when scan.toml has no table for this exchange. Only
    /// `BSC` (Binance) is confirmed in the research; the rest are best guesses, fixed from the names the
    /// first VPS run logs (research §6–§7).
    pub fn default_networks(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Exchange::Binance => &[
                ("ETH", "ethereum"),
                ("BSC", "bnb"),
                ("ARBITRUM", "arbitrum"),
                ("BASE", "base"),
                ("OPTIMISM", "optimism"),
                ("MATIC", "polygon"),
                ("AVAXC", "avalanche"),
            ],
            Exchange::Okx => &[
                ("ERC20", "ethereum"),
                ("BSC", "bnb"),
                ("Arbitrum One", "arbitrum"),
                ("Base", "base"),
                ("Optimism", "optimism"),
                ("Polygon", "polygon"),
                ("Avalanche C-Chain", "avalanche"),
            ],
            Exchange::Bybit => &[
                ("ETH", "ethereum"),
                ("BSC", "bnb"),
                ("ARBI", "arbitrum"),
                ("BASE", "base"),
                ("OP", "optimism"),
                ("MATIC", "polygon"),
                ("POL", "polygon"),
                ("CAVAX", "avalanche"),
            ],
            Exchange::Kucoin => &[
                ("eth", "ethereum"),
                ("bsc", "bnb"),
                ("arbitrum", "arbitrum"),
                ("base", "base"),
                ("optimism", "optimism"),
                ("matic", "polygon"),
                ("avaxc", "avalanche"),
            ],
            Exchange::Gate => &[
                ("ETH", "ethereum"),
                ("BSC", "bnb"),
                ("ARBEVM", "arbitrum"),
                ("BASEEVM", "base"),
                ("OPETH", "optimism"),
                ("MATIC", "polygon"),
                ("AVAX_C", "avalanche"),
            ],
        }
    }
}

/// One network of one exchange coin, matched to a configured chain (D1).
#[derive(Debug, Clone, PartialEq)]
pub struct Network {
    pub exchange: Exchange,
    pub coin: String,
    pub chain_key: String,
    pub address: Address,
    pub deposit: bool,
    pub withdraw: bool,
    pub fee: Option<WithdrawFee>,
    pub confirms: Option<u32>,
    /// On-chain tokens per coin unit.
    pub multiplier: U256,
}

/// A token's spot market on one exchange, with the network it was matched on.
#[derive(Debug, Clone, PartialEq)]
pub struct Market {
    pub ticker: Ticker,
    pub net: Network,
}

impl Market {
    pub fn exchange(&self) -> Exchange {
        self.net.exchange
    }

    /// USD ×10^18 per whole token at the best bid (rounded down) and ask (rounded up).
    pub fn bid_usd(&self) -> Option<UsdPrice> {
        token_price(self.ticker.bid, self.net.multiplier, false)
    }

    pub fn ask_usd(&self) -> Option<UsdPrice> {
        token_price(self.ticker.ask, self.net.multiplier, true)
    }

    pub fn mid_usd(&self) -> Option<UsdPrice> {
        Some((self.bid_usd()? + self.ask_usd()?) / U256::from(2u8))
    }

    /// As the exchange writes the pair, e.g. `1MBABYDOGEUSDT`.
    pub fn pair(&self) -> String {
        self.exchange().pair(&self.ticker.coin, &self.ticker.quote)
    }
}

/// What `watch` knows about the exchanges: matched networks (refreshed hourly) and the latest tickers.
#[derive(Debug, Default)]
pub struct CexBook {
    nets: Vec<Network>,
    by_token: HashMap<(String, Address), Vec<usize>>,
    tickers: HashMap<(Exchange, String), Ticker>,
    /// Per exchange: matched networks, or why the coin data could not be read.
    pub status: BTreeMap<Exchange, Result<usize, String>>,
}

impl CexBook {
    /// Replace `ex`'s networks. Returns the EVM-looking network names that have no chain in the table, to
    /// be logged so the table can be completed (D1).
    pub fn set_coins(
        &mut self,
        ex: Exchange,
        coins: Result<Vec<CoinNetwork>, String>,
        config: &ScanConfig,
    ) -> BTreeSet<String> {
        let table = config.cex.network_table(ex);
        let mut unknown = BTreeSet::new();
        let mut matched = Vec::new();
        let coins = match coins {
            Ok(c) => c,
            Err(e) => {
                self.status.insert(ex, Err(e));
                return unknown;
            }
        };
        for c in coins {
            let Ok(address) = c.contract.trim().parse::<Address>() else {
                continue;
            };
            match table
                .get(&c.network)
                .filter(|k| config.chains.contains_key(*k))
            {
                Some(chain_key) => matched.push(Network {
                    exchange: ex,
                    coin: c.coin,
                    chain_key: chain_key.clone(),
                    address,
                    deposit: c.deposit,
                    withdraw: c.withdraw,
                    fee: c.fee,
                    confirms: c.confirms,
                    multiplier: c.multiplier,
                }),
                None if !table.contains_key(&c.network) => {
                    unknown.insert(c.network);
                }
                None => {}
            }
        }
        self.status.insert(ex, Ok(matched.len()));
        self.nets.retain(|n| n.exchange != ex);
        self.nets.extend(matched);
        self.by_token.clear();
        for (i, n) in self.nets.iter().enumerate() {
            self.by_token
                .entry((n.chain_key.clone(), n.address))
                .or_default()
                .push(i);
        }
        unknown
    }

    /// Replace `ex`'s tickers; per coin the pair with the larger volume (USDT or USDC) is kept.
    pub fn set_tickers(&mut self, ex: Exchange, tickers: Vec<Ticker>) {
        self.tickers.retain(|(e, _), _| *e != ex);
        for t in tickers {
            let key = (ex, t.coin.clone());
            let better = self
                .tickers
                .get(&key)
                .is_none_or(|old| exchanges::cmp_dec(&t.volume_usd, &old.volume_usd).is_gt());
            if better {
                self.tickers.insert(key, t);
            }
        }
    }

    /// The token `address` on `chain_key` on every exchange that lists it on that chain and trades it
    /// against USDT/USDC with at least `min_volume_usd` of 24 h volume.
    pub fn markets(&self, chain_key: &str, address: Address, min_volume_usd: u64) -> Vec<Market> {
        let min = Dec {
            digits: U256::from(min_volume_usd),
            scale: 0,
        };
        self.by_token
            .get(&(chain_key.to_string(), address))
            .into_iter()
            .flatten()
            .filter_map(|&i| {
                let net = &self.nets[i];
                let ticker = self.tickers.get(&(net.exchange, net.coin.clone()))?;
                (!exchanges::cmp_dec(&ticker.volume_usd, &min).is_lt()).then(|| Market {
                    ticker: ticker.clone(),
                    net: net.clone(),
                })
            })
            .collect()
    }

    /// Every exchange network of the token `address` on `chain_key`, with or without a ticker.
    pub fn networks(&self, chain_key: &str, address: Address) -> Vec<Network> {
        self.by_token
            .get(&(chain_key.to_string(), address))
            .into_iter()
            .flatten()
            .map(|&i| self.nets[i].clone())
            .collect()
    }

    /// `coin` of `ex` on `chain_key`, if the exchange lists it there.
    pub fn network(&self, ex: Exchange, coin: &str, chain_key: &str) -> Option<&Network> {
        self.nets
            .iter()
            .find(|n| n.exchange == ex && n.coin == coin && n.chain_key == chain_key)
    }
}

/// The exchanges as `watch` uses them: one client, one book shared by every estimate.
pub struct Cex {
    pub client: CexClient,
    pub book: std::sync::RwLock<CexBook>,
}

impl Cex {
    /// Read coin/network data of every enabled exchange (hourly, D9). Unknown EVM network names are
    /// logged so `[cex.networks.<exchange>]` can be completed.
    pub async fn refresh_coins(&self, config: &ScanConfig) {
        let enabled = &config.cex.enabled;
        let results = futures::future::join_all(enabled.iter().map(|&ex| async move {
            (
                ex,
                self.client.coins(ex).await.map_err(|e| format!("{e:#}")),
            )
        }))
        .await;
        let mut book = self.book.write().expect("cex book lock");
        for (ex, coins) in results {
            if let Err(e) = &coins {
                eprintln!("{e}");
            }
            let unknown = book.set_coins(ex, coins, config);
            if !unknown.is_empty() {
                eprintln!(
                    "{}: network names not in [cex.networks.{}] (add the ones that are our chains): {}",
                    ex.name(),
                    ex.key(),
                    unknown.into_iter().collect::<Vec<_>>().join(", ")
                );
            }
        }
    }

    /// Read every enabled exchange's tickers (once per cycle); a failed exchange keeps no tickers
    /// this cycle (FR-603).
    pub async fn refresh_tickers(&self, config: &ScanConfig) {
        let results = futures::future::join_all(
            config
                .cex
                .enabled
                .iter()
                .map(|&ex| async move { (ex, self.client.tickers(ex).await) }),
        )
        .await;
        let mut book = self.book.write().expect("cex book lock");
        for (ex, tickers) in results {
            let tickers = tickers.unwrap_or_else(|e| {
                eprintln!("{e:#}");
                Vec::new()
            });
            book.set_tickers(ex, tickers);
        }
    }

    pub fn markets(&self, chain_key: &str, address: Address, min_volume_usd: u64) -> Vec<Market> {
        self.book
            .read()
            .expect("cex book lock")
            .markets(chain_key, address, min_volume_usd)
    }

    pub fn networks(&self, chain_key: &str, address: Address) -> Vec<Network> {
        self.book
            .read()
            .expect("cex book lock")
            .networks(chain_key, address)
    }

    pub fn network(&self, ex: Exchange, coin: &str, chain_key: &str) -> Option<Network> {
        self.book
            .read()
            .expect("cex book lock")
            .network(ex, coin, chain_key)
            .cloned()
    }
}

/// One line per exchange for the startup notice: matched networks, or why it is off.
pub fn status_lines(book: &CexBook, client: &CexClient) -> Vec<String> {
    book.status
        .iter()
        .map(|(ex, s)| match s {
            Ok(n) => format!("✓ {}: {n} mạng token khớp", ex.name()),
            Err(_) if !client.has_key(*ex) && ex.coins_path().1 => {
                format!(
                    "✗ {}: tắt, cần API key chỉ đọc ({}_API_KEY…)",
                    ex.name(),
                    ex.key().to_uppercase()
                )
            }
            Err(e) => format!("✗ {}: {}", ex.name(), crate::format::first_line(e, 120)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BABYDOGE_BSC: &str = "0xc748673057861a797275cd8a068abb95a902e8de";

    fn coin(coin: &str, network: &str, contract: &str) -> CoinNetwork {
        CoinNetwork {
            coin: coin.into(),
            network: network.into(),
            contract: contract.into(),
            deposit: true,
            withdraw: true,
            fee: None,
            confirms: Some(15),
            multiplier: U256::from(1u8),
        }
    }

    fn ticker(coin: &str, quote: &str, bid: &str, ask: &str, vol: &str) -> Ticker {
        Ticker {
            coin: coin.into(),
            quote: quote.into(),
            bid: Dec::parse(bid).unwrap(),
            ask: Dec::parse(ask).unwrap(),
            volume_usd: Dec::parse(vol).unwrap(),
        }
    }

    fn addr(s: &str) -> Address {
        s.parse().unwrap()
    }

    #[test]
    fn matches_by_network_and_contract_only() {
        let config = ScanConfig::default_config();
        let mut book = CexBook::default();
        let unknown = book.set_coins(
            Exchange::Kucoin,
            Ok(vec![
                coin("BABYDOGE", "bsc", BABYDOGE_BSC),
                // Same address on another network: a different chain, not BNB.
                coin("BABYDOGE", "eth", BABYDOGE_BSC),
                // A copycat ticker on another contract never matches the real token.
                coin(
                    "BABYDOGE2",
                    "bsc",
                    "0x0000000000000000000000000000000000000001",
                ),
                coin("BTC", "btc", "bc1qxyz"),
                coin("FOO", "linea", "0x0000000000000000000000000000000000000002"),
            ]),
            &config,
        );
        assert_eq!(unknown, BTreeSet::from(["linea".to_string()]));
        assert_eq!(book.status[&Exchange::Kucoin], Ok(3));
        book.set_tickers(
            Exchange::Kucoin,
            vec![
                ticker(
                    "BABYDOGE",
                    "USDT",
                    "0.0000000002265",
                    "0.0000000002267",
                    "900000",
                ),
                ticker(
                    "BABYDOGE",
                    "USDC",
                    "0.0000000002200",
                    "0.0000000002300",
                    "100",
                ),
            ],
        );
        let m = book.markets("bnb", addr(BABYDOGE_BSC), 50_000);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].ticker.quote, "USDT", "the larger-volume pair");
        assert_eq!(m[0].pair(), "BABYDOGE-USDT");
        assert_eq!(m[0].bid_usd(), Some(U256::from(226_500_000u64)));
        assert_eq!(m[0].mid_usd(), Some(U256::from(226_600_000u64)));
        assert!(
            book.markets("bnb", addr(BABYDOGE_BSC), 1_000_000)
                .is_empty(),
            "volume filter"
        );
        assert!(book.markets("base", addr(BABYDOGE_BSC), 0).is_empty());
        assert_eq!(
            book.network(Exchange::Kucoin, "BABYDOGE", "ethereum")
                .unwrap()
                .confirms,
            Some(15)
        );
    }

    #[test]
    fn multiplier_scales_the_token_price() {
        let config = ScanConfig::default_config();
        let mut book = CexBook::default();
        let mut c = coin("1MBABYDOGE", "BSC", BABYDOGE_BSC);
        c.multiplier = U256::from(1_000_000u64);
        book.set_coins(Exchange::Binance, Ok(vec![c]), &config);
        book.set_tickers(
            Exchange::Binance,
            vec![ticker(
                "1MBABYDOGE",
                "USDT",
                "0.0002265",
                "0.0002267",
                "1e6",
            )],
        );
        let m = &book.markets("bnb", addr(BABYDOGE_BSC), 50_000)[0];
        assert_eq!(m.bid_usd(), Some(U256::from(226_500_000u64)));
    }

    #[test]
    fn status_lines_say_why_an_exchange_is_off() {
        let config = ScanConfig::default_config();
        let mut book = CexBook::default();
        book.set_coins(
            Exchange::Kucoin,
            Ok(vec![coin("BABYDOGE", "bsc", BABYDOGE_BSC)]),
            &config,
        );
        book.set_coins(
            Exchange::Okx,
            Err("OKX: cần API key chỉ đọc trong .env".into()),
            &config,
        );
        book.set_coins(
            Exchange::Gate,
            Err("Gate: HTTP 503 Service Unavailable: busy".into()),
            &config,
        );
        let client = CexClient::new(reqwest::Client::new(), None, |_| None);
        assert_eq!(
            status_lines(&book, &client),
            [
                "✗ OKX: tắt, cần API key chỉ đọc (OKX_API_KEY…)",
                "✓ KuCoin: 1 mạng token khớp",
                "✗ Gate: Gate: HTTP 503 Service Unavailable: busy",
            ]
        );
    }

    #[test]
    fn failed_refresh_keeps_the_reason() {
        let config = ScanConfig::default_config();
        let mut book = CexBook::default();
        book.set_coins(
            Exchange::Okx,
            Err("OKX: cần API key chỉ đọc trong .env".into()),
            &config,
        );
        assert_eq!(
            book.status[&Exchange::Okx],
            Err("OKX: cần API key chỉ đọc trong .env".to_string())
        );
    }
}
