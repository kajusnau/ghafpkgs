/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use givc_common::pb::stats::StatsResponse;
use givc_common::query::{QueryResult, VMStatus};
use givc_common::types::{ServiceType, VmType};

use crate::config::TIME_FRAMES;

pub const HOST: &str = "ghaf-host";
pub const GUI_VM: &str = "gui-vm";
pub const ADMIN_VM: &str = "admin-vm";
pub const NET_VM: &str = "net-vm";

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
    Restart,
}

impl Action {
    /// The VM's state once the action has succeeded.
    pub fn result(self) -> State {
        match self {
            Self::Start | Self::Resume | Self::Restart => State::Running,
            Self::Pause => State::Paused,
            Self::Stop => State::Stopped,
        }
    }

    pub fn stops(self) -> bool {
        matches!(self, Self::Stop | Self::Restart)
    }
}

// Past this, assume the state change was missed.
const PENDING_TIMEOUT: Duration = Duration::from_secs(60);

/// An action whose effect `watch()` has not reported yet.
#[derive(Debug)]
pub struct Pending {
    pub vm: String,
    pub action: Action,
    from: State,
    finished: Option<Instant>,
}

impl Pending {
    pub fn new(vm: &Vm, action: Action) -> Self {
        Self {
            vm: vm.name.clone(),
            action,
            from: vm.state,
            finished: None,
        }
    }

    pub fn active(&self, now: Instant) -> bool {
        self.finished
            .is_none_or(|t| now.saturating_duration_since(t) < PENDING_TIMEOUT)
    }

    /// Note that the call succeeded; true if nothing is left to wait for.
    pub fn finish(&mut self, now: Instant) -> bool {
        self.finished = Some(now);
        // A restart that was seen stopping ends when it is seen running.
        self.action == Action::Restart && self.from != State::Stopped
    }

    /// Note the VM's state; true once it reflects the action.
    pub fn observe(&mut self, state: State) -> bool {
        if state == self.from {
            return false;
        }
        if self.action == Action::Restart && state == State::Stopped {
            self.from = State::Stopped;
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub unit: String,
    pub vm: String,
    pub running: bool,
}

impl App {
    /// The GIVC app name: `teams` for `teams@0.service`.
    pub fn name(&self) -> &str {
        self.unit
            .rsplit_once('@')
            .map_or(self.unit.as_str(), |(name, _)| name)
    }
}

pub fn app_from(q: &QueryResult) -> Option<App> {
    if q.service_type != ServiceType::App {
        return None;
    }
    Some(App {
        unit: q.name.clone(),
        vm: q.vm_name.clone()?,
        running: !matches!(q.status, VMStatus::PoweredOff),
    })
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

pub fn grouped(vms: &[Vm]) -> (Vec<&Vm>, Vec<&Vm>) {
    let mut vms: Vec<&Vm> = vms.iter().collect();
    vms.sort_by_key(|v| &v.name);
    vms.into_iter().partition(|v| v.system)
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
        State::Running => vec![Action::Pause, Action::Stop, Action::Restart],
        State::Paused => vec![Action::Resume, Action::Stop, Action::Restart],
    }
}

// Enough to draw past the left edge.
const HISTORY: Duration = Duration::from_secs(TIME_FRAMES[TIME_FRAMES.len() - 1].0 + 20);
const PAGE: u64 = 4096;
const MAX_PROCESSES: usize = 5;
const USER_HZ: f32 = 100.0;
// Shorter windows are too coarse to count cores from 10 ms cycles.
const MIN_CORE_WINDOW: f32 = 0.9;
const LOW_MEMORY: f32 = 0.95;
const LOW_MEMORY_TIME: Duration = Duration::from_secs(30);
// Below this, another low memory spell counts as new.
const LOW_MEMORY_RESET: f32 = 0.9;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// Middle of the interval the sample averages.
    pub at: Instant,
    pub cpu: f32,
    pub mem: Memory,
    /// Bytes per second received and sent.
    pub net: Option<(f32, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Memory {
    pub used: u64,
    /// Includes cache the kernel can drop.
    pub free: u64,
}

impl Memory {
    pub fn total(&self) -> u64 {
        self.used + self.free
    }

    pub fn used_share(&self) -> f32 {
        self.used as f32 / self.total().max(1) as f32
    }
}

#[derive(Debug, Default)]
pub struct Track {
    pub samples: VecDeque<Sample>,
    pub cpus: u32,
    last_cpus: u32,
    pub latest: Option<StatsResponse>,
    pub stale: bool,
    last_poll: Option<Instant>,
    in_flight: Option<Instant>,
    low_memory_since: Option<Instant>,
    low_memory_reported: bool,
}

impl Track {
    pub fn due(&self, now: Instant, interval: Duration) -> bool {
        self.in_flight.is_none()
            && self
                .last_poll
                .is_none_or(|t| now.saturating_duration_since(t) >= interval)
    }

    pub fn start(&mut self, at: Instant) {
        self.in_flight = Some(at);
    }

    // Replies not started at `at` predate a reset.
    pub fn finish(&mut self, at: Instant, host: bool, r: Result<StatsResponse, String>) {
        if self.in_flight != Some(at) {
            return;
        }
        self.in_flight = None;
        // The first delta, or one after a failure, spans an unknown interval.
        let previous = self.last_poll.replace(at).filter(|_| !self.stale);
        self.stale = r.is_err();
        let Ok(s) = r else {
            self.low_memory_since = None;
            return;
        };
        if let Some(previous) = previous {
            self.push(&s, previous, at, host);
        }
        self.latest = Some(s);
    }

    /// The used share, once per spell of memory staying low as of `at`.
    pub fn low_memory(&mut self, at: Instant) -> Option<f32> {
        let since = self.low_memory_since?;
        if self.low_memory_reported || at.saturating_duration_since(since) < LOW_MEMORY_TIME {
            return None;
        }
        self.low_memory_reported = true;
        self.samples.back().map(|s| s.mem.used_share())
    }

    fn note_memory(&mut self, at: Instant, used: f32) {
        if used < LOW_MEMORY {
            self.low_memory_since = None;
        } else {
            self.low_memory_since.get_or_insert(at);
        }
        if used < LOW_MEMORY_RESET {
            self.low_memory_reported = false;
        }
    }

    fn push(&mut self, s: &StatsResponse, previous: Instant, at: Instant, host: bool) {
        let (Some(p), Some(m)) = (&s.process, &s.memory) else {
            return;
        };
        if p.total_cycles == 0 {
            return;
        }
        let elapsed = at.saturating_duration_since(previous);
        let window = s
            .network
            .as_ref()
            .map(|n| n.interval_nanoseconds as f32 / 1e9)
            .filter(|w| *w > 0.0);
        let total = p.total_cycles as f32;
        // The host's total counts guest time twice; nearly all its user time is guest time.
        let counted = if host && window.is_some() {
            total - p.user_cycles as f32
        } else {
            total
        };
        let secs = window.unwrap_or(elapsed.as_secs_f32());
        let cpus = (counted / (secs * USER_HZ)).round() as u32;
        if window.is_none() {
            // Another poller only shortens the delta, so the max is closest.
            self.cpus = self.cpus.max(cpus);
        } else if secs >= MIN_CORE_WINDOW {
            // A stall in the VM can skew one reading.
            if self.cpus == 0 || self.last_cpus == cpus {
                self.cpus = cpus;
            }
            self.last_cpus = cpus;
        }
        let total = match window {
            Some(w) if host && self.cpus > 0 => total.min(self.cpus as f32 * w * USER_HZ),
            _ => total,
        };
        let available = m.available.min(m.total);
        let mem = Memory {
            used: m.total - available,
            free: available,
        };
        self.note_memory(at, mem.used_share());
        self.samples.push_back(Sample {
            at: at.checked_sub(elapsed / 2).unwrap_or(at),
            cpu: ((p.user_cycles + p.sys_cycles) as f32 / total).clamp(0.0, 1.0),
            mem,
            net: s
                .network
                .as_ref()
                .zip(window)
                .map(|(n, w)| (n.received_bytes as f32 / w, n.transmitted_bytes as f32 / w)),
        });
        while self
            .samples
            .front()
            .is_some_and(|s| at.saturating_duration_since(s.at) > HISTORY)
        {
            self.samples.pop_front();
        }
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
    all.truncate(MAX_PROCESSES);
    all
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
    fn system_and_app_vms_each_alphabetical_in_any_state() {
        let vms = vec![
            vm("net-vm", true, State::Running),
            vm("zathura-vm", false, State::Stopped),
            vm("chrome-vm", false, State::Paused),
            vm("gui-vm", true, State::Running),
            vm("comms-vm", false, State::Stopped),
        ];
        let (system, app) = grouped(&vms);
        let names = |v: Vec<&Vm>| v.iter().map(|v| v.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(system), ["gui-vm", "net-vm"]);
        assert_eq!(names(app), ["chrome-vm", "comms-vm", "zathura-vm"]);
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
            [Action::Pause, Action::Stop, Action::Restart]
        );
        assert_eq!(
            actions(&vm("a", false, State::Paused)),
            [Action::Resume, Action::Stop, Action::Restart]
        );
    }

    #[test]
    fn pending_ends_when_the_action_shows() {
        let now = Instant::now();
        let running = vm("a", false, State::Running);
        let mut stop = Pending::new(&running, Action::Stop);
        assert!(stop.active(now + PENDING_TIMEOUT * 3));
        assert!(!stop.observe(State::Running));
        assert!(!stop.finish(now));
        assert!(stop.active(now));
        assert!(!stop.active(now + PENDING_TIMEOUT));
        assert!(stop.observe(State::Stopped));
    }

    #[test]
    fn restart_ends_running_whether_or_not_it_was_seen_stopped() {
        let now = Instant::now();
        let running = vm("a", false, State::Running);
        assert!(Pending::new(&running, Action::Restart).finish(now));
        let mut seen = Pending::new(&running, Action::Restart);
        assert!(!seen.observe(State::Stopped));
        assert!(!seen.finish(now));
        assert!(seen.observe(State::Running));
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

    use givc_common::pb::stats::{
        MemoryStats, NetworkStats, ProcessStat, ProcessStats, StatsResponse,
    };

    fn stats(user: u64, sys: u64, total: u64) -> StatsResponse {
        StatsResponse {
            memory: Some(MemoryStats {
                total: 4 << 30,
                available: 1 << 30,
                free: 1 << 29,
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

    fn feed(t: &mut Track, at: Instant, host: bool, s: StatsResponse) {
        t.start(at);
        t.finish(at, host, Ok(s));
    }

    fn with_net(mut s: StatsResponse, secs: u64) -> StatsResponse {
        s.network = Some(NetworkStats {
            received_bytes: 3000,
            transmitted_bytes: 1000,
            interval_nanoseconds: secs * 1_000_000_000,
        });
        s
    }

    #[test]
    fn track_drops_first_delta_then_samples() {
        let (mut t, t0) = (Track::default(), Instant::now());
        feed(&mut t, t0, false, stats(150, 50, 800));
        assert!(t.samples.is_empty() && t.latest.is_some());
        let at = t0 + Duration::from_secs(2);
        feed(&mut t, at, false, stats(150, 50, 800));
        let s = t.samples[0];
        assert!((s.cpu - 0.25).abs() < 1e-6);
        assert_eq!(s.at, t0 + Duration::from_secs(1));
        assert_eq!((s.mem.used, s.mem.free), (3 << 30, 1 << 30));
        assert_eq!(s.mem.total(), 4 << 30);
        assert_eq!(s.net, None);
        assert_eq!(t.cpus, 4); // 800 jiffies / (2 s * 100 Hz)
        feed(&mut t, at + Duration::from_secs(1), false, stats(0, 0, 0));
        assert_eq!(t.samples.len(), 1);
    }

    #[test]
    fn network_rate_uses_the_agents_window() {
        let (mut t, t0) = (Track::default(), Instant::now());
        feed(&mut t, t0, false, with_net(stats(0, 0, 400), 1));
        let at = t0 + Duration::from_secs(5);
        feed(&mut t, at, false, with_net(stats(0, 0, 800), 2));
        assert_eq!(t.samples[0].net, Some((1500.0, 500.0)));
        assert_eq!(t.cpus, 4);
    }

    #[test]
    fn one_skewed_reading_keeps_the_cpu_count() {
        let (mut t, t0) = (Track::default(), Instant::now());
        let mut counts = Vec::new();
        for (i, total) in [500, 500, 200, 200, 500, 200].into_iter().enumerate() {
            let at = t0 + Duration::from_secs(i as u64);
            feed(&mut t, at, false, with_net(stats(0, 0, total), 1));
            counts.push(t.cpus);
        }
        assert_eq!(counts, [0, 5, 5, 2, 2, 2]);
    }

    #[test]
    fn host_cpu_ignores_double_counted_guest_time() {
        let (mut t, t0) = (Track::default(), Instant::now());
        let s = Duration::from_secs(1);
        feed(&mut t, t0, true, with_net(stats(0, 0, 1200), 1));
        feed(&mut t, t0 + s, true, with_net(stats(0, 0, 1200), 1));
        // 12 cores fully busy running guests.
        feed(&mut t, t0 + s * 2, true, with_net(stats(1200, 0, 2400), 1));
        assert_eq!(t.cpus, 12);
        assert!((t.samples[1].cpu - 1.0).abs() < 1e-6);
    }

    #[test]
    fn low_memory_reports_once_per_lasting_spell() {
        let (mut t, t0) = (Track::default(), Instant::now());
        let mut secs = 0;
        let mut run = |percent: u64, polls: u64| {
            let mut reports = Vec::new();
            for _ in 0..polls {
                let at = t0 + Duration::from_secs(secs);
                secs += 5;
                let mut s = stats(1, 1, 2000);
                let m = s.memory.as_mut().unwrap();
                (m.total, m.available) = (100, 100 - percent);
                feed(&mut t, at, false, s);
                reports.extend(t.low_memory(at));
            }
            reports
        };
        assert!(run(50, 2).is_empty());
        assert!(run(96, 6).is_empty());
        assert!(run(94, 1).is_empty());
        assert_eq!(run(96, 20), [0.96]);
        assert!(run(92, 2).is_empty());
        assert!(run(96, 20).is_empty());
        assert!(run(80, 1).is_empty());
        assert_eq!(run(97, 7), [0.97]);
    }

    #[test]
    fn app_name_drops_the_instance() {
        let app = App {
            unit: "google-chrome@0.service".into(),
            vm: "chrome-vm".into(),
            running: true,
        };
        assert_eq!(app.name(), "google-chrome");
    }

    #[test]
    fn track_ignores_replies_from_before_a_reset() {
        let (mut t, t0) = (Track::default(), Instant::now());
        t.finish(t0, false, Ok(stats(1, 1, 400)));
        assert!(t.latest.is_none());
        t.start(t0);
        assert!(!t.due(t0 + HISTORY, Duration::ZERO));
        t.finish(t0, false, Err("x".into()));
        assert!(t.stale);
        assert!(!t.due(t0 + Duration::from_secs(1), Duration::from_secs(5)));
        assert!(t.due(t0 + Duration::from_secs(5), Duration::from_secs(5)));
    }

    #[test]
    fn delta_after_a_failed_poll_is_dropped() {
        let (mut t, t0) = (Track::default(), Instant::now());
        let s = Duration::from_secs(1);
        feed(&mut t, t0, false, stats(1, 1, 400));
        t.start(t0 + s * 5);
        t.finish(t0 + s * 5, false, Err("x".into()));
        feed(&mut t, t0 + s * 6, false, stats(1, 1, 2400));
        assert!(t.samples.is_empty());
        feed(&mut t, t0 + s * 7, false, stats(1, 1, 400));
        assert_eq!(t.cpus, 4);
    }

    #[test]
    fn track_forgets_old_samples() {
        let (mut t, t0) = (Track::default(), Instant::now());
        for i in 0..100 {
            let at = t0 + Duration::from_secs(5 * i);
            feed(&mut t, at, false, stats(1, 1, 2000));
        }
        assert_eq!(t.samples.len(), 64);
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
}
