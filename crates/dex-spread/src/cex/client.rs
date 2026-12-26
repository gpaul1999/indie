//! HTTP to the exchanges: public GETs, and signed GETs for coin/network data with an optional
//! **read-only** key from env (constitution VI). Errors name the exchange, the HTTP status and the
//! exchange's message, never a key, signature or signed URL.

use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use hmac::{Hmac, Mac};
use jiff::Timestamp;
use reqwest::Client;
use serde_json::Value;
use sha2::{Digest, Sha256, Sha512};

use super::Exchange;
use super::book::Book;
use super::exchanges::{CoinNetwork, Ticker, gate_fees};

/// Signed requests are valid this long after their timestamp (Binance, Bybit).
const RECV_WINDOW_MS: u32 = 10_000;

/// A read-only API key from env; `Debug` shows nothing of it.
pub struct ApiKey {
    key: String,
    secret: String,
    passphrase: Option<String>,
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

impl Exchange {
    /// Env prefix of this exchange's optional key: `<P>_API_KEY`, `<P>_API_SECRET`, OKX also
    /// `<P>_API_PASSPHRASE`. KuCoin needs none (all its data is public).
    fn env_prefix(self) -> Option<&'static str> {
        match self {
            Exchange::Binance => Some("BINANCE"),
            Exchange::Okx => Some("OKX"),
            Exchange::Bybit => Some("BYBIT"),
            Exchange::Gate => Some("GATE"),
            Exchange::Kucoin => None,
        }
    }
}

pub struct CexClient {
    http: Client,
    /// `CEX_API_URL`, tests only: one host for every exchange.
    base_override: Option<String>,
    keys: BTreeMap<Exchange, ApiKey>,
}

impl CexClient {
    pub fn new(
        http: Client,
        base_override: Option<String>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let keys = Exchange::ALL
            .into_iter()
            .filter_map(|ex| {
                let p = ex.env_prefix()?;
                let key = ApiKey {
                    key: env(&format!("{p}_API_KEY"))?,
                    secret: env(&format!("{p}_API_SECRET"))?,
                    passphrase: env(&format!("{p}_API_PASSPHRASE")),
                };
                (ex != Exchange::Okx || key.passphrase.is_some()).then_some((ex, key))
            })
            .collect();
        Self {
            http,
            base_override,
            keys,
        }
    }

    pub fn has_key(&self, ex: Exchange) -> bool {
        self.keys.contains_key(&ex)
    }

    pub async fn tickers(&self, ex: Exchange) -> Result<Vec<Ticker>> {
        let body = self.get(ex, false, ex.tickers_path(), vec![]).await?;
        Ok(ex.parse_tickers(&body))
    }

    pub async fn book(&self, ex: Exchange, coin: &str, quote: &str) -> Result<Book> {
        let body = self
            .get(ex, false, &ex.book_path(coin, quote), vec![])
            .await?;
        Ok(ex.parse_book(&body))
    }

    /// Coin/network data; Binance, OKX and Bybit only with a key. Gate adds its withdraw fees when a key
    /// is set (a failure there keeps the coins, without fees).
    pub async fn coins(&self, ex: Exchange) -> Result<Vec<CoinNetwork>> {
        let (path, needs_key) = ex.coins_path();
        let body = if needs_key {
            let key = self
                .keys
                .get(&ex)
                .ok_or_else(|| anyhow!("{}: cần API key chỉ đọc trong .env", ex.name()))?;
            let (path_query, headers) = sign(ex, key, path, Timestamp::now());
            self.get(ex, true, &path_query, headers).await?
        } else {
            self.get(ex, false, path, vec![]).await?
        };
        let mut coins = ex.parse_coins(&body);
        if ex == Exchange::Gate
            && let Some(key) = self.keys.get(&ex)
        {
            let (path_query, headers) = sign(ex, key, GATE_FEES, Timestamp::now());
            match self.get(ex, true, &path_query, headers).await {
                Ok(fees) => gate_fees(&fees, &mut coins),
                Err(e) => eprintln!("{e:#}"),
            }
        }
        Ok(coins)
    }

    async fn get(
        &self,
        ex: Exchange,
        signed: bool,
        path_query: &str,
        headers: Vec<(&'static str, String)>,
    ) -> Result<Value> {
        let base = self
            .base_override
            .as_deref()
            .unwrap_or_else(|| ex.base_url(signed));
        let mut request = self
            .http
            .get(format!("{}{path_query}", base.trim_end_matches('/')));
        for (name, value) in headers {
            request = request.header(name, value);
        }
        // `without_url()`: a signed URL carries the signature.
        let response = request
            .send()
            .await
            .map_err(|e| anyhow!("{}: {}", ex.name(), e.without_url()))?;
        let status = response.status();
        let body: Value = response
            .text()
            .await
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let message = ["msg", "message", "retMsg", "label"]
            .iter()
            .find_map(|k| body[k].as_str())
            .unwrap_or("no message");
        if !status.is_success() {
            bail!("{}: HTTP {status}: {message}", ex.name());
        }
        let app_error = match ex {
            Exchange::Okx => body["code"].as_str().is_some_and(|c| c != "0"),
            Exchange::Bybit => body["retCode"].as_i64().is_some_and(|c| c != 0),
            Exchange::Kucoin => body["code"].as_str().is_some_and(|c| c != "200000"),
            Exchange::Binance | Exchange::Gate => false,
        };
        if app_error {
            bail!("{}: {message}", ex.name());
        }
        Ok(body)
    }
}

const GATE_FEES: &str = "/api/v4/wallet/withdraw_status";

/// A signed GET of `path` (no query of its own) at `now`: the path with query and the headers (research
/// §1–§5 "Signing").
fn sign(
    ex: Exchange,
    key: &ApiKey,
    path: &str,
    now: Timestamp,
) -> (String, Vec<(&'static str, String)>) {
    let ms = now.as_millisecond().to_string();
    match ex {
        Exchange::Binance => {
            let query = format!("timestamp={ms}&recvWindow={RECV_WINDOW_MS}");
            let signature = hex(&hmac256(&key.secret, &query));
            (
                format!("{path}?{query}&signature={signature}"),
                vec![("X-MBX-APIKEY", key.key.clone())],
            )
        }
        Exchange::Okx => {
            let ts = now.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
            let signature = base64::engine::general_purpose::STANDARD
                .encode(hmac256(&key.secret, &format!("{ts}GET{path}")));
            (
                path.to_string(),
                vec![
                    ("OK-ACCESS-KEY", key.key.clone()),
                    ("OK-ACCESS-SIGN", signature),
                    ("OK-ACCESS-TIMESTAMP", ts),
                    (
                        "OK-ACCESS-PASSPHRASE",
                        key.passphrase.clone().unwrap_or_default(),
                    ),
                ],
            )
        }
        Exchange::Bybit => {
            let signature = hex(&hmac256(
                &key.secret,
                &format!("{ms}{}{RECV_WINDOW_MS}", key.key),
            ));
            (
                path.to_string(),
                vec![
                    ("X-BAPI-API-KEY", key.key.clone()),
                    ("X-BAPI-TIMESTAMP", ms),
                    ("X-BAPI-SIGN", signature),
                    ("X-BAPI-RECV-WINDOW", RECV_WINDOW_MS.to_string()),
                ],
            )
        }
        Exchange::Gate => {
            let secs = now.as_second().to_string();
            let body_hash = hex(&Sha512::digest(b""));
            let prehash = format!("GET\n{path}\n\n{body_hash}\n{secs}");
            let mut mac =
                Hmac::<Sha512>::new_from_slice(key.secret.as_bytes()).expect("any key length");
            mac.update(prehash.as_bytes());
            (
                path.to_string(),
                vec![
                    ("KEY", key.key.clone()),
                    ("Timestamp", secs),
                    ("SIGN", hex(&mac.finalize().into_bytes())),
                ],
            )
        }
        // KuCoin's data is public; nothing is signed for it.
        Exchange::Kucoin => (path.to_string(), vec![]),
    }
}

fn hmac256(secret: &str, message: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key length");
    mac.update(message.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_http::{client, mock};

    fn key() -> ApiKey {
        ApiKey {
            key: "key".into(),
            secret: "secret".into(),
            passphrase: Some("pass".into()),
        }
    }

    fn now() -> Timestamp {
        "2026-12-26T10:00:00Z".parse().unwrap()
    }

    fn header<'a>(h: &'a [(&str, String)], name: &str) -> &'a str {
        &h.iter().find(|(n, _)| *n == name).unwrap().1
    }

    #[test]
    fn hmac_matches_binance_docs_example() {
        // binance-spot-api-docs "SIGNED endpoint examples" (HMAC).
        let secret = "NhqPtmdSJYdKjVHjA7PZj4Mge3R5YNiP1e3UZjInClVN65XAbvqqM6A7H5fATj0j";
        let query = "symbol=LTCBTC&side=BUY&type=LIMIT&timeInForce=GTC&quantity=1&price=0.1&recvWindow=5000&timestamp=1499827319559";
        assert_eq!(
            hex(&hmac256(secret, query)),
            "c8db56825ae71d6d79447849e617115f4a920fa2acdcab2b053c4b2838bd6b71"
        );
    }

    #[test]
    fn signs_each_exchange() {
        // Reference values computed independently with Python's hmac for the same inputs.
        let (pq, h) = sign(
            Exchange::Binance,
            &key(),
            "/sapi/v1/capital/config/getall",
            now(),
        );
        assert_eq!(
            pq,
            "/sapi/v1/capital/config/getall?timestamp=1798279200000&recvWindow=10000&signature=9418bacf567f0c3dea9ea54dc2005b387f643e7b9d2fe71ff34f81e8b481e7c5"
        );
        assert_eq!(header(&h, "X-MBX-APIKEY"), "key");

        let (pq, h) = sign(Exchange::Okx, &key(), "/api/v5/asset/currencies", now());
        assert_eq!(pq, "/api/v5/asset/currencies");
        assert_eq!(
            header(&h, "OK-ACCESS-TIMESTAMP"),
            "2026-12-26T10:00:00.000Z"
        );
        assert_eq!(
            header(&h, "OK-ACCESS-SIGN"),
            "WWEE9zIXlpjSdDrWPqec2E0anKFQCvML2TUY6cqka4o="
        );
        assert_eq!(header(&h, "OK-ACCESS-PASSPHRASE"), "pass");

        let (_, h) = sign(Exchange::Bybit, &key(), "/v5/asset/coin/query-info", now());
        assert_eq!(
            header(&h, "X-BAPI-SIGN"),
            "c008b9bf206a0357666735756492cc5753e65bfe7e49e3a9c75e254bba76c5e9"
        );

        let (_, h) = sign(Exchange::Gate, &key(), GATE_FEES, now());
        assert_eq!(header(&h, "Timestamp"), "1798279200");
        assert_eq!(
            header(&h, "SIGN"),
            "e8fbbecb6e153b6d26247b987277c16858abceedcd39f6b24b735b4db58e9cf2325f93011e1c72e123428608e9e0636ba6679f8dae490279baa332679ce3316a"
        );
    }

    #[test]
    fn keys_from_env_need_all_parts() {
        let env = |k: &str| {
            [
                ("BINANCE_API_KEY", "k"),
                ("BINANCE_API_SECRET", "s"),
                ("OKX_API_KEY", "k"),
                ("OKX_API_SECRET", "s"),
                ("BYBIT_API_KEY", "k"),
            ]
            .iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| v.to_string())
        };
        let c = CexClient::new(client(), None, env);
        assert!(c.has_key(Exchange::Binance));
        assert!(!c.has_key(Exchange::Okx), "OKX needs a passphrase");
        assert!(!c.has_key(Exchange::Bybit), "no secret");
        assert_eq!(
            format!("{:?}", c.keys[&Exchange::Binance]),
            "ApiKey(<redacted>)"
        );
    }

    #[tokio::test]
    async fn signed_call_errors_never_show_the_key_or_signature() {
        let (base, server) = mock(vec![(
            401,
            r#"{"code":-2015,"msg":"Invalid API-key, IP, or permissions for action."}"#,
        )])
        .await;
        let env = |k: &str| match k {
            "BINANCE_API_KEY" => Some("MYKEY123".to_string()),
            "BINANCE_API_SECRET" => Some("MYSECRET456".to_string()),
            _ => None,
        };
        let c = CexClient::new(client(), Some(base), env);
        let err = format!("{:#}", c.coins(Exchange::Binance).await.unwrap_err());
        assert_eq!(
            err,
            "Binance: HTTP 401 Unauthorized: Invalid API-key, IP, or permissions for action."
        );
        let req = &server.await.unwrap()[0];
        assert!(
            req.starts_with("GET /sapi/v1/capital/config/getall?timestamp="),
            "{req}"
        );
        assert!(req.to_lowercase().contains("x-mbx-apikey: mykey123"));
        assert!(!req.contains("MYSECRET456"));
    }

    #[tokio::test]
    async fn no_key_means_no_call_for_keyed_exchanges() {
        let c = CexClient::new(client(), Some("http://127.0.0.1:9".into()), |_| None);
        let err = format!("{:#}", c.coins(Exchange::Bybit).await.unwrap_err());
        assert_eq!(err, "Bybit: cần API key chỉ đọc trong .env");
    }

    #[tokio::test]
    async fn application_errors_are_errors() {
        let (base, _s) = mock(vec![(
            200,
            r#"{"code":"50011","msg":"Too Many Requests","data":[]}"#,
        )])
        .await;
        let c = CexClient::new(client(), Some(base), |_| None);
        let err = format!("{:#}", c.tickers(Exchange::Okx).await.unwrap_err());
        assert_eq!(err, "OKX: Too Many Requests");
    }

    #[tokio::test]
    async fn public_tickers_and_books() {
        let (base, server) = mock(vec![
            (200, r#"{"code":"200000","data":{"ticker":[{"symbol":"BABYDOGE-USDT","buy":"1","sell":"2","volValue":"3"}]}}"#),
            (200, r#"{"bids":[["1","2"]],"asks":[["3","4"]]}"#),
        ])
        .await;
        let c = CexClient::new(client(), Some(base), |_| None);
        assert_eq!(c.tickers(Exchange::Kucoin).await.unwrap().len(), 1);
        assert_eq!(
            c.book(Exchange::Gate, "BABYDOGE", "USDT")
                .await
                .unwrap()
                .bids
                .len(),
            1
        );
        let reqs = server.await.unwrap();
        assert!(reqs[0].starts_with("GET /api/v1/market/allTickers "));
        assert!(
            reqs[1]
                .starts_with("GET /api/v4/spot/order_book?currency_pair=BABYDOGE_USDT&limit=100 ")
        );
    }
}
