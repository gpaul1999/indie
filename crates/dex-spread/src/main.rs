mod config;
mod dex;
mod format;
mod notify;
mod price;
mod scan;
mod spread;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alloy::providers::{DynProvider, Provider, ProviderBuilder};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use futures::future::join_all;

use config::{Config, Token, Venue};
use format::{AssetGroup, Row, render};
use spread::Observation;

/// Read-only monitor of one asset's price spread across DEXes on several EVM chains.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Fetch once, print the table and exit.
    #[arg(long)]
    once: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Scan token lists across chains and DEXes for price deviations.
    Scan(scan::config::ScanArgs),
    /// Scan every `settings.watch_interval_secs` and send each deviation to Telegram
    /// (env TELEGRAM_BOT_TOKEN, TELEGRAM_CHAT_ID). The --config file is re-read every cycle.
    Watch(scan::config::ScanArgs),
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    match args.command {
        Some(Command::Scan(scan_args)) => std::process::exit(run_scan(scan_args).await),
        Some(Command::Watch(scan_args)) => std::process::exit(run_watch(scan_args).await),
        None => {}
    }
    if !args.once {
        eprintln!("watch mode is not implemented yet (User Story 2); running once");
    }

    let mut config = Config::default_config();
    config.apply_rpc_overrides(|key| std::env::var(key).ok());

    let mut providers = BTreeMap::new();
    for (key, chain) in &config.chains {
        let url = chain
            .rpc_url
            .parse()
            .with_context(|| format!("chains.{key}.rpc_url: invalid URL"))?;
        providers.insert(
            key.as_str(),
            ProviderBuilder::new().connect_http(url).erased(),
        );
    }

    let timeout = Duration::from_secs(config.settings.timeout_secs);
    let groups = fetch_all(&config, &providers, timeout).await;
    print!(
        "{}",
        render(&header(), &groups, std::io::stdout().is_terminal())
    );
    Ok(())
}

/// Query every asset × venue concurrently; each query is bounded by `timeout`.
async fn fetch_all(
    config: &Config,
    providers: &BTreeMap<&str, DynProvider>,
    timeout: Duration,
) -> Vec<AssetGroup> {
    let mut groups = Vec::new();
    let mut queries = Vec::new();
    for (asset, tokens) in &config.assets {
        let mut rows = Vec::new();
        for venue in &config.venues {
            let (Some(token), Some(chain)) =
                (tokens.get(&venue.chain), config.chains.get(&venue.chain))
            else {
                continue;
            };
            rows.push(Row {
                venue: format!("{} · {}", venue.name, chain.name),
                pair: format!("{}/{}", token.symbol, chain.quote.symbol),
                observation: Observation::Pending,
            });
            let provider = &providers[venue.chain.as_str()];
            queries.push(query(provider, venue, token, &chain.quote, timeout));
        }
        groups.push(AssetGroup {
            asset: asset.clone(),
            rows,
        });
    }

    let mut results = join_all(queries).await.into_iter();
    for row in groups.iter_mut().flat_map(|g| g.rows.iter_mut()) {
        row.observation = results.next().expect("one result per row");
    }
    groups
}

async fn query(
    provider: &DynProvider,
    venue: &Venue,
    asset: &Token,
    quote: &Token,
    timeout: Duration,
) -> Observation {
    let read = async {
        let Some(pool) = dex::discover_pool(provider, venue, asset, quote).await? else {
            return Ok(None);
        };
        dex::read_price(provider, venue.kind, &pool, asset.decimals, quote.decimals)
            .await
            .map(Some)
    };
    match tokio::time::timeout(timeout, read).await {
        Ok(Ok(Some(price))) => Observation::Fresh {
            price,
            at: Instant::now(),
        },
        Ok(Ok(None)) => Observation::NoPool,
        Ok(Err(e)) => Observation::Unavailable {
            reason: short_reason(&e),
        },
        Err(_) => Observation::Unavailable {
            reason: "timeout".into(),
        },
    }
}

/// First line of the error, at most 60 characters, so the table stays readable.
fn short_reason(e: &anyhow::Error) -> String {
    let text = e.to_string();
    let line = text.lines().next().unwrap_or_default();
    match line.char_indices().nth(60) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_string(),
    }
}

fn header() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        % 86_400;
    format!(
        "Updated {:02}:{:02}:{:02} UTC",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

/// `dex-spread scan` (contracts/cli-scan.md); returns the process exit code.
async fn run_scan(args: scan::config::ScanArgs) -> i32 {
    let (config, lists) = match load_scan_inputs(&args) {
        Ok(inputs) => inputs,
        Err(e) => {
            eprintln!("error: {e:#}");
            return 2;
        }
    };
    let report = scan::run(&config, &lists, |_| {}).await;
    print!(
        "{}",
        scan::report::render_terminal(&report, report.settings.top)
    );
    match write_scan_files(&report) {
        Ok((csv, json)) => println!("Saved {} and {}", csv.display(), json.display()),
        Err(e) => {
            eprintln!("error: cannot write output files: {e:#}");
            return 1;
        }
    }
    if !report
        .chains
        .iter()
        .any(|c| c.status == scan::report::ChainStatus::Ok)
    {
        eprintln!("error: no chain could be scanned");
        return 1;
    }
    0
}

/// Write the CSV and JSON files of a scan into `out_dir` (created if missing); never overwrites.
fn write_scan_files(report: &scan::report::ScanReport) -> Result<(PathBuf, PathBuf)> {
    let dir = &report.settings.out_dir;
    std::fs::create_dir_all(dir).with_context(|| format!("{}", dir.display()))?;
    let (csv, json) = scan::report::unique_paths(dir, report.started_at);
    let create = |path: &PathBuf| {
        File::create_new(path)
            .map(BufWriter::new)
            .with_context(|| format!("{}", path.display()))
    };
    scan::report::write_csv(report, create(&csv)?)?;
    scan::report::write_json(report, create(&json)?)?;
    Ok((csv, json))
}

/// Config (file or built-in) with env and CLI overrides applied and validated, plus the token lists.
fn load_scan_inputs(
    args: &scan::config::ScanArgs,
) -> Result<(scan::config::ScanConfig, Vec<scan::tokens::TokenList>)> {
    let mut config = match &args.config {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("--config {}", path.display()))?;
            scan::config::ScanConfig::from_toml(&text)
                .with_context(|| format!("--config {}", path.display()))?
        }
        None => scan::config::ScanConfig::default_config(),
    };
    config.apply_rpc_overrides(|key| std::env::var(key).ok());
    config.apply_overrides(args)?;
    config.validate()?;
    let lists = if args.token_list.is_empty() {
        scan::tokens::embedded_lists()
    } else {
        args.token_list
            .iter()
            .map(|path| {
                std::fs::read_to_string(path)
                    .map_err(anyhow::Error::from)
                    .and_then(|json| scan::tokens::parse_list(&json))
                    .with_context(|| format!("--token-list {}", path.display()))
            })
            .collect::<Result<_>>()?
    };
    Ok((config, lists))
}

const TELEGRAM_API: &str = "https://api.telegram.org";

/// `dex-spread watch` (specs/003-telegram-watch): runs until killed; returns an exit code only on
/// startup errors (2 = invalid options/config/credentials, 1 = HTTP client could not be built).
async fn run_watch(args: scan::config::ScanArgs) -> i32 {
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let (Some(token), Some(chat_id)) = (env("TELEGRAM_BOT_TOKEN"), env("TELEGRAM_CHAT_ID")) else {
        eprintln!("error: set TELEGRAM_BOT_TOKEN and TELEGRAM_CHAT_ID");
        return 2;
    };
    let (mut config, mut lists) = match load_scan_inputs(&args) {
        Ok(inputs) => inputs,
        Err(e) => {
            eprintln!("error: {e:#}");
            return 2;
        }
    };
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: HTTP client: {e}");
            return 1;
        }
    };
    // Override only for tests or a self-hosted Bot API server.
    let api = env("TELEGRAM_API_URL").unwrap_or_else(|| TELEGRAM_API.to_string());
    let telegram = notify::Telegram::new(client, &api, &token, &chat_id);

    // Messages queue here and go out ≥ 1.1 s apart while the scan keeps running.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(text) = rx.recv().await {
            if let Err(e) = telegram.send(&text).await {
                eprintln!("{e:#}");
            }
            tokio::time::sleep(Duration::from_millis(1100)).await;
        }
    });

    let s = &config.settings;
    let _ = tx.send(format!(
        "dex-spread watch đã chạy: {} chain ({}), {} venue, mỗi {} phút, báo khi lệch ≥ {} và TVL ≥ {} USD hai bên.",
        config.chains.len(),
        config.chains.keys().cloned().collect::<Vec<_>>().join(", "),
        config.venues.len(),
        s.watch_interval_secs / 60,
        format::format_spread(Some(alloy::primitives::U256::from(s.min_spread_bps) * alloy::primitives::U256::from(100u8))),
        format::group_thousands(&s.min_tvl_usd.to_string()),
    ));

    loop {
        let started = Instant::now();
        let report = scan::run(&config, &lists, |batch| {
            for d in &batch {
                let _ = tx.send(notify::format_deviation(d));
            }
        })
        .await;
        let ok = report
            .chains
            .iter()
            .filter(|c| c.status == scan::report::ChainStatus::Ok)
            .count();
        eprintln!(
            "{} cycle done in {}s: {ok}/{} chains ok, {} deviations sent to Telegram",
            scan::report::utc(report.finished_at),
            started.elapsed().as_secs(),
            report.chains.len(),
            report.deviations.len()
        );
        if ok == 0 {
            let _ = tx.send(format!(
                "⚠ dex-spread: không quét được chain nào lúc {} (RPC lỗi?). Job vẫn chạy tiếp.",
                scan::report::utc(report.finished_at)
            ));
        }

        let interval = Duration::from_secs(config.settings.watch_interval_secs);
        tokio::time::sleep(interval.saturating_sub(started.elapsed())).await;
        // Pick up config edits without a restart; keep the last valid config on error.
        match load_scan_inputs(&args) {
            Ok((c, l)) => (config, lists) = (c, l),
            Err(e) => eprintln!("config reload failed, keeping the previous config: {e:#}"),
        }
    }
}
