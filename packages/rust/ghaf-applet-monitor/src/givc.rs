/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */
use std::path::PathBuf;
use std::time::Duration;

use cosmic::iced::futures::{SinkExt, Stream, channel::mpsc};
use givc_client::client::{AdminClient, Sysinfo};
use givc_client::endpoint::TlsConfig;
use givc_common::pb::stats::StatsResponse;
use givc_common::query::Event as GivcEvent;

use crate::model::{self, Action, App, Vm};

pub const HOST: &str = "ghaf-host";
const TIMEOUT: Duration = Duration::from_secs(5);
// Starting or resuming a VM can take well over the stats timeout.
const ACT_TIMEOUT: Duration = Duration::from_secs(30);

/// Admin service address and TLS files; hashable so it can key subscriptions.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub struct Conn {
    pub name: String,
    pub addr: String,
    pub port: u16,
    pub tls: Option<(PathBuf, PathBuf, PathBuf)>,
}

impl Conn {
    pub fn client(&self) -> AdminClient {
        let tls = self.tls.as_ref().map(|(ca, cert, key)| {
            (
                self.name.clone(),
                TlsConfig {
                    ca_cert_file_path: ca.clone(),
                    cert_file_path: cert.clone(),
                    key_file_path: key.clone(),
                    tls_name: Some(self.name.clone()),
                },
            )
        });
        AdminClient::new(self.addr.clone(), self.port, tls)
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    Connected(Vec<Vm>, Vec<App>),
    Upsert(Vm),
    App(App),
    Removed(String),
    Disconnected(String),
}

pub fn backoff(prev: Duration) -> Duration {
    (prev * 2).clamp(Duration::from_secs(1), Duration::from_secs(30))
}

pub fn events(conn: &Conn) -> impl Stream<Item = Event> + use<> {
    let conn = conn.clone();
    cosmic::iced::stream::channel(16, async move |mut out: mpsc::Sender<Event>| {
        let mut delay = Duration::ZERO;
        loop {
            let err = match tokio::time::timeout(TIMEOUT, conn.client().watch()).await {
                Ok(Ok(w)) => {
                    delay = Duration::ZERO;
                    let vms = w.initial.iter().filter_map(model::vm_from).collect();
                    let apps = w.initial.iter().filter_map(model::app_from).collect();
                    let _ = out.send(Event::Connected(vms, apps)).await;
                    while let Ok(e) = w.channel.recv().await {
                        let ev = match e {
                            GivcEvent::UnitStatusChanged(q) | GivcEvent::UnitRegistered(q) => {
                                model::vm_from(&q)
                                    .map(Event::Upsert)
                                    .or_else(|| model::app_from(&q).map(Event::App))
                            }
                            GivcEvent::UnitShutdown(q) => Some(Event::Removed(q.name)),
                        };
                        if let Some(ev) = ev {
                            let _ = out.send(ev).await;
                        }
                    }
                    "watch stream closed".to_string()
                }
                Ok(Err(e)) => e.to_string(),
                Err(_) => "watch timed out".to_string(),
            };
            delay = backoff(delay);
            tracing::warn!("Admin service: {err}; reconnecting in {}s", delay.as_secs());
            let _ = out.send(Event::Disconnected(err)).await;
            tokio::time::sleep(delay).await;
        }
    })
}

pub async fn stats(conn: Conn, vm: String) -> Result<StatsResponse, String> {
    match tokio::time::timeout(TIMEOUT, conn.client().get_stats(vm)).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(_) => Err("timed out".into()),
    }
}

pub async fn sysinfo(conn: Conn) -> Option<Sysinfo> {
    tokio::time::timeout(TIMEOUT, conn.client().sysinfo())
        .await
        .ok()?
        .inspect_err(|e| tracing::warn!("System info: {e}"))
        .ok()
}

pub async fn close_app(conn: Conn, unit: String) -> Result<(), String> {
    match tokio::time::timeout(ACT_TIMEOUT, conn.client().stop(unit)).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(_) => Err("timed out".into()),
    }
}

pub async fn act(conn: Conn, vm: Vm, action: Action) -> Result<(), String> {
    if action == Action::Restart {
        Box::pin(act(conn.clone(), vm.clone(), Action::Stop)).await?;
        return Box::pin(act(conn, vm, Action::Start)).await;
    }
    let client = conn.client();
    let call = async {
        match action {
            Action::Start => client.start_vm(vm.name).await.map(|_| ()),
            Action::Pause => client.pause(vm.unit).await,
            Action::Resume => client.resume(vm.unit).await,
            Action::Stop | Action::Restart => client.stop(vm.unit).await,
        }
    };
    match tokio::time::timeout(ACT_TIMEOUT, call).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(_) => Err("timed out".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_to_thirty_seconds() {
        let mut d = Duration::ZERO;
        let mut seen = Vec::new();
        for _ in 0..7 {
            d = backoff(d);
            seen.push(d.as_secs());
        }
        assert_eq!(seen, [1, 2, 4, 8, 16, 30, 30]);
    }
}
