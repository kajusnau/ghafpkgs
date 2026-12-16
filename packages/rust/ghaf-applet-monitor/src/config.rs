/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */
use cosmic::cosmic_config::{Config, ConfigGet, ConfigSet};

pub const APP_ID: &str = "ae.tii.GhafAppletMonitor";
const VERSION: u64 = 1;
const TIME_FRAME: &str = "time_frame";
const BITS: &str = "bits";

// In seconds, longest last.
pub const TIME_FRAMES: [(u64, &str); 4] =
    [(30, "30 s"), (60, "1 min"), (120, "2 min"), (300, "5 min")];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    Cpu,
    Network,
    Memory,
    Apps,
    Processes,
    SystemVmExit,
    AppVmExit,
    LowMemory,
}

pub const SECTIONS: [Toggle; 5] = [
    Toggle::Cpu,
    Toggle::Network,
    Toggle::Memory,
    Toggle::Apps,
    Toggle::Processes,
];
pub const NOTIFICATIONS: [Toggle; 3] = [Toggle::SystemVmExit, Toggle::AppVmExit, Toggle::LowMemory];

impl Toggle {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Network => "Network",
            Self::Memory => "Memory",
            Self::Apps => "Running apps",
            Self::Processes => "Top processes",
            Self::SystemVmExit => "System VM exits",
            Self::AppVmExit => "App VM exits",
            Self::LowMemory => "VM is low on memory",
        }
    }

    const fn key(self) -> &'static str {
        match self {
            Self::Cpu => "show_cpu",
            Self::Network => "show_network",
            Self::Memory => "show_memory",
            Self::Apps => "show_apps",
            Self::Processes => "show_processes",
            Self::SystemVmExit => "notify_system_vm_exit",
            Self::AppVmExit => "notify_app_vm_exit",
            Self::LowMemory => "notify_low_memory",
        }
    }
}

pub struct Settings {
    store: Option<Config>,
    pub time_frame: u64,
    pub bits: bool,
    off: Vec<Toggle>,
}

impl Settings {
    pub fn load() -> Self {
        let store = Config::new(APP_ID, VERSION)
            .or_else(|e| {
                tracing::warn!("user settings unavailable: {e}");
                Config::system(APP_ID, VERSION)
            })
            .inspect_err(|e| tracing::warn!("system settings unavailable: {e}"))
            .ok();
        Self::from_store(store)
    }

    fn from_store(store: Option<Config>) -> Self {
        let flag = |key, default| {
            store
                .as_ref()
                .and_then(|s| s.get(key).ok())
                .unwrap_or(default)
        };
        let time_frame = store
            .as_ref()
            .and_then(|s| s.get(TIME_FRAME).ok())
            .filter(|t| TIME_FRAMES.iter().any(|(s, _)| s == t))
            .unwrap_or(60);
        let off = SECTIONS
            .iter()
            .chain(&NOTIFICATIONS)
            .copied()
            .filter(|t| !flag(t.key(), *t != Toggle::LowMemory))
            .collect();
        Self {
            time_frame,
            bits: flag(BITS, false),
            off,
            store,
        }
    }

    pub fn on(&self, toggle: Toggle) -> bool {
        !self.off.contains(&toggle)
    }

    pub fn set(&mut self, toggle: Toggle, on: bool) {
        self.off.retain(|t| *t != toggle);
        if !on {
            self.off.push(toggle);
        }
        self.save(toggle.key(), on);
    }

    pub fn set_time_frame(&mut self, secs: u64) {
        self.time_frame = secs;
        self.save(TIME_FRAME, secs);
    }

    pub fn set_bits(&mut self, bits: bool) {
        self.bits = bits;
        self.save(BITS, bits);
    }

    fn save(&self, key: &str, value: impl serde::Serialize) {
        if let Some(Err(e)) = self.store.as_ref().map(|s| s.set(key, value)) {
            tracing::warn!("cannot save {key}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_only_the_changed_setting() {
        let dir = std::env::temp_dir().join(format!("ghaf-applet-monitor-{}", std::process::id()));
        let open = || Config::with_custom_path(APP_ID, VERSION, dir.clone()).ok();
        let mut s = Settings::from_store(open());
        assert!(s.on(Toggle::Cpu) && !s.on(Toggle::LowMemory));
        s.set(Toggle::Cpu, false);
        s.set(Toggle::LowMemory, true);
        let s = Settings::from_store(open());
        assert!(!s.on(Toggle::Cpu) && s.on(Toggle::LowMemory));
        assert!(open().unwrap().get_local::<bool>(BITS).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
