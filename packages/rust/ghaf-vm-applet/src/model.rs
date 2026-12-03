/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */

use std::collections::VecDeque;
use std::time::Duration;

use givc_common::pb::stats::StatsResponse;
use givc_common::query::{QueryResult, VMStatus};
use givc_common::types::{ServiceType, VmType};

pub const GUI_VM: &str = "gui-vm";
pub const ADMIN_VM: &str = "admin-vm";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    Paused,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vm {
    pub name: String,
    /// Unit name; stop/pause/resume address the VM by it, start by `name`.
    pub unit: String,
    pub system: bool,
    pub state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start,
    Pause,
    Resume,
    Stop,
}

pub fn vm_from(q: &QueryResult) -> Option<Vm> {
    if q.service_type != ServiceType::VM {
        return None;
    }
    Some(Vm {
        name: q.vm_name.clone()?,
        unit: q.name.clone(),
        system: matches!(q.vm_type, VmType::SysVM | VmType::AdmVM),
        state: match q.status {
            VMStatus::Running => State::Running,
            VMStatus::Paused => State::Paused,
            VMStatus::PoweredOff => State::Stopped,
        },
    })
}

pub fn upsert(vms: &mut Vec<Vm>, vm: Vm) {
    match vms.iter_mut().find(|v| v.unit == vm.unit) {
        Some(v) => *v = vm,
        None => vms.push(vm),
    }
}

pub fn remove(vms: &mut Vec<Vm>, unit: &str) {
    vms.retain(|v| v.unit != unit);
}

pub fn ordered(vms: &[Vm]) -> (Vec<&Vm>, Vec<&Vm>) {
    let (mut live, mut stopped): (Vec<&Vm>, Vec<&Vm>) =
        vms.iter().partition(|v| v.state != State::Stopped);
    live.sort_by(|a, b| (a.name != GUI_VM, &a.name).cmp(&(b.name != GUI_VM, &b.name)));
    stopped.sort_by(|a, b| a.name.cmp(&b.name));
    (live, stopped)
}

pub fn not_running_system(vms: &[Vm]) -> Vec<&str> {
    let mut names: Vec<&str> = vms
        .iter()
        .filter(|v| v.system && v.state != State::Running)
        .map(|v| v.name.as_str())
        .collect();
    names.sort_unstable();
    names
}

pub fn actions(vm: &Vm) -> Vec<Action> {
    // admin-vm serves the GIVC calls these actions use; stopping it locks every VM out.
    if vm.name == GUI_VM || vm.name == ADMIN_VM {
        return Vec::new();
    }
    match vm.state {
        State::Stopped => vec![Action::Start],
        State::Running => vec![Action::Pause, Action::Stop],
        State::Paused => vec![Action::Resume, Action::Stop],
    }
}

pub const HISTORY: usize = 60;
pub const PAGE: u64 = 4096;
const USER_HZ: f64 = 100.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub cpus: u32,
}

/// The agent reports cycle deltas since its previous call, by any client.
pub fn sample(s: &StatsResponse, elapsed: Duration) -> Option<Sample> {
    let p = s.process.as_ref()?;
    let m = s.memory.as_ref()?;
    if p.total_cycles == 0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let cpu = (p.user_cycles + p.sys_cycles) as f32 / p.total_cycles as f32;
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let cpus = (p.total_cycles as f64 / (elapsed.as_secs_f64() * USER_HZ)).round() as u32;
    Some(Sample {
        cpu,
        mem_used: m.total.saturating_sub(m.available),
        mem_total: m.total,
        cpus,
    })
}

#[derive(Debug, Default)]
pub struct History {
    pub samples: VecDeque<Sample>,
    pub cpus: u32,
    primed: bool,
}

impl History {
    pub fn push(&mut self, s: Sample) {
        // The first delta spans an unknown interval since some other caller.
        if !self.primed {
            self.primed = true;
            return;
        }
        // Another poller only shortens the agent's delta, so the max is closest.
        self.cpus = self.cpus.max(s.cpus);
        if self.samples.len() == HISTORY {
            self.samples.pop_front();
        }
        self.samples.push_back(s);
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Cpu,
    Mem,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Proc {
    pub name: String,
    pub cpu: f32,
    pub rss: u64,
}

/// The 5 highest or lowest by `sort`.
pub fn processes(s: &StatsResponse, sort: Sort, descending: bool) -> Vec<Proc> {
    let Some(p) = s.process.as_ref() else {
        return Vec::new();
    };
    // The agent's mem_processes repeats cpu_processes (statsmanager append bug).
    let mut all: Vec<Proc> = Vec::new();
    for x in p.cpu_processes.iter().chain(&p.mem_processes) {
        let proc = Proc {
            name: x.name.clone(),
            cpu: x.user + x.sys,
            rss: x.res_set_size * PAGE,
        };
        if !all.contains(&proc) {
            all.push(proc);
        }
    }
    match sort {
        Sort::Cpu => all.sort_by(|a, b| a.cpu.total_cmp(&b.cpu)),
        Sort::Mem => all.sort_by_key(|p| p.rss),
    }
    if descending {
        all.reverse();
    }
    all.truncate(5);
    all
}

pub fn host_share(vm_frac: f32, vm_cpus: u32, host_cpus: u32) -> f32 {
    if host_cpus == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let r = vm_frac * vm_cpus as f32 / host_cpus as f32;
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vm(name: &str, system: bool, state: State) -> Vm {
        Vm {
            name: name.into(),
            unit: format!("microvm@{name}.service"),
            system,
            state,
        }
    }

    #[test]
    fn gui_vm_first_then_alphabetical_then_stopped() {
        let vms = vec![
            vm("net-vm", true, State::Running),
            vm("zathura-vm", false, State::Stopped),
            vm("chrome-vm", false, State::Paused),
            vm("gui-vm", true, State::Running),
            vm("comms-vm", false, State::Stopped),
        ];
        let (live, stopped) = ordered(&vms);
        let names = |v: Vec<&Vm>| v.iter().map(|v| v.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(live), ["gui-vm", "chrome-vm", "net-vm"]);
        assert_eq!(names(stopped), ["comms-vm", "zathura-vm"]);
    }

    #[test]
    fn gui_vm_has_no_actions_in_any_state() {
        for s in [State::Running, State::Paused, State::Stopped] {
            assert!(actions(&vm(GUI_VM, true, s)).is_empty());
            assert!(actions(&vm(ADMIN_VM, true, s)).is_empty());
        }
    }

    #[test]
    fn actions_follow_state() {
        assert_eq!(actions(&vm("a", false, State::Stopped)), [Action::Start]);
        assert_eq!(
            actions(&vm("a", false, State::Running)),
            [Action::Pause, Action::Stop]
        );
        assert_eq!(
            actions(&vm("a", false, State::Paused)),
            [Action::Resume, Action::Stop]
        );
    }

    #[test]
    fn warning_lists_system_vms_not_running() {
        let vms = vec![
            vm("audio-vm", true, State::Stopped),
            vm("net-vm", true, State::Paused),
            vm("gui-vm", true, State::Running),
            vm("chrome-vm", false, State::Stopped),
        ];
        assert_eq!(not_running_system(&vms), ["audio-vm", "net-vm"]);
    }

    #[test]
    fn upsert_replaces_by_unit_and_remove_drops() {
        let mut vms = vec![vm("a", false, State::Running)];
        upsert(&mut vms, vm("a", false, State::Paused));
        assert_eq!(vms.len(), 1);
        assert_eq!(vms[0].state, State::Paused);
        remove(&mut vms, "microvm@a.service");
        assert!(vms.is_empty());
    }

    use givc_common::pb::stats::{MemoryStats, ProcessStat, ProcessStats, StatsResponse};
    use std::time::Duration;

    fn stats(user: u64, sys: u64, total: u64) -> StatsResponse {
        StatsResponse {
            memory: Some(MemoryStats {
                total: 4 << 30,
                available: 1 << 30,
                free: 0,
                cached: 0,
            }),
            process: Some(ProcessStats {
                user_cycles: user,
                sys_cycles: sys,
                total_cycles: total,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn sample_cpu_and_memory() {
        let s = sample(&stats(150, 50, 800), Duration::from_secs(2)).unwrap();
        assert!((s.cpu - 0.25).abs() < 1e-6);
        assert_eq!(s.mem_used, 3 << 30);
        assert_eq!(s.mem_total, 4 << 30);
        assert_eq!(s.cpus, 4); // 800 jiffies / (2 s * 100 Hz)
    }

    #[test]
    fn sample_without_cycles_is_none() {
        assert!(sample(&stats(0, 0, 0), Duration::from_secs(1)).is_none());
    }

    #[test]
    fn history_drops_first_caps_and_keeps_max_cpus() {
        let s = |cpus| Sample {
            cpu: 0.1,
            mem_used: 1,
            mem_total: 2,
            cpus,
        };
        let mut h = History::default();
        h.push(s(8));
        assert!(h.samples.is_empty());
        h.push(s(4));
        h.push(s(2));
        assert_eq!(h.cpus, 4);
        for _ in 0..100 {
            h.push(s(4));
        }
        assert_eq!(h.samples.len(), HISTORY);
        h.clear();
        assert!(h.samples.is_empty() && h.cpus == 0);
        h.push(s(4));
        assert!(h.samples.is_empty());
    }

    #[test]
    fn processes_merge_dedupe_and_sort() {
        let p = |n: &str, u: f32, rss| ProcessStat {
            name: n.into(),
            user: u,
            sys: 1.0,
            res_set_size: rss,
        };
        let s = StatsResponse {
            process: Some(ProcessStats {
                cpu_processes: vec![p("a", 10.0, 10), p("b", 5.0, 300)],
                mem_processes: vec![p("a", 10.0, 10), p("c", 0.0, 900)],
                ..Default::default()
            }),
            ..Default::default()
        };
        let cpu = processes(&s, Sort::Cpu, true);
        assert_eq!(
            cpu.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert!((cpu[0].cpu - 11.0).abs() < 1e-6);
        let cpu_up = processes(&s, Sort::Cpu, false);
        assert_eq!(
            cpu_up.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["c", "b", "a"]
        );
        let mem = processes(&s, Sort::Mem, true);
        assert_eq!(mem[0].name, "c");
        assert_eq!(mem[0].rss, 900 * PAGE);
    }

    #[test]
    fn processes_take_five_in_either_direction() {
        // CPU rises with i, memory falls with it.
        let p = |i: u64| ProcessStat {
            name: format!("p{i}"),
            #[allow(clippy::cast_precision_loss)]
            user: i as f32,
            res_set_size: 10 - i,
            ..Default::default()
        };
        let s = StatsResponse {
            process: Some(ProcessStats {
                cpu_processes: (1..=7).map(p).collect(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let names = |sort, d| {
            processes(&s, sort, d)
                .into_iter()
                .map(|p| p.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(Sort::Cpu, true), ["p7", "p6", "p5", "p4", "p3"]);
        assert_eq!(names(Sort::Cpu, false), ["p1", "p2", "p3", "p4", "p5"]);
        assert_eq!(names(Sort::Mem, true), ["p1", "p2", "p3", "p4", "p5"]);
        assert_eq!(names(Sort::Mem, false), ["p7", "p6", "p5", "p4", "p3"]);
    }

    #[test]
    fn host_share_scales_by_cores() {
        assert!((host_share(0.5, 4, 16) - 0.125).abs() < 1e-6);
        assert_eq!(host_share(0.5, 4, 0), 0.0);
    }
}
