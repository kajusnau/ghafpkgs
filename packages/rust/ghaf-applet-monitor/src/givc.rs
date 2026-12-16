/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use cosmic::iced::futures::{SinkExt, Stream, channel::mpsc};
use givc_client::client::{AdminClient, Sysinfo};
use givc_client::endpoint::TlsConfig;
use givc_common::pb::stats::StatsResponse;
use givc_common::query::{Event as GivcEvent, QueryResult};

use crate::model::{self, Action, App, Vm};

const TIMEOUT: Duration = Duration::from_secs(5);
// Starting or resuming a VM can take well over the stats timeout.
const ACT_TIMEOUT: Duration = Duration::from_secs(30);
// A stop returns when the unit has stopped; systemd may give it 95 s.
const STOP_TIMEOUT: Duration = Duration::from_secs(120);

// Hashable so it can key subscriptions.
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

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Connected(Vec<Vm>, Vec<App>),
    Upsert(Vm),
    App(App),
    Removed(String),
    Disconnected(String),
}

fn event(q: &QueryResult) -> Option<Event> {
    model::vm_from(q)
        .map(Event::Upsert)
        .or_else(|| model::app_from(q).map(Event::App))
}

async fn call<T, E: ToString>(
    limit: Duration,
    reply: impl Future<Output = Result<T, E>>,
) -> Result<T, String> {
    match tokio::time::timeout(limit, reply).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(_) => Err("timed out".into()),
    }
}

fn backoff(prev: Duration) -> Duration {
    (prev * 2).clamp(Duration::from_secs(1), Duration::from_secs(30))
}

pub fn events(conn: &Conn) -> impl Stream<Item = Event> + use<> {
    let conn = conn.clone();
    cosmic::iced::stream::channel(16, async move |mut out: mpsc::Sender<Event>| {
        let mut delay = Duration::ZERO;
        loop {
            let err = match call(TIMEOUT, conn.client().watch()).await {
                Ok(w) => {
                    delay = Duration::ZERO;
                    let vms = w.initial.iter().filter_map(model::vm_from).collect();
                    let apps = w.initial.iter().filter_map(model::app_from).collect();
                    let _ = out.send(Event::Connected(vms, apps)).await;
                    // GIVC repeats unchanged states every 5 s.
                    let mut last: HashMap<_, _> = w
                        .initial
                        .iter()
                        .filter_map(|q| Some((q.name.clone(), event(q)?)))
                        .collect();
                    while let Ok(e) = w.channel.recv().await {
                        let ev = match e {
                            GivcEvent::UnitStatusChanged(q) | GivcEvent::UnitRegistered(q) => {
                                event(&q).filter(|ev| {
                                    last.insert(q.name.clone(), ev.clone()).as_ref() != Some(ev)
                                })
                            }
                            GivcEvent::UnitShutdown(q) => {
                                last.remove(&q.name);
                                Some(Event::Removed(q.name))
                            }
                        };
                        if let Some(ev) = ev {
                            let _ = out.send(ev).await;
                        }
                    }
                    "watch stream closed".to_string()
                }
                Err(e) => e,
            };
            delay = backoff(delay);
            tracing::warn!("Admin service: {err}; reconnecting in {}s", delay.as_secs());
            let _ = out.send(Event::Disconnected(err)).await;
            tokio::time::sleep(delay).await;
        }
    })
}

pub async fn stats(conn: Conn, vm: String) -> Result<StatsResponse, String> {
    call(TIMEOUT, conn.client().get_stats(vm)).await
}

pub async fn sysinfo(conn: Conn) -> Option<Sysinfo> {
    call(TIMEOUT, conn.client().sysinfo())
        .await
        .inspect_err(|e| tracing::warn!("System info: {e}"))
        .ok()
}

pub async fn stop(conn: Conn, unit: String) -> Result<(), String> {
    call(STOP_TIMEOUT, conn.client().stop(unit)).await
}

async fn start(conn: Conn, vm: String) -> Result<(), String> {
    call(ACT_TIMEOUT, conn.client().start_vm(vm)).await?;
    Ok(())
}

pub async fn act(conn: Conn, vm: Vm, action: Action) -> Result<(), String> {
    match action {
        Action::Start => start(conn, vm.name).await,
        Action::Pause => call(ACT_TIMEOUT, conn.client().pause(vm.unit)).await,
        Action::Resume => call(ACT_TIMEOUT, conn.client().resume(vm.unit)).await,
        Action::Stop => stop(conn, vm.unit).await,
        Action::Restart => {
            stop(conn.clone(), vm.unit).await?;
            start(conn, vm.name).await
        }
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
