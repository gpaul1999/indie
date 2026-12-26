//! Per-exchange endpoints and response parsers (research §1–§5). Parsers are pure and tested on JSON
//! shaped like the official docs and SDK examples; the HTTP calls live in `client.rs`.

use alloy::primitives::U256;
use serde_json::Value;

use super::Exchange;
use super::book::{Book, Dec, prefix_multiplier};
use super::parse::{dec, flag, side, split_pair, text, uint};

/// One USDT/USDC spot pair: best bid and ask per coin unit, 24 h quote volume.
#[derive(Debug, Clone, PartialEq)]
pub struct Ticker {
    pub coin: String,
    pub quote: String,
    pub bid: Dec,
    pub ask: Dec,
    pub volume_usd: Dec,
}

/// Withdrawal fee: `fixed` coin units plus `rate` (a fraction) of the amount. Where an exchange gives a
/// minimum fee and a rate, both are added: an upper bound (research §4: the formula is not documented).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WithdrawFee {
    pub fixed: Dec,
    pub rate: Dec,
}

/// One network of one coin as the exchange lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct CoinNetwork {
    pub coin: String,
    /// The exchange's network name, mapped to a chain through scan.toml.
    pub network: String,
    /// Contract address as text; empty for a native coin.
    pub contract: String,
    pub deposit: bool,
    pub withdraw: bool,
    pub fee: Option<WithdrawFee>,
    pub confirms: Option<u32>,
    /// On-chain tokens per coin unit.
    pub multiplier: U256,
}

fn zero() -> Dec {
    Dec {
        digits: U256::ZERO,
        scale: 0,
    }
}

/// `"0.1%"` → 0.001, `"0.001"` → 0.001.
fn rate(v: &Value) -> Option<Dec> {
    let s = v.as_str()?;
    match s.strip_suffix('%') {
        Some(p) => {
            let d = Dec::parse(p)?;
            Some(Dec {
                scale: d.scale + 2,
                ..d
            })
        }
        None => Dec::parse(s),
    }
}

impl Exchange {
    /// Default API host; `CEX_API_URL` replaces every host (tests only).
    pub fn base_url(self, signed: bool) -> &'static str {
        match self {
            // Public market data has its own key-less host (research §1).
            Exchange::Binance if signed => "https://api.binance.com",
            Exchange::Binance => "https://data-api.binance.vision",
            Exchange::Okx => "https://www.okx.com",
            Exchange::Bybit => "https://api.bybit.com",
            Exchange::Kucoin => "https://api.kucoin.com",
            Exchange::Gate => "https://api.gateio.ws",
        }
    }

    /// Bulk ticker endpoint (public): every spot pair in one call.
    pub fn tickers_path(self) -> &'static str {
        match self {
            // 24 h ticker (weight 80) rather than bookTicker: it also carries the volume.
            Exchange::Binance => "/api/v3/ticker/24hr",
            Exchange::Okx => "/api/v5/market/tickers?instType=SPOT",
            Exchange::Bybit => "/v5/market/tickers?category=spot",
            Exchange::Kucoin => "/api/v1/market/allTickers",
            Exchange::Gate => "/api/v4/spot/tickers",
        }
    }

    /// Coin/network endpoint and whether it needs a (read-only) key.
    pub fn coins_path(self) -> (&'static str, bool) {
        match self {
            Exchange::Binance => ("/sapi/v1/capital/config/getall", true),
            Exchange::Okx => ("/api/v5/asset/currencies", true),
            Exchange::Bybit => ("/v5/asset/coin/query-info", true),
            Exchange::Kucoin => ("/api/v3/currencies", false),
            Exchange::Gate => ("/api/v4/spot/currencies", false),
        }
    }

    /// Order book (public), about 100 levels a side.
    pub fn book_path(self, coin: &str, quote: &str) -> String {
        match self {
            Exchange::Binance => format!("/api/v3/depth?symbol={coin}{quote}&limit=100"),
            Exchange::Okx => format!("/api/v5/market/books?instId={coin}-{quote}&sz=100"),
            Exchange::Bybit => {
                format!("/v5/market/orderbook?category=spot&symbol={coin}{quote}&limit=100")
            }
            Exchange::Kucoin => {
                format!("/api/v1/market/orderbook/level2_100?symbol={coin}-{quote}")
            }
            Exchange::Gate => {
                format!("/api/v4/spot/order_book?currency_pair={coin}_{quote}&limit=100")
            }
        }
    }

    /// How the pair is written on the exchange, for messages.
    pub fn pair(self, coin: &str, quote: &str) -> String {
        match self {
            Exchange::Binance | Exchange::Bybit => format!("{coin}{quote}"),
            Exchange::Okx | Exchange::Kucoin => format!("{coin}-{quote}"),
            Exchange::Gate => format!("{coin}_{quote}"),
        }
    }

    pub fn parse_tickers(self, body: &Value) -> Vec<Ticker> {
        let (rows, symbol, bid, ask, vol, sep): (&Value, _, _, _, _, _) = match self {
            Exchange::Binance => (body, "symbol", "bidPrice", "askPrice", "quoteVolume", None),
            Exchange::Okx => (
                &body["data"],
                "instId",
                "bidPx",
                "askPx",
                "volCcy24h",
                Some('-'),
            ),
            Exchange::Bybit => (
                &body["result"]["list"],
                "symbol",
                "bid1Price",
                "ask1Price",
                "turnover24h",
                None,
            ),
            Exchange::Kucoin => (
                &body["data"]["ticker"],
                "symbol",
                "buy",
                "sell",
                "volValue",
                Some('-'),
            ),
            Exchange::Gate => (
                body,
                "currency_pair",
                "highest_bid",
                "lowest_ask",
                "quote_volume",
                Some('_'),
            ),
        };
        rows.as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let (coin, quote) = split_pair(r[symbol].as_str()?, sep)?;
                let (bid, ask) = (dec(&r[bid])?, dec(&r[ask])?);
                (!bid.is_zero() && !ask.is_zero()).then_some(())?;
                Some(Ticker {
                    coin,
                    quote,
                    bid,
                    ask,
                    volume_usd: dec(&r[vol]).unwrap_or_else(zero),
                })
            })
            .collect()
    }

    pub fn parse_coins(self, body: &Value) -> Vec<CoinNetwork> {
        let mut out = Vec::new();
        match self {
            Exchange::Binance => {
                for c in body.as_array().into_iter().flatten() {
                    let coin = text(&c["coin"]);
                    for n in c["networkList"].as_array().into_iter().flatten() {
                        let multiplier = n["denomination"]
                            .as_u64()
                            .filter(|&m| m > 0)
                            .map(U256::from)
                            .unwrap_or_else(|| prefix_multiplier(&coin));
                        out.push(CoinNetwork {
                            coin: coin.clone(),
                            network: text(&n["network"]),
                            contract: text(&n["contractAddress"]),
                            deposit: flag(&n["depositEnable"]),
                            withdraw: flag(&n["withdrawEnable"]),
                            fee: dec(&n["withdrawFee"]).map(|fixed| WithdrawFee {
                                fixed,
                                rate: zero(),
                            }),
                            confirms: uint(&n["minConfirm"]),
                            multiplier,
                        });
                    }
                }
            }
            Exchange::Okx => {
                for n in body["data"].as_array().into_iter().flatten() {
                    let coin = text(&n["ccy"]);
                    let chain = text(&n["chain"]);
                    let network = chain
                        .strip_prefix(&format!("{coin}-"))
                        .unwrap_or(&chain)
                        .to_string();
                    // `fee` and `minFee`: which one is current is not confirmed (research §2): take the higher.
                    let fee = [dec(&n["fee"]), dec(&n["minFee"])]
                        .into_iter()
                        .flatten()
                        .max_by(cmp_dec);
                    out.push(CoinNetwork {
                        multiplier: prefix_multiplier(&coin),
                        coin,
                        network,
                        contract: text(&n["ctAddr"]),
                        deposit: flag(&n["canDep"]),
                        withdraw: flag(&n["canWd"]),
                        fee: fee.map(|fixed| WithdrawFee {
                            fixed,
                            rate: zero(),
                        }),
                        confirms: uint(&n["minDepArrivalConfirm"]),
                    });
                }
            }
            Exchange::Bybit => {
                for c in body["result"]["rows"].as_array().into_iter().flatten() {
                    let coin = text(&c["coin"]);
                    for n in c["chains"].as_array().into_iter().flatten() {
                        // An empty `withdrawFee` means the network does not allow withdrawals.
                        let fee = dec(&n["withdrawFee"]).map(|fixed| WithdrawFee {
                            fixed,
                            rate: dec(&n["withdrawPercentageFee"]).unwrap_or_else(zero),
                        });
                        out.push(CoinNetwork {
                            coin: coin.clone(),
                            network: text(&n["chain"]),
                            contract: text(&n["contractAddress"]),
                            deposit: flag(&n["chainDeposit"]),
                            withdraw: flag(&n["chainWithdraw"]) && fee.is_some(),
                            fee,
                            confirms: uint(&n["confirmation"]),
                            multiplier: prefix_multiplier(&coin),
                        });
                    }
                }
            }
            Exchange::Kucoin => {
                for c in body["data"].as_array().into_iter().flatten() {
                    let coin = text(&c["currency"]);
                    for n in c["chains"].as_array().into_iter().flatten() {
                        out.push(CoinNetwork {
                            coin: coin.clone(),
                            network: text(&n["chainId"]),
                            contract: text(&n["contractAddress"]),
                            deposit: flag(&n["isDepositEnabled"]),
                            withdraw: flag(&n["isWithdrawEnabled"]),
                            fee: dec(&n["withdrawalMinFee"]).map(|fixed| WithdrawFee {
                                fixed,
                                rate: dec(&n["withdrawFeeRate"]).unwrap_or_else(zero),
                            }),
                            confirms: uint(&n["confirms"]),
                            multiplier: prefix_multiplier(&coin),
                        });
                    }
                }
            }
            Exchange::Gate => {
                for c in body.as_array().into_iter().flatten() {
                    if flag(&c["delisted"]) {
                        continue;
                    }
                    let coin = text(&c["currency"]);
                    for n in c["chains"].as_array().into_iter().flatten() {
                        out.push(CoinNetwork {
                            coin: coin.clone(),
                            network: text(&n["name"]),
                            contract: text(&n["addr"]),
                            deposit: !flag(&n["deposit_disabled"]),
                            withdraw: !flag(&n["withdraw_disabled"]),
                            // Fees come from the signed `withdraw_status` (gate_fees), when a key is set.
                            fee: None,
                            confirms: None,
                            multiplier: prefix_multiplier(&coin),
                        });
                    }
                }
            }
        }
        out
    }

    pub fn parse_book(self, body: &Value) -> Book {
        let root = match self {
            Exchange::Binance | Exchange::Gate => body,
            Exchange::Okx => &body["data"][0],
            Exchange::Bybit => &body["result"],
            Exchange::Kucoin => &body["data"],
        };
        let (b, a) = match self {
            Exchange::Bybit => ("b", "a"),
            _ => ("bids", "asks"),
        };
        Book {
            bids: side(&root[b]),
            asks: side(&root[a]),
        }
    }
}

/// Gate's signed `/wallet/withdraw_status`: (coin, chain) → fee, merged into the public coin list.
pub fn gate_fees(body: &Value, coins: &mut [CoinNetwork]) {
    for row in body.as_array().into_iter().flatten() {
        let coin = row["currency"].as_str().unwrap_or_default();
        for c in coins.iter_mut().filter(|c| c.coin == coin) {
            if let Some(fixed) = dec(&row["withdraw_fix_on_chains"][&c.network]) {
                let rate =
                    rate(&row["withdraw_percent_on_chains"][&c.network]).unwrap_or_else(zero);
                c.fee = Some(WithdrawFee { fixed, rate });
            }
        }
    }
}

pub(super) fn cmp_dec(a: &Dec, b: &Dec) -> std::cmp::Ordering {
    let s = a.scale.max(b.scale);
    let ten = U256::from(10u8);
    let x = a.digits.saturating_mul(ten.pow(U256::from(s - a.scale)));
    let y = b.digits.saturating_mul(ten.pow(U256::from(s - b.scale)));
    x.cmp(&y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn d(s: &str) -> Dec {
        Dec::parse(s).unwrap()
    }

    #[test]
    fn tickers_of_every_exchange() {
        let cases = [
            (
                Exchange::Binance,
                json!([
                    {"symbol":"1MBABYDOGEUSDT","bidPrice":"0.0022650","askPrice":"0.0022670","quoteVolume":"1234567.8"},
                    {"symbol":"BTCFDUSD","bidPrice":"1","askPrice":"1","quoteVolume":"1"},
                    {"symbol":"ETHBTC","bidPrice":"0.03","askPrice":"0.031","quoteVolume":"9"}
                ]),
                "1MBABYDOGE",
            ),
            (
                Exchange::Okx,
                json!({"code":"0","data":[{"instId":"BABYDOGE-USDT","bidPx":"0.0022650","askPx":"0.0022670","volCcy24h":"1234567.8"}]}),
                "BABYDOGE",
            ),
            (
                Exchange::Bybit,
                json!({"retCode":0,"result":{"category":"spot","list":[{"symbol":"BABYDOGEUSDT","bid1Price":"0.0022650","ask1Price":"0.0022670","turnover24h":"1234567.8"}]}}),
                "BABYDOGE",
            ),
            (
                Exchange::Kucoin,
                json!({"code":"200000","data":{"time":1,"ticker":[{"symbol":"BABYDOGE-USDT","buy":"0.0022650","sell":"0.0022670","volValue":"1234567.8"},{"symbol":"X-USDT","buy":null,"sell":"1"}]}}),
                "BABYDOGE",
            ),
            (
                Exchange::Gate,
                json!([{"currency_pair":"BABYDOGE_USDT","highest_bid":"0.0022650","lowest_ask":"0.0022670","quote_volume":"1234567.8"}]),
                "BABYDOGE",
            ),
        ];
        for (ex, body, coin) in cases {
            let t = ex.parse_tickers(&body);
            assert_eq!(
                t.len(),
                1,
                "{ex:?}: only USDT/USDC pairs with a bid and ask"
            );
            assert_eq!(
                t[0],
                Ticker {
                    coin: coin.into(),
                    quote: "USDT".into(),
                    bid: d("0.0022650"),
                    ask: d("0.0022670"),
                    volume_usd: d("1234567.8"),
                },
                "{ex:?}"
            );
        }
    }

    #[test]
    fn binance_coins_use_denomination() {
        // Shape and values from Binance's wallet SDK example (research §1).
        let body = json!([{"coin":"1MBABYDOGE","networkList":[{"network":"BSC","depositEnable":true,"withdrawEnable":false,
            "withdrawFee":"110000","minConfirm":15,"contractAddress":"0xc748673057861a797275cd8a068abb95a902e8de","denomination":1000000}]}]);
        let c = &Exchange::Binance.parse_coins(&body)[0];
        assert_eq!(c.network, "BSC");
        assert_eq!(c.contract, "0xc748673057861a797275cd8a068abb95a902e8de");
        assert!(c.deposit && !c.withdraw);
        assert_eq!(c.fee.unwrap().fixed, d("110000"));
        assert_eq!(c.confirms, Some(15));
        assert_eq!(c.multiplier, U256::from(1_000_000u64));
    }

    #[test]
    fn okx_bybit_kucoin_gate_coins() {
        let okx = json!({"code":"0","data":[{"ccy":"USDT","chain":"USDT-Arbitrum One","ctAddr":"0xfd08","canDep":true,"canWd":true,
            "fee":"0.1","minFee":"0.2","minDepArrivalConfirm":"64"}]});
        let c = &Exchange::Okx.parse_coins(&okx)[0];
        assert_eq!(
            (c.network.as_str(), c.contract.as_str()),
            ("Arbitrum One", "0xfd08")
        );
        assert_eq!(c.fee.unwrap().fixed, d("0.2"), "higher of fee/minFee");
        assert_eq!(c.confirms, Some(64));

        let bybit = json!({"retCode":0,"result":{"rows":[{"coin":"USDT","chains":[
            {"chain":"ETH","contractAddress":"0xdac1","chainDeposit":"1","chainWithdraw":"1","withdrawFee":"3","withdrawPercentageFee":"0.001","confirmation":"6"},
            {"chain":"BSC","contractAddress":"0x55d3","chainDeposit":"0","chainWithdraw":"1","withdrawFee":"","confirmation":"15"}]}]}});
        let c = Exchange::Bybit.parse_coins(&bybit);
        assert_eq!(
            c[0].fee,
            Some(WithdrawFee {
                fixed: d("3"),
                rate: d("0.001")
            })
        );
        assert!(c[0].deposit && c[0].withdraw);
        assert!(
            !c[1].deposit && !c[1].withdraw,
            "empty withdrawFee = no withdrawal"
        );

        let kucoin = json!({"code":"200000","data":[{"currency":"BABYDOGE","chains":[{"chainId":"bsc","contractAddress":"0xc748",
            "isDepositEnabled":true,"isWithdrawEnabled":true,"withdrawalMinFee":"100000","withdrawFeeRate":"0","confirms":20}]},
            {"currency":"NOCHAIN","chains":null}]});
        let c = &Exchange::Kucoin.parse_coins(&kucoin);
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].network.as_str(), c[0].confirms), ("bsc", Some(20)));
        assert_eq!(c[0].fee.unwrap().fixed, d("100000"));

        let gate = json!([{"currency":"BABYDOGE","delisted":false,"chains":[{"name":"BSC","addr":"0xc748","withdraw_disabled":false,"deposit_disabled":true}]},
            {"currency":"OLD","delisted":true,"chains":[{"name":"ETH","addr":"0x1"}]}]);
        let mut c = Exchange::Gate.parse_coins(&gate);
        assert_eq!(c.len(), 1);
        assert!(!c[0].deposit && c[0].withdraw);
        assert_eq!(c[0].fee, None);
        gate_fees(
            &json!([{"currency":"BABYDOGE","withdraw_fix_on_chains":{"BSC":"50000"},"withdraw_percent_on_chains":{"BSC":"0.1%"}}]),
            &mut c,
        );
        assert_eq!(
            c[0].fee,
            Some(WithdrawFee {
                fixed: d("50000"),
                rate: d("0.001")
            })
        );
    }

    #[test]
    fn books_of_every_exchange() {
        let levels = json!([["0.0022650", "100"], ["0.0022600", "50"]]);
        let asks = json!([["0.0022670", "70"]]);
        let cases = [
            (
                Exchange::Binance,
                json!({"lastUpdateId":1,"bids":levels,"asks":asks}),
            ),
            (
                Exchange::Okx,
                json!({"code":"0","data":[{"bids":[["0.0022650","100","0","1"],["0.0022600","50","0","2"]],"asks":[["0.0022670","70","0","1"]]}]}),
            ),
            (
                Exchange::Bybit,
                json!({"retCode":0,"result":{"s":"X","b":levels,"a":asks}}),
            ),
            (
                Exchange::Kucoin,
                json!({"code":"200000","data":{"bids":levels,"asks":asks}}),
            ),
            (Exchange::Gate, json!({"bids":levels,"asks":asks})),
        ];
        for (ex, body) in cases {
            let b = ex.parse_book(&body);
            assert_eq!(
                b.bids,
                vec![(d("0.0022650"), d("100")), (d("0.0022600"), d("50"))],
                "{ex:?}"
            );
            assert_eq!(b.asks, vec![(d("0.0022670"), d("70"))], "{ex:?}");
        }
    }

    #[test]
    fn paths_and_pairs() {
        assert_eq!(
            Exchange::Gate.book_path("BABYDOGE", "USDT"),
            "/api/v4/spot/order_book?currency_pair=BABYDOGE_USDT&limit=100"
        );
        assert_eq!(
            Exchange::Binance.pair("1MBABYDOGE", "USDT"),
            "1MBABYDOGEUSDT"
        );
        assert_eq!(Exchange::Okx.pair("BABYDOGE", "USDC"), "BABYDOGE-USDC");
        assert_eq!(Exchange::Kucoin.coins_path(), ("/api/v3/currencies", false));
        assert!(Exchange::Bybit.coins_path().1);
    }
}
