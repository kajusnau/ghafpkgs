/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */
mod app;
mod config;
mod devices;
pub mod givc;
mod graph;
mod launchers;
pub mod model;

/// Configured memory limits of a ballooned VM, in bytes.
#[derive(Debug, Clone, Copy)]
pub struct Balloon {
    pub max: u64,
    pub base: u64,
}

pub fn run(
    conn: givc::Conn,
    ballooned: std::collections::HashMap<String, Balloon>,
) -> cosmic::iced::Result {
    app::run(conn, ballooned)
}
