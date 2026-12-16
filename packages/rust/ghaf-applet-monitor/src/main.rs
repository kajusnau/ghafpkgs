/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */
mod app;
mod config;
mod devices;
mod givc;
mod graph;
mod launchers;
mod model;

use std::collections::HashMap;
use std::path::PathBuf;

use clap::Parser;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;

use crate::app::AppletMonitor;
use crate::givc::Conn;

/// In bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Balloon {
    pub max: u64,
    pub base: u64,
}

#[derive(Parser)]
#[command(about = "VM status panel applet for Ghaf")]
struct Args {
    #[arg(long, default_value = model::ADMIN_VM)]
    name: String,
    #[arg(long)]
    addr: String,
    #[arg(long)]
    port: u16,
    #[arg(long, default_value = "/run/givc/ca-cert.pem")]
    cacert: PathBuf,
    #[arg(long, default_value = "/run/givc/cert.pem")]
    cert: PathBuf,
    #[arg(long, default_value = "/run/givc/key.pem")]
    key: PathBuf,
    #[arg(long)]
    notls: bool,
    /// Comma-separated `vm=max:base` (MiB) for VMs that use memory ballooning.
    #[arg(long, value_delimiter = ',', value_parser = parse_balloon)]
    ballooned: Vec<(String, Balloon)>,
    #[arg(long, default_value = "info")]
    loglevel: LevelFilter,
}

fn parse_balloon(s: &str) -> Result<(String, Balloon), String> {
    let err = || format!("expected vm=max:base, got {s}");
    let (vm, mem) = s.split_once('=').ok_or_else(err)?;
    let (max, base) = mem.split_once(':').ok_or_else(err)?;
    let mib = |v: &str| v.parse::<u64>().map(|v| v << 20).map_err(|_| err());
    Ok((
        vm.into(),
        Balloon {
            max: mib(max)?,
            base: mib(base)?,
        },
    ))
}

fn main() -> cosmic::iced::Result {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new(format!(
            "warn,ghaf_applet_monitor={}",
            args.loglevel
        )))
        .without_time()
        .with_ansi(false)
        .init();
    let conn = Conn {
        name: args.name,
        addr: args.addr,
        port: args.port,
        tls: (!args.notls).then_some((args.cacert, args.cert, args.key)),
    };
    let ballooned: HashMap<_, _> = args.ballooned.into_iter().collect();
    cosmic::applet::run::<AppletMonitor>((conn, ballooned))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balloon_limits_parse_from_mib() {
        let limits = Balloon {
            max: 3 << 20,
            base: 1 << 20,
        };
        assert_eq!(parse_balloon("a-vm=3:1"), Ok(("a-vm".into(), limits)));
        for bad in ["", "a-vm", "a-vm=3", "a-vm=x:1"] {
            assert!(parse_balloon(bad).is_err());
        }
    }
}
