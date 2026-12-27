mod config;
mod logging;
mod netlink;
mod scheduler;
mod web;
mod webhook;

use anyhow::Context;
use clap::Parser;
use config::AppConfig;
use netlink::NetlinkMonitor;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use web::AppState;

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    /// Working directory
    #[arg(short = 'd', long)]
    work_dir: Option<PathBuf>,

    /// Config file path
    #[arg(short = 'c', long, default_value = "config.json")]
    config: String,

    /// Web server port
    #[arg(short = 'p', long, default_value_t = 3000)]
    port: u16,

    /// Network interface to monitor (e.g., eth0). If not specified, monitors all interfaces.
    #[arg(short = 'i', long)]
    interface: Option<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    if std::env::var("NO_COLOR").is_err() {
        colored::control::set_override(true);
    }
    if let Some(work_dir) = args.work_dir {
        std::env::set_current_dir(work_dir)?;
    }

    let path = PathBuf::from(args.config);
    let config =
        AppConfig::load(&path).with_context(|| format!("Failed to load {}", path.display()))?;
    let state = Arc::new(AppState::new(path, config, webhook::client()?));
    let interface = args
        .interface
        .as_deref()
        .map(get_interface_index)
        .transpose()?;
    let mut monitor = NetlinkMonitor::default();
    let monitor_loop = async {
        loop {
            if let Err(e) = monitor
                .run(interface, |ip| {
                    state.scheduler.lock().unwrap().observe(ip);
                })
                .await
            {
                let message = format!("Netlink monitor error: {e:#}. Retrying in 5s...");
                eprintln!("{message}");
                state.logs.push("Netlink", "error", message);
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    };
    tokio::select! {
        result = web::start_server(state.clone(), args.port) => result?,
        _ = monitor_loop => {},
        _ = shutdown_signal() => println!("Shutting down..."),
    }
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

fn get_interface_index(name: &str) -> anyhow::Result<u32> {
    let path = format!("/sys/class/net/{}/ifindex", name);
    let content = std::fs::read_to_string(&path)?;
    let index = content.trim().parse()?;
    Ok(index)
}
