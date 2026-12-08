/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */
use std::collections::HashMap;
use std::time::{Duration, Instant};

use cosmic::app::Core;
use cosmic::applet::{menu_button, padded_control};
use cosmic::iced::advanced::text::Wrapping;
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::futures::future::join_all;
use cosmic::iced::platform_specific::shell::commands::popup::{destroy_popup, get_popup};
use cosmic::iced::{Length, Limits, Subscription, window};
use cosmic::widget::{self, divider, icon};
use cosmic::{Application, Element, Task};

use givc_common::pb::stats::{StatsResponse, SysinfoResponse};

use crate::Balloon;

use crate::config::{self, NOTIFICATIONS, SECTIONS, Settings, TIME_FRAMES, Toggle};
use crate::devices;
use crate::givc::{self, Conn, HOST};
use crate::graph::{DONUT_SIZE, Line, Plot, ThemeColor, donut};
use crate::launchers::{self, Launchers};
use crate::model::{self, ADMIN_VM, Action, App, GUI_VM, NET_VM, Sort, State, Track, Vm};

const ICON: &str = "computer-symbolic";
const ICON_WARNING: &str = "dialog-warning-symbolic";
const POPUP_WIDTH: f32 = 420.0;
// The popup fits its content up to this. Live data must not change the content's
// height: a resize flashes the panel.
const POPUP_MAX_HEIGHT: f32 = 800.0;
const LIVE_POLL: Duration = Duration::from_secs(1);
const BACKGROUND_POLL: Duration = Duration::from_secs(5);
// Lets a poll follow a tick that fires slightly early.
const POLL_SLACK: Duration = Duration::from_millis(200);
const POPUP_PADDING: u16 = 10;
const ICON_SPACING: u16 = 12;
const ICON_BOX: f32 = 24.0;
const ICON_SIZE: u16 = 24;
const SECONDARY_ALPHA: f32 = 0.7;
const TYPE_TIP: [&[&str]; 2] = [
    &[
        "System VMs run core parts of Ghaf: networking, audio, the desktop, VM management.",
        "Stopping one disables that part for every app.",
    ],
    &[
        "App VMs each run one application or a group of applications in isolation.",
        "Stopping one only closes those apps.",
    ],
];
const TYPE_ICON_SIZE: u16 = 16;
const TYPE_TIP_WIDTH: f32 = 300.0;
const GUI_VM_TIP: &str = "gui-vm cannot be controlled from here";
const ADMIN_VM_TIP: &str = "admin-vm runs the VM controls and cannot be controlled from here";
const UNREACHABLE: &str = "Cannot reach admin service";
const DOT_SIZE: f32 = 10.0;
const CHEVRON_SIZE: u16 = 16;
const GRAPH_HEIGHT: f32 = 72.0;
const LABEL_WIDTH: f32 = 112.0;
const TIME_MENU_WIDTH: f32 = 100.0;
const AXIS_SIZE: f32 = 10.0;
const LEGEND_DOT: f32 = 8.0;
const LEGEND_LABEL_WIDTH: f32 = 52.0;
// Keeps an idle network graph from magnifying a few stray bytes.
const MIN_NET_TOP: f32 = 1024.0;
const CPU_ICON: &[u8] = include_bytes!("../data/cpu-symbolic.svg");
const NETWORK_ICON: &[u8] = include_bytes!("../data/network-symbolic.svg");
const SETTINGS_ICON: &[u8] = include_bytes!("../data/settings-symbolic.svg");
const MEMORY_ICON: &[u8] = include_bytes!("../data/memory-symbolic.svg");
const SORT_ICON_SIZE: u16 = 12;
const ACTION_ICON_SIZE: u16 = 16;
// Leaves the VM list wide enough for its names.
const ACTION_PADDING: u16 = 6;
const GRID_ALPHA: f32 = 0.12;
const FREE_ALPHA: f32 = 0.2;
const DISABLED_ALPHA: f32 = 0.35;
// About six menu rows; the list scrolls beyond that.
const MENU_HEIGHT: f32 = 230.0;
const GIB: u64 = 1 << 30;
const APP_ICON_SIZE: u16 = 20;
const APP_ROW_HEIGHT: f32 = 28.0;
const MAX_APP_ROWS: usize = 4;
const SETTING_HEIGHT: f32 = 32.0;
const UNITS: &[&str] = &["bytes", "bits"];
const NOTIFICATION_TIMEOUT_MS: u32 = 10_000;
// Every VM exits at shutdown; by then the admin service is gone too.
const EXIT_NOTIFY_DELAY: Duration = Duration::from_secs(3);

pub fn run(conn: Conn, ballooned: HashMap<String, Balloon>) -> cosmic::iced::Result {
    cosmic::applet::run::<AppletMonitor>((conn, ballooned))
}

#[derive(Debug, Clone)]
pub enum Message {
    TogglePopup,
    PopupClosed(window::Id),
    Givc(givc::Event),
    ToggleMenu,
    CloseMenu,
    Select(String),
    Act(Action),
    Confirm(Action),
    CancelConfirm,
    ConfirmExpired(Instant),
    CloseApp(String),
    AppClosed(String, Result<(), String>),
    Exited(String),
    Sysinfo(Option<SysinfoResponse>),
    ShowSettings(bool),
    Set(Toggle, bool),
    Acted(Result<(), String>),
    Tick,
    Stats(Instant, Vec<(String, Result<StatsResponse, String>)>),
    SortBy(Sort),
    ToggleProcesses,
    ToggleTimeMenu,
    CloseTimeMenu,
    TimeFrame(u64),
    Bits(bool),
    Hover(Option<Hover>),
    Network(Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hover {
    Time,
    Network,
    Memory,
}

// An action issued and not yet reflected by watch().
struct Pending {
    vm: String,
    action: Action,
    from: State,
    since: Instant,
}

// Past this, assume the state change was missed and unlock the VM.
const PENDING_TIMEOUT: Duration = Duration::from_secs(60);
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(5);
// Fits the confirmation, so showing it moves nothing.
const KIND_HEIGHT: f32 = 20.0;
const SPINNER_SIZE: f32 = 24.0;

pub struct AppletMonitor {
    core: Core,
    conn: Conn,
    ballooned: HashMap<String, Balloon>,
    popup: Option<window::Id>,
    vms: Vec<Vm>,
    apps: Vec<App>,
    closing: Vec<String>,
    launchers: Launchers,
    sysinfo: Option<SysinfoResponse>,
    connected: bool,
    conn_error: Option<String>,
    selected: String,
    menu_open: bool,
    confirm: Option<(Action, Instant)>,
    busy: bool,
    pending: Option<Pending>,
    action_error: Option<String>,
    tracks: HashMap<String, Track>,
    settings: Settings,
    processor: Option<String>,
    network: Option<String>,
    time_menu_open: bool,
    settings_open: bool,
    show_processes: bool,
    hover: Option<Hover>,
    sort: Sort,
    descending: bool,
}

impl Application for AppletMonitor {
    type Executor = cosmic::SingleThreadExecutor;
    type Flags = (Conn, HashMap<String, Balloon>);
    type Message = Message;
    const APP_ID: &'static str = config::APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }
    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, (conn, ballooned): Self::Flags) -> (Self, Task<cosmic::Action<Message>>) {
        (
            Self {
                core,
                conn,
                ballooned,
                popup: None,
                vms: Vec::new(),
                apps: Vec::new(),
                closing: Vec::new(),
                launchers: launchers::load(),
                sysinfo: None,
                connected: false,
                conn_error: None,
                selected: GUI_VM.into(),
                menu_open: false,
                confirm: None,
                busy: false,
                pending: None,
                action_error: None,
                tracks: HashMap::new(),
                settings: Settings::load(),
                processor: devices::processor(),
                network: None,
                time_menu_open: false,
                settings_open: false,
                show_processes: false,
                hover: None,
                sort: Sort::Cpu,
                descending: true,
            },
            Task::none(),
        )
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    fn view(&self) -> Element<'_, Message> {
        let down = model::not_running_system(&self.vms);
        let icon = if !self.connected || !down.is_empty() {
            ICON_WARNING
        } else {
            ICON
        };
        self.core
            .applet
            .icon_button(icon)
            .on_press_down(Message::TogglePopup)
            .into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if self.popup != Some(id) {
            return widget::text("").into();
        }
        let mut content = widget::column::with_capacity(5);
        if self.settings_open {
            content = content.push(self.settings_view());
        } else if self.connected {
            let down = model::not_running_system(&self.vms);
            if !down.is_empty() {
                content = content.push(padded_control(
                    widget::row::with_capacity(2)
                        .push(row_icon(ICON_WARNING))
                        .push(widget::text::body(format!(
                            "Not running: {}",
                            down.join(", ")
                        )))
                        .spacing(ICON_SPACING)
                        .align_y(Vertical::Center),
                ));
            }
            content = content.push(self.header());
            if self.host_selected() {
                content = content.push(self.stats_view());
            } else if let Some(vm) = self.selected_vm() {
                if let Some(e) = &self.action_error {
                    content = content.push(padded_control(widget::text::caption(e.as_str())));
                }
                if let Some(a) = self.selected_transition() {
                    content = content.push(padded_control(
                        widget::row::with_capacity(2)
                            .push(widget::progress_bar::indeterminate_circular().size(SPINNER_SIZE))
                            .push(widget::text::body(format!(
                                "{} is {}",
                                vm.name,
                                transition_name(a)
                            )))
                            .spacing(ICON_SPACING)
                            .align_y(Vertical::Center),
                    ));
                } else if vm.state != State::Running {
                    content = content.push(padded_control(widget::text::body(format!(
                        "{} is {}",
                        vm.name,
                        state_name(vm.state).to_lowercase()
                    ))));
                } else {
                    content = content.push(self.stats_view());
                }
            }
        } else {
            content = content.push(padded_control(widget::text::body(format!(
                "{UNREACHABLE}. Retrying…"
            ))));
            if let Some(e) = &self.conn_error {
                content = content.push(padded_control(Element::from(secondary_caption(e.clone()))));
            }
        }

        self.core
            .applet
            .popup_container(content.padding([POPUP_PADDING, 0]))
            // popup_container caps its autosize at one 360 px column.
            .limits(
                Limits::NONE
                    .min_width(POPUP_WIDTH)
                    .max_width(POPUP_WIDTH)
                    .max_height(POPUP_MAX_HEIGHT),
            )
            .into()
    }

    fn update(&mut self, message: Message) -> Task<cosmic::Action<Message>> {
        match message {
            Message::TogglePopup => {
                if let Some(p) = self.popup.take() {
                    return destroy_popup(p);
                }
                let new_id = window::Id::unique();
                self.popup = Some(new_id);
                let mut popup_settings = self.core.applet.get_popup_settings(
                    self.core.main_window_id().unwrap(),
                    new_id,
                    None,
                    None,
                    None,
                );
                popup_settings.positioner.size_limits = Limits::NONE
                    .min_width(POPUP_WIDTH)
                    .max_width(POPUP_WIDTH)
                    .max_height(POPUP_MAX_HEIGHT);
                self.select(self.selected.clone());
                self.fall_back();
                self.menu_open = false;
                self.time_menu_open = false;
                self.show_processes = false;
                self.settings_open = false;
                return Task::batch([
                    get_popup(popup_settings),
                    self.poll(),
                    Task::perform(devices::network(), |n| {
                        cosmic::Action::App(Message::Network(n))
                    }),
                    Task::perform(givc::sysinfo(self.conn.clone()), |i| {
                        cosmic::Action::App(Message::Sysinfo(i))
                    }),
                ]);
            }
            Message::PopupClosed(id) => {
                if self.popup == Some(id) {
                    self.popup = None;
                }
            }
            Message::Givc(givc::Event::Connected(vms, apps)) => {
                let exits: Vec<_> = vms.iter().map(|vm| self.notify_exit(vm)).collect();
                self.vms = vms;
                self.apps = apps;
                self.connected = true;
                self.conn_error = None;
                self.fall_back();
                self.drop_stopped();
                return Task::batch(exits.into_iter().chain([self.poll()]));
            }
            Message::Givc(givc::Event::Upsert(vm)) => {
                if self
                    .selected_vm()
                    .is_some_and(|v| v.unit == vm.unit && v.state != vm.state)
                {
                    self.action_error = None;
                }
                let exit = self.notify_exit(&vm);
                if let Some(p) = self
                    .pending
                    .as_mut()
                    .filter(|p| p.vm == vm.name && p.from != vm.state)
                {
                    if p.action == Action::Restart && vm.state == State::Stopped {
                        p.from = State::Stopped;
                    } else {
                        self.pending = None;
                    }
                }
                model::upsert(&mut self.vms, vm);
                self.drop_stopped();
                return exit;
            }
            Message::Givc(givc::Event::App(app)) => {
                self.apps.retain(|a| a.unit != app.unit);
                self.apps.push(app);
            }
            Message::Givc(givc::Event::Removed(unit)) => {
                model::remove(&mut self.vms, &unit);
                self.apps.retain(|a| a.unit != unit);
                self.fall_back();
                self.drop_stopped();
            }
            Message::Givc(givc::Event::Disconnected(e)) => {
                self.connected = false;
                self.conn_error = Some(e);
            }
            Message::ToggleMenu => self.menu_open = !self.menu_open,
            Message::CloseMenu => self.menu_open = false,
            Message::Select(name) => {
                self.select(name);
                self.menu_open = false;
                return self.poll();
            }
            Message::Act(a @ (Action::Stop | Action::Restart)) => {
                if self.allowed(a) {
                    let asked = Instant::now();
                    self.confirm = Some((a, asked));
                    return Task::perform(tokio::time::sleep(CONFIRM_TIMEOUT), move |()| {
                        cosmic::Action::App(Message::ConfirmExpired(asked))
                    });
                }
            }
            Message::Act(a) | Message::Confirm(a) => return self.act(a),
            Message::CancelConfirm => self.confirm = None,
            Message::ConfirmExpired(asked) => {
                self.confirm = self.confirm.filter(|(_, at)| *at != asked);
            }
            Message::CloseApp(unit) => {
                self.action_error = None;
                self.closing.push(unit.clone());
                return Task::perform(givc::close_app(self.conn.clone(), unit.clone()), move |r| {
                    cosmic::Action::App(Message::AppClosed(unit.clone(), r))
                });
            }
            Message::AppClosed(unit, r) => {
                self.closing.retain(|u| *u != unit);
                match r {
                    Ok(()) => self.apps.retain(|a| a.unit != unit),
                    Err(e) => self.action_error = Some(e),
                }
            }
            Message::Exited(vm) if self.connected => return notify(format!("{vm} exited")),
            Message::Exited(_) => {}
            Message::Sysinfo(i) => self.sysinfo = i.or(self.sysinfo.take()),
            Message::ShowSettings(open) => {
                self.settings_open = open;
                self.hover = None;
            }
            Message::Set(toggle, on) => self.settings.set(toggle, on),
            Message::Acted(r) => {
                self.busy = false;
                // A restart that was seen stopping ends when it is seen running.
                if r.is_err()
                    || self
                        .pending
                        .as_ref()
                        .is_some_and(|p| p.action == Action::Restart && p.from != State::Stopped)
                {
                    self.pending = None;
                }
                self.action_error = r.err();
            }
            Message::Tick => return self.poll(),
            Message::Stats(at, replies) => {
                let mut low = Vec::new();
                for (vm, r) in replies {
                    let Some(t) = self.tracks.get_mut(&vm) else {
                        continue;
                    };
                    t.finish(at, vm == HOST, r);
                    if vm != HOST
                        && self.settings.on(Toggle::LowMemory)
                        && let Some(used) = t.low_memory(at)
                    {
                        // Rounding down keeps 99.9% from reading as completely full.
                        let percent = (used * 100.0).floor();
                        low.push(notify(format!("{vm} is low on memory ({percent}% used)")));
                    }
                }
                return Task::batch(low);
            }
            Message::ToggleProcesses => self.show_processes = !self.show_processes,
            Message::ToggleTimeMenu => self.time_menu_open = !self.time_menu_open,
            Message::CloseTimeMenu => self.time_menu_open = false,
            Message::TimeFrame(t) => {
                self.settings.set_time_frame(t);
                self.time_menu_open = false;
            }
            Message::Bits(bits) => self.settings.set_bits(bits),
            Message::Hover(h) => self.hover = h,
            Message::Network(n) => self.network = n,
            Message::SortBy(s) => {
                self.descending = s != self.sort || !self.descending;
                self.sort = s;
            }
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let watch = Subscription::run_with(self.conn.clone(), givc::events).map(Message::Givc);
        if self.connected {
            let interval = if self.popup.is_some() {
                LIVE_POLL
            } else {
                BACKGROUND_POLL
            };
            Subscription::batch([
                watch,
                cosmic::iced::time::every(interval).map(|_| Message::Tick),
            ])
        } else {
            watch
        }
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }
}

impl AppletMonitor {
    fn host_selected(&self) -> bool {
        self.selected == HOST
    }

    /// The selected VM, or gui-vm once the selected one has disappeared.
    fn selected_vm(&self) -> Option<&Vm> {
        if self.host_selected() {
            return None;
        }
        self.vms
            .iter()
            .find(|v| v.name == self.selected)
            .or_else(|| self.vms.iter().find(|v| v.name == GUI_VM))
    }

    // The actions check is what keeps gui-vm inert should a message arrive for it.
    fn allowed(&self, action: Action) -> bool {
        self.connected
            && !self.busy
            && self.transition().is_none()
            && self
                .selected_vm()
                .is_some_and(|vm| model::actions(vm).contains(&action))
    }

    fn transition(&self) -> Option<Action> {
        self.pending
            .as_ref()
            .filter(|p| p.since.elapsed() < PENDING_TIMEOUT)
            .map(|p| p.action)
    }

    fn selected_transition(&self) -> Option<Action> {
        self.pending
            .as_ref()
            .filter(|p| p.vm == self.selected)
            .and_then(|_| self.transition())
    }

    fn select(&mut self, name: String) {
        self.selected = name;
        self.confirm = None;
        self.action_error = None;
        self.hover = None;
    }

    fn notify_exit(&self, vm: &Vm) -> Task<cosmic::Action<Message>> {
        let toggle = if vm.system {
            Toggle::SystemVmExit
        } else {
            Toggle::AppVmExit
        };
        let was_up = self
            .vms
            .iter()
            .any(|v| v.unit == vm.unit && v.state != State::Stopped);
        let requested = self
            .pending
            .as_ref()
            .is_some_and(|p| p.vm == vm.name && matches!(p.action, Action::Stop | Action::Restart));
        if vm.state != State::Stopped || !was_up || requested || !self.settings.on(toggle) {
            return Task::none();
        }
        let name = vm.name.clone();
        Task::perform(tokio::time::sleep(EXIT_NOTIFY_DELAY), move |()| {
            cosmic::Action::App(Message::Exited(name.clone()))
        })
    }

    /// Forget the stats and apps of VMs that no longer run, so a restart begins afresh.
    fn drop_stopped(&mut self) {
        let vms = &self.vms;
        // GIVC keeps listing the apps of a VM that died.
        self.apps.retain(|a| {
            !vms.iter()
                .any(|v| v.name == a.vm && v.state == State::Stopped)
        });
        self.tracks.retain(|name, _| {
            name == HOST
                || vms
                    .iter()
                    .any(|v| v.name == *name && v.state == State::Running)
        });
    }

    fn fall_back(&mut self) {
        if self.selected != GUI_VM
            && !self.host_selected()
            && !self.vms.iter().any(|v| v.name == self.selected)
        {
            self.select(GUI_VM.into());
        }
    }

    fn poll(&mut self) -> Task<cosmic::Action<Message>> {
        // The agent's deltas span call to call, so time the call, not its reply.
        let at = Instant::now();
        let changing = self
            .pending
            .as_ref()
            .filter(|_| self.transition().is_some())
            .map(|p| p.vm.as_str());
        let mut due = Vec::new();
        for name in self
            .vms
            .iter()
            .filter(|v| v.state == State::Running && changing != Some(&v.name))
            .map(|v| v.name.as_str())
            .chain([HOST])
        {
            let interval = if self.popup.is_some() && name == self.selected {
                LIVE_POLL
            } else {
                BACKGROUND_POLL
            };
            let track = self.tracks.entry(name.into()).or_default();
            if track.due(at, interval.saturating_sub(POLL_SLACK)) {
                track.start(at);
                due.push(name.to_string());
            }
        }
        // Every message redraws the popup, so the other VMs share one.
        let (shown, others): (Vec<_>, Vec<_>) =
            due.into_iter().partition(|name| *name == self.selected);
        Task::batch(
            [shown, others]
                .into_iter()
                .filter(|names| !names.is_empty())
                .map(|names| {
                    let calls = names.into_iter().map(|name| {
                        let call = givc::stats(self.conn.clone(), name.clone());
                        async move { (name, call.await) }
                    });
                    Task::perform(join_all(calls), move |replies| {
                        cosmic::Action::App(Message::Stats(at, replies))
                    })
                }),
        )
    }

    fn act(&mut self, action: Action) -> Task<cosmic::Action<Message>> {
        if !self.allowed(action) {
            return Task::none();
        }
        let Some(vm) = self.selected_vm().cloned() else {
            return Task::none();
        };
        self.busy = true;
        self.confirm = None;
        self.action_error = None;
        self.pending = Some(Pending {
            vm: vm.name.clone(),
            action,
            from: vm.state,
            since: Instant::now(),
        });
        if matches!(action, Action::Pause | Action::Stop | Action::Restart) {
            self.tracks.remove(&vm.name);
        }
        Task::perform(givc::act(self.conn.clone(), vm, action), |r| {
            cosmic::Action::App(Message::Acted(r))
        })
    }

    fn header(&self) -> Element<'_, Message> {
        let dropdown = widget::responsive(move |size| self.dropdown(size.width))
            .width(Length::Fill)
            .height(Length::Shrink);
        let Some(vm) = self.selected_vm() else {
            let mut column = widget::column::with_capacity(2)
                .push(dropdown)
                .spacing(cosmic::theme::spacing().space_xxs);
            if self.host_selected() {
                column = column.push(secondary_caption("System-wide resource usage".into()));
            }
            return padded_control(column).into();
        };

        let middle = if vm.state == State::Paused {
            Action::Resume
        } else {
            Action::Pause
        };
        let confirm = self.confirm.filter(|(a, _)| self.allowed(*a));
        let buttons = [Action::Start, middle, Action::Stop, Action::Restart].map(|a| {
            let allowed = self.allowed(a);
            let button =
                widget::button::custom(tinted_icon(action_icon(a), ACTION_ICON_SIZE, allowed))
                    .class(cosmic::theme::Button::Icon)
                    .padding(ACTION_PADDING)
                    .on_press_maybe(allowed.then_some(Message::Act(a)));
            // A tooltip would cover the confirmation.
            if confirm.is_some() {
                return button.into();
            }
            let tip = if vm.name == GUI_VM {
                GUI_VM_TIP
            } else if vm.name == ADMIN_VM {
                ADMIN_VM_TIP
            } else {
                action_name(a)
            };
            widget::tooltip(
                button,
                widget::text::body(tip),
                widget::tooltip::Position::Bottom,
            )
            .into()
        });

        let kind = match confirm {
            Some((action, _)) => confirmation(action, &vm.name),
            None => vm_kind(vm.system),
        };
        padded_control(
            widget::column::with_capacity(2)
                .push(
                    widget::row::with_capacity(5)
                        .push(dropdown)
                        .extend(buttons)
                        .spacing(cosmic::theme::spacing().space_xxs)
                        .align_y(Vertical::Center),
                )
                .push(widget::container(kind).center_y(Length::Fixed(KIND_HEIGHT)))
                .spacing(cosmic::theme::spacing().space_xxs),
        )
        .into()
    }

    fn dropdown(&self, width: f32) -> Element<'_, Message> {
        let (dot, name, state) = if self.host_selected() {
            (None, "Host", "System total")
        } else if let Some(vm) = self.selected_vm() {
            let state = self
                .selected_transition()
                .map_or(state_name(vm.state), transition_label);
            (Some(status_dot(vm.state)), vm.name.as_str(), state)
        } else {
            (None, "No virtual machines", "")
        };
        let dropdown = widget::button::custom(
            widget::row::with_capacity(4)
                .push_maybe(dot)
                .push(
                    widget::text::body(name)
                        .class(cosmic::theme::Text::Custom(name_text))
                        .width(Length::Fill),
                )
                .push(secondary_caption(state.into()))
                .push(icon::from_name("go-down-symbolic").size(CHEVRON_SIZE))
                .spacing(cosmic::theme::spacing().space_xs)
                .align_y(Vertical::Center),
        )
        .class(restyle(
            || cosmic::theme::Button::MenuItem,
            round_corners,
            round_corners,
        ))
        .width(Length::Fixed(width))
        .on_press(Message::ToggleMenu);
        let mut popover = widget::popover(dropdown)
            .position(widget::popover::Position::Bottom)
            .on_close(Message::CloseMenu);
        if self.menu_open {
            popover = popover.popup(self.menu(width));
        }

        popover.into()
    }

    fn stats_view(&self) -> Element<'_, Message> {
        let track = self
            .tracks
            .get(self.selected_vm().map_or(HOST, |v| v.name.as_str()));
        let mut title = widget::row::with_capacity(3)
            .push(
                widget::column::with_capacity(2)
                    .push(heading("Resource usage"))
                    .push(self.time_frame())
                    .width(Length::Fill),
            )
            .spacing(cosmic::theme::spacing().space_xs)
            .align_y(Vertical::Center);
        if track.is_some_and(|t| t.stale) {
            title = title.push(secondary_caption("stale".into()));
        }
        title = title.push(widget::tooltip(
            widget::button::custom(embedded_icon(SETTINGS_ICON))
                .class(cosmic::theme::Button::Icon)
                .padding(cosmic::theme::spacing().space_xxs)
                .on_press(Message::ShowSettings(true)),
            widget::text::body("Settings"),
            widget::tooltip::Position::Bottom,
        ));

        let host = self.host_selected();
        let on = |t| self.settings.on(t);
        let sections = [
            on(Toggle::Cpu).then(|| self.cpu_row(track)),
            (on(Toggle::Network) && !host)
                .then(|| self.network_row(track))
                .flatten(),
            on(Toggle::Memory).then(|| self.memory_row(track)),
            on(Toggle::Apps).then(|| self.running_apps()).flatten(),
            (on(Toggle::Processes) && !host).then(|| self.processes(track)),
            host.then(|| self.system_info()),
        ];
        let mut out = widget::column::with_capacity(12).push(padded_control(title));
        for (i, section) in sections.into_iter().flatten().enumerate() {
            if i > 0 {
                out = out.push(section_divider());
            }
            out = out.push(section);
        }
        widget::scrollable(out).into()
    }

    fn running_apps(&self) -> Option<Element<'_, Message>> {
        let vm = &self.selected_vm()?.name;
        let mut apps: Vec<_> = self
            .apps
            .iter()
            .filter(|a| a.vm == *vm && a.running)
            .map(|a| {
                let launcher = self.launchers.get(&(a.vm.clone(), a.name().into()));
                let name = launcher.map_or(a.name(), |l| l.name.as_str());
                (name, &a.unit, launcher.and_then(|l| l.icon.as_deref()))
            })
            .collect();
        if apps.is_empty() {
            return None;
        }
        apps.sort_unstable();
        let scrolls = apps.len() > MAX_APP_ROWS;
        let spacing = cosmic::theme::spacing();
        let rows = widget::column::with_children(apps.into_iter().map(|(name, unit, icon)| {
            let closing = self.closing.contains(unit);
            let close = widget::button::custom(tinted_icon(
                action_icon(Action::Stop),
                ACTION_ICON_SIZE,
                !closing,
            ))
            .class(cosmic::theme::Button::Icon)
            .padding(spacing.space_xxxs)
            .on_press_maybe((!closing).then(|| Message::CloseApp(unit.clone())));
            widget::row::with_capacity(4)
                .push(app_icon(icon))
                .push(
                    widget::container(
                        widget::text::body(name)
                            .wrapping(Wrapping::None)
                            .class(cosmic::theme::Text::Custom(name_text)),
                    )
                    .clip(true)
                    .width(Length::Fill),
                )
                .push(secondary_caption(
                    if closing { "Closing…" } else { "Running" }.into(),
                ))
                .push(widget::tooltip(
                    close,
                    widget::text::body("Close app"),
                    widget::tooltip::Position::Left,
                ))
                .spacing(spacing.space_xxs)
                .align_y(Vertical::Center)
                .height(Length::Fixed(APP_ROW_HEIGHT))
                .into()
        }));
        let rows: Element<_> = if scrolls {
            // Half a row more hints at the rest.
            #[allow(clippy::cast_precision_loss)]
            let height = APP_ROW_HEIGHT * (MAX_APP_ROWS as f32 + 0.5);
            widget::scrollable(widget::container(rows).padding(cosmic::iced::Padding {
                right: spacing.space_s.into(),
                ..Default::default()
            }))
            .height(Length::Fixed(height))
            .into()
        } else {
            rows.into()
        };
        Some(titled("Running apps", rows))
    }

    fn system_info(&self) -> Element<'_, Message> {
        let info = self.sysinfo.as_ref();
        let flag = |v: Option<bool>| match v {
            Some(true) => ("On", false),
            Some(false) => ("Off", true),
            None => ("Unknown", false),
        };
        let rows = [
            (
                "Ghaf version",
                (info.map_or("Unknown", |i| i.ghaf_version.as_str()), false),
            ),
            ("Secure Boot", flag(info.and_then(|i| i.secure_boot))),
            ("Disk encryption", flag(info.and_then(|i| i.disk_encrypted))),
        ];
        titled(
            "System",
            widget::column::with_children(rows.map(|(label, (value, warn))| {
                widget::row::with_capacity(2)
                    .push(secondary_caption(label.into()).width(Length::Fill))
                    .push(
                        widget::text::body(value).class(cosmic::theme::Text::Custom(if warn {
                            warning_text
                        } else {
                            name_text
                        })),
                    )
                    .align_y(Vertical::Center)
                    .into()
            }))
            .spacing(cosmic::theme::spacing().space_xxs)
            .into(),
        )
    }

    fn settings_view(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let back = widget::button::custom(
            widget::row::with_capacity(2)
                .push(tinted_icon("go-previous-symbolic", ACTION_ICON_SIZE, true))
                .push(heading("Settings"))
                .spacing(spacing.space_xxs)
                .align_y(Vertical::Center),
        )
        .class(cosmic::theme::Button::Transparent)
        .padding(0)
        .on_press(Message::ShowSettings(false));
        let units = widget::dropdown(UNITS, Some(usize::from(self.settings.bits)), |i| {
            Message::Bits(i == 1)
        });
        let toggles = |list: &[(Toggle, &'static str)]| {
            widget::column::with_children(list.iter().map(|&(toggle, label)| {
                let switch = widget::toggler(self.settings.on(toggle))
                    .on_toggle(move |on| Message::Set(toggle, on));
                setting(label, switch.into())
            }))
            .into()
        };
        widget::column::with_capacity(4)
            .push(padded_control(back))
            .push(titled(
                "General",
                setting("Network speed units", units.into()),
            ))
            .push(titled("Sections", toggles(&SECTIONS)))
            .push(titled("Notifications", toggles(&NOTIFICATIONS)))
            .into()
    }

    fn time_frame(&self) -> Element<'_, Message> {
        let current = TIME_FRAMES
            .iter()
            .find(|(s, _)| *s == self.settings.time_frame)
            .map_or("", |(_, label)| label);
        let hovered = self.hover == Some(Hover::Time);
        let label = widget::mouse_area(
            widget::row::with_capacity(2)
                .push(link(
                    format!("Last {current}"),
                    hovered,
                    if hovered { accent_text } else { secondary_text },
                ))
                .push(tinted_icon("pan-down-symbolic", SORT_ICON_SIZE, true))
                .spacing(cosmic::theme::spacing().space_xxxs)
                .align_y(Vertical::Center),
        )
        .interaction(cosmic::iced::mouse::Interaction::Pointer)
        .on_press(Message::ToggleTimeMenu)
        .on_enter(Message::Hover(Some(Hover::Time)))
        .on_exit(Message::Hover(None));
        let mut popover = widget::popover(label)
            .position(widget::popover::Position::Bottom)
            .on_close(Message::CloseTimeMenu);
        if self.time_menu_open {
            let spacing = cosmic::theme::spacing();
            popover = popover.popup(
                widget::container(widget::column::with_children(TIME_FRAMES.map(
                    |(secs, label)| {
                        let class = if secs == self.settings.time_frame {
                            accent_text
                        } else {
                            name_text
                        };
                        menu_button(
                            widget::text::body(label).class(cosmic::theme::Text::Custom(class)),
                        )
                        .padding([spacing.space_xxs, spacing.space_xs])
                        .on_press(Message::TimeFrame(secs))
                        .into()
                    },
                )))
                .width(Length::Fixed(TIME_MENU_WIDTH))
                .padding(spacing.space_xxs)
                .class(cosmic::theme::Container::Dropdown),
            );
        }
        popover.into()
    }

    fn plot(&self, lines: Vec<Line>, top: f32, labels: [String; 2]) -> Element<'_, Message> {
        // Ending at the newest sample moves the graph once per sample.
        let end = lines
            .iter()
            .filter_map(|l| l.points.last())
            .map(|(at, _)| *at)
            .max()
            .unwrap_or_else(Instant::now);
        let plot = widget::canvas(Plot {
            lines,
            top,
            end,
            span: Duration::from_secs(self.settings.time_frame),
            grid: grid_color,
        })
        .width(Length::Fill)
        .height(Length::Fixed(GRAPH_HEIGHT));
        let [high, low] = labels.map(axis_label);
        let axis = widget::column::with_capacity(3)
            .push(high)
            .push(widget::Space::new().height(Length::Fill))
            .push(low)
            .align_x(Horizontal::Right)
            .width(Length::Fill)
            .height(Length::Fixed(GRAPH_HEIGHT));
        cosmic::iced::widget::stack![plot, axis].into()
    }

    fn cpu_row(&self, track: Option<&Track>) -> Element<'_, Message> {
        let last = track.and_then(|t| t.samples.back());
        let value = last.map_or_else(|| "—".into(), |s| format!("{:.0} %", s.cpu * 100.0));
        let unit = if self.host_selected() {
            "threads"
        } else {
            "vCPUs"
        };
        let cores = track
            .filter(|t| t.cpus > 0)
            .map_or_else(String::new, |t| format!("{} {unit}", t.cpus));
        let points = track
            .into_iter()
            .flat_map(|t| &t.samples)
            .map(|s| (s.at, s.cpu))
            .collect();
        let line = Line {
            points,
            color: accent_color,
        };
        stat_row(
            CPU_ICON,
            "CPU",
            widget::column::with_capacity(2)
                .push(widget::text::caption(value).class(cosmic::theme::Text::Custom(name_text)))
                .push(secondary_caption(cores))
                .into(),
            with_device(
                self.processor.clone(),
                self.plot(vec![line], 1.0, ["100 %".into(), "0 %".into()]),
            ),
        )
    }

    /// None while the agents do not report network stats.
    fn network_row(&self, track: Option<&Track>) -> Option<Element<'_, Message>> {
        let samples = || {
            track
                .into_iter()
                .flat_map(|t| &t.samples)
                .filter_map(|s| s.net.map(|n| (s.at, n)))
        };
        if track.is_some_and(|t| !t.samples.is_empty()) && samples().next().is_none() {
            return None;
        }
        let bits = self.settings.bits;
        let span = Duration::from_secs(self.settings.time_frame);
        let newest = samples().next_back();
        let top = samples()
            .filter(|(at, _)| newest.is_some_and(|(end, _)| end.duration_since(*at) <= span))
            .fold(MIN_NET_TOP, |m, (_, (rx, tx))| m.max(rx).max(tx));
        let last = newest.map(|(_, n)| n);
        let hovered = self.hover == Some(Hover::Network);
        let speed = |arrow: &str, v: Option<f32>, class| {
            let v = v.map_or_else(|| "—".into(), |v| rate(v, bits));
            link(format!("{arrow} {v}"), hovered, class)
        };
        let speeds = widget::tooltip(
            widget::mouse_area(
                widget::column::with_capacity(2)
                    .push(speed("↓", last.map(|n| n.0), |t| text_style(rx_color(t))))
                    .push(speed("↑", last.map(|n| n.1), |t| text_style(tx_color(t)))),
            )
            .interaction(cosmic::iced::mouse::Interaction::Pointer)
            .on_press(Message::Bits(!bits))
            .on_enter(Message::Hover(Some(Hover::Network)))
            .on_exit(Message::Hover(None)),
            widget::text::body("Switch between bytes and bits"),
            widget::tooltip::Position::Bottom,
        );
        let lines = vec![
            Line {
                points: samples().map(|(at, n)| (at, n.0)).collect(),
                color: rx_color,
            },
            Line {
                points: samples().map(|(at, n)| (at, n.1)).collect(),
                color: tx_color,
            },
        ];
        let device = if self.selected == NET_VM {
            self.network.clone()
        } else {
            Some(format!("Virtual, through {NET_VM}"))
        };
        Some(stat_row(
            NETWORK_ICON,
            "Network",
            speeds.into(),
            with_device(
                device,
                self.plot(lines, top, [rate(top, bits), rate(0.0, bits)]),
            ),
        ))
    }

    fn memory_row(&self, track: Option<&Track>) -> Element<'_, Message> {
        let Some(mem) = track.and_then(|t| t.samples.back()).map(|s| s.mem) else {
            return stat_row(
                MEMORY_ICON,
                "Memory",
                widget::Space::new().into(),
                widget::Space::new()
                    .height(Length::Fixed(GRAPH_HEIGHT))
                    .into(),
            );
        };
        let used = mem.used_share();
        let parts: [(&'static str, u64, ThemeColor); 2] = [
            ("Used", mem.used, used_color),
            ("Free", mem.free, free_color),
        ];
        let total = widget::row::with_capacity(2)
            .push(
                widget::text::caption(format!("{} total", size(mem.total())))
                    .font(cosmic::font::semibold())
                    .class(cosmic::theme::Text::Custom(name_text)),
            )
            .push_maybe(
                self.ballooned
                    .get(&self.selected)
                    .copied()
                    .map(balloon_hint),
            )
            .spacing(cosmic::theme::spacing().space_xxs)
            .align_y(Vertical::Center);
        let legend = widget::column::with_capacity(3)
            .push(total)
            .extend(parts.map(|(label, v, color)| {
                widget::row::with_capacity(3)
                    .push(dot(LEGEND_DOT, color))
                    .push(secondary_caption(label.into()).width(Length::Fixed(LEGEND_LABEL_WIDTH)))
                    .push(
                        widget::text::caption(size(v))
                            .class(cosmic::theme::Text::Custom(name_text)),
                    )
                    .spacing(cosmic::theme::spacing().space_xxs)
                    .align_y(Vertical::Center)
                    .into()
            }))
            .width(Length::Fill);
        let center = if self.hover == Some(Hover::Memory) {
            size(mem.used).replace(' ', "\n")
        } else {
            format!("{:.0}%", used * 100.0)
        };
        let theme = cosmic::theme::active();
        let ring = donut(used, used_color(&theme), free_color(&theme));
        let side = Length::Fixed(DONUT_SIZE);
        let chart = widget::mouse_area(cosmic::iced::widget::stack![
            widget::svg(widget::svg::Handle::from_memory(ring))
                .width(side)
                .height(side),
            widget::container(
                widget::text::body(center)
                    .font(cosmic::font::semibold())
                    .align_x(Horizontal::Center)
                    .class(cosmic::theme::Text::Custom(name_text)),
            )
            .center(side)
        ])
        .on_enter(Message::Hover(Some(Hover::Memory)))
        .on_exit(Message::Hover(None));
        stat_row(
            MEMORY_ICON,
            "Memory",
            widget::Space::new().into(),
            widget::row::with_capacity(2)
                .push(legend)
                .push(chart)
                .align_y(Vertical::Center)
                .into(),
        )
    }

    fn processes(&self, track: Option<&Track>) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let sign = if self.show_processes {
            "list-remove-symbolic"
        } else {
            "list-add-symbolic"
        };
        let header = widget::button::custom(
            widget::row::with_capacity(2)
                .push(
                    widget::text::heading("Top processes")
                        .class(cosmic::theme::Text::Custom(name_text)),
                )
                .push(tinted_icon(sign, ACTION_ICON_SIZE, true))
                .spacing(spacing.space_xxs)
                .align_y(Vertical::Center),
        )
        .class(cosmic::theme::Button::Transparent)
        .padding(0)
        .on_press(Message::ToggleProcesses);
        if !self.show_processes {
            return padded_control(header).into();
        }
        let procs = track
            .and_then(|t| t.latest.as_ref())
            .map(|s| model::processes(s, self.sort, self.descending))
            .unwrap_or_default();
        let mut table = widget::column::with_capacity(procs.len() + 1)
            .push(
                widget::row::with_capacity(3)
                    .push(secondary_caption("Name".into()).width(Length::FillPortion(3)))
                    .push(column(self.sort_header("CPU", Sort::Cpu)))
                    .push(column(self.sort_header("Memory", Sort::Mem))),
            )
            .spacing(spacing.space_xxxs);
        for p in procs {
            let cpu = format!("{:.1} %", p.cpu);
            table = table.push(
                widget::row::with_capacity(3)
                    .push(
                        widget::container(
                            widget::text::body(p.name)
                                .wrapping(Wrapping::None)
                                .class(cosmic::theme::Text::Custom(name_text)),
                        )
                        .clip(true)
                        .width(Length::FillPortion(3)),
                    )
                    .push(column(cell(cpu, self.sort == Sort::Cpu)))
                    .push(column(cell(size(p.rss), self.sort == Sort::Mem))),
            );
        }
        padded_control(
            widget::column::with_capacity(2)
                .push(header)
                .push(table)
                .spacing(spacing.space_xxs),
        )
        .into()
    }

    fn sort_header(&self, label: &'static str, sort: Sort) -> Element<'static, Message> {
        let mut row = widget::row::with_capacity(2)
            .spacing(cosmic::theme::spacing().space_xxxs)
            .align_y(Vertical::Center);
        if self.sort == sort {
            let arrow = if self.descending {
                "pan-down-symbolic"
            } else {
                "pan-up-symbolic"
            };
            row = row
                .push(widget::text::caption(label).class(cosmic::theme::Text::Custom(name_text)))
                .push(tinted_icon(arrow, SORT_ICON_SIZE, true));
        } else {
            row = row.push(secondary_caption(label.into())).push(
                widget::Space::new()
                    .width(Length::Fixed(f32::from(SORT_ICON_SIZE)))
                    .height(Length::Fixed(f32::from(SORT_ICON_SIZE))),
            );
        }
        widget::button::custom(row)
            .class(cosmic::theme::Button::Transparent)
            .padding(0)
            .on_press(Message::SortBy(sort))
            .into()
    }

    fn menu(&self, width: f32) -> Element<'_, Message> {
        let (system, app) = model::grouped(&self.vms);
        let mut column = widget::column::with_capacity(self.vms.len() + 3).push(host_row());
        for group in [system, app] {
            if !group.is_empty() {
                column = column
                    .push(section_divider())
                    .extend(group.into_iter().map(vm_row));
            }
        }
        let spacing = cosmic::theme::spacing();
        // The overlay is laid out against the whole popup, so restate the dropdown's width.
        widget::container(widget::scrollable(column))
            .width(Length::Fixed(width))
            .max_height(MENU_HEIGHT)
            .padding(spacing.space_xxs)
            .class(cosmic::theme::Container::Dropdown)
            .into()
    }
}

fn notify(title: String) -> Task<cosmic::Action<Message>> {
    Task::future(async move {
        let shown = notify_rust::Notification::new()
            .appname("Ghaf")
            .icon("ghaf-logo")
            .summary(&title)
            .timeout(notify_rust::Timeout::Milliseconds(NOTIFICATION_TIMEOUT_MS))
            .show_async()
            .await;
        if let Err(e) = shown {
            tracing::warn!("Failed to show notification: {e}");
        }
        cosmic::Action::None
    })
}

fn heading(text: &'static str) -> Element<'static, Message> {
    widget::text::heading(text)
        .class(cosmic::theme::Text::Custom(name_text))
        .into()
}

fn titled<'a>(title: &'static str, content: Element<'a, Message>) -> Element<'a, Message> {
    padded_control(
        widget::column::with_capacity(2)
            .push(heading(title))
            .push(content)
            .spacing(cosmic::theme::spacing().space_xxs),
    )
    .into()
}

fn setting<'a>(label: &'static str, control: Element<'a, Message>) -> Element<'a, Message> {
    widget::row::with_capacity(2)
        .push(
            widget::text::body(label)
                .class(cosmic::theme::Text::Custom(name_text))
                .width(Length::Fill),
        )
        .push(control)
        .align_y(Vertical::Center)
        .height(Length::Fixed(SETTING_HEIGHT))
        .into()
}

fn app_icon(name: Option<&str>) -> Element<'static, Message> {
    const GENERIC: &str = "application-x-executable";
    let name = name.unwrap_or(GENERIC);
    if name.starts_with('/') {
        return icon::icon(icon::from_path(name.into()))
            .size(APP_ICON_SIZE)
            .into();
    }
    icon::from_name(name)
        .size(APP_ICON_SIZE)
        .fallback(Some(icon::IconFallback::Names(vec![GENERIC.into()])))
        .into()
}

fn vm_kind(system: bool) -> Element<'static, Message> {
    let help = widget::tooltip(
        icon::from_name("help-about-symbolic").size(TYPE_ICON_SIZE),
        widget::container(
            widget::column::with_capacity(2)
                .extend(TYPE_TIP.map(|lines| tip_lines(lines.iter().map(|l| (*l).to_string()))))
                .spacing(cosmic::theme::spacing().space_xs),
        )
        .width(Length::Fixed(TYPE_TIP_WIDTH)),
        widget::tooltip::Position::Bottom,
    );
    widget::row::with_capacity(3)
        .push(type_icon(system))
        .push(secondary_caption(
            if system { "System VM" } else { "App VM" }.into(),
        ))
        .push(help)
        .spacing(cosmic::theme::spacing().space_xxs)
        .align_y(Vertical::Center)
        .into()
}

fn confirmation(action: Action, vm: &str) -> Element<'static, Message> {
    let button =
        |label, class: fn(&cosmic::Theme) -> cosmic::iced::widget::text::Style, message| {
            widget::button::custom(
                widget::text::body(label)
                    .font(cosmic::font::semibold())
                    .class(cosmic::theme::Text::Custom(class)),
            )
            .class(cosmic::theme::Button::Transparent)
            .padding(0)
            .on_press(message)
        };
    let name = action_name(action);
    widget::row::with_capacity(3)
        .push(
            widget::text::body(format!("{name} {vm}?"))
                .class(cosmic::theme::Text::Custom(name_text))
                .width(Length::Fill),
        )
        .push(button("Cancel", name_text, Message::CancelConfirm))
        .push(button(name, destructive_text, Message::Confirm(action)))
        .spacing(cosmic::theme::spacing().space_s)
        .align_y(Vertical::Center)
        .into()
}

fn stat_row<'a>(
    icon_svg: &'static [u8],
    title: &'static str,
    values: Element<'a, Message>,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    let spacing = cosmic::theme::spacing();
    let title = widget::row::with_capacity(2)
        .push(embedded_icon(icon_svg))
        .push(widget::text::heading(title).class(cosmic::theme::Text::Custom(name_text)))
        .spacing(spacing.space_xxs)
        .align_y(Vertical::Center);
    let labels = widget::column::with_capacity(3)
        .push(title)
        .push(widget::Space::new().height(Length::Fill))
        .push(values)
        .width(Length::Fixed(LABEL_WIDTH))
        .height(Length::Fill);
    padded_control(
        widget::row::with_capacity(2)
            .push(labels)
            .push(widget::container(content).width(Length::Fill))
            .spacing(spacing.space_xs),
    )
    .into()
}

fn with_device<'a>(name: Option<String>, graph: Element<'a, Message>) -> Element<'a, Message> {
    widget::column::with_capacity(2)
        .push_maybe(name.map(|n| {
            widget::container(secondary_caption(n).wrapping(Wrapping::None))
                .width(Length::Fill)
                .clip(true)
        }))
        .push(graph)
        .spacing(cosmic::theme::spacing().space_xxxs)
        .into()
}

fn axis_label(text: String) -> Element<'static, Message> {
    widget::container(
        widget::text(text)
            .size(AXIS_SIZE)
            .class(cosmic::theme::Text::Custom(name_text)),
    )
    .padding([0, 2])
    .into()
}

fn link(
    text: String,
    underline: bool,
    class: fn(&cosmic::Theme) -> cosmic::iced::widget::text::Style,
) -> Element<'static, Message> {
    cosmic::iced::widget::rich_text(
        [cosmic::iced::widget::span::<(), _>(text).underline(underline)],
    )
    .size(12)
    .class(cosmic::theme::Text::Custom(class))
    .into()
}

fn rate(bytes: f32, bits: bool) -> String {
    let (v, k, small, large) = if bits {
        (bytes * 8.0, 1000.0, "Kbps", "Mbps")
    } else {
        (bytes, 1024.0, "KiB/s", "MiB/s")
    };
    if v >= k * k {
        format!("{:.1} {large}", v / (k * k))
    } else {
        format!("{:.0} {small}", v / k)
    }
}

type Fix = fn(cosmic::widget::button::Style, &cosmic::Theme) -> cosmic::widget::button::Style;

fn restyle(
    base: fn() -> cosmic::theme::Button,
    fix: Fix,
    fix_disabled: Fix,
) -> cosmic::theme::Button {
    use cosmic::widget::button::Catalog;
    cosmic::theme::Button::Custom {
        active: Box::new(move |f, t| fix(t.active(f, false, &base()), t)),
        disabled: Box::new(move |t| fix_disabled(t.disabled(&base()), t)),
        hovered: Box::new(move |f, t| fix(t.hovered(f, false, &base()), t)),
        pressed: Box::new(move |f, t| fix(t.pressed(f, false, &base()), t)),
    }
}

// An unpositioned MenuItem is drawn square, so give it the card radius.
fn round_corners(
    mut s: cosmic::widget::button::Style,
    t: &cosmic::Theme,
) -> cosmic::widget::button::Style {
    s.border_radius = t.cosmic().corner_radii.radius_s.into();
    s
}

fn section_divider() -> Element<'static, Message> {
    padded_control(divider::horizontal::default())
        .padding([
            cosmic::theme::spacing().space_xxs,
            cosmic::theme::spacing().space_s,
        ])
        .into()
}

fn column<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    widget::container(content)
        .width(Length::FillPortion(1))
        .align_x(Horizontal::Right)
        .into()
}

fn cell(text: String, sorted: bool) -> widget::Text<'static, cosmic::Theme> {
    if sorted {
        widget::text::body(text).class(cosmic::theme::Text::Custom(name_text))
    } else {
        widget::text::body(text).class(cosmic::theme::Text::Custom(|theme| {
            cosmic::iced::widget::text::Style {
                color: Some(secondary_color(theme)),
                ..Default::default()
            }
        }))
    }
}

fn size(b: u64) -> String {
    if b >= GIB {
        #[allow(clippy::cast_precision_loss)]
        let gb = b as f64 / GIB as f64;
        format!("{gb:.1} GiB")
    } else if b >= 1 << 20 {
        format!("{} MiB", b >> 20)
    } else {
        format!("{} KiB", b >> 10)
    }
}

fn state_name(state: State) -> &'static str {
    match state {
        State::Running => "Running",
        State::Paused => "Paused",
        State::Stopped => "Stopped",
    }
}

fn transition_name(action: Action) -> &'static str {
    match action {
        Action::Start => "starting…",
        Action::Pause => "pausing…",
        Action::Resume => "resuming…",
        Action::Stop => "stopping…",
        Action::Restart => "restarting…",
    }
}

fn transition_label(action: Action) -> &'static str {
    match action {
        Action::Start => "Starting…",
        Action::Pause => "Pausing…",
        Action::Resume => "Resuming…",
        Action::Stop => "Stopping…",
        Action::Restart => "Restarting…",
    }
}

fn action_name(action: Action) -> &'static str {
    match action {
        Action::Start => "Start",
        Action::Pause => "Pause",
        Action::Resume => "Resume",
        Action::Stop => "Stop",
        Action::Restart => "Restart",
    }
}

fn action_icon(action: Action) -> &'static str {
    match action {
        Action::Start | Action::Resume => "media-playback-start-symbolic",
        Action::Pause => "media-playback-pause-symbolic",
        Action::Stop => "media-playback-stop-symbolic",
        Action::Restart => "view-refresh-symbolic",
    }
}

fn host_row() -> Element<'static, Message> {
    menu_row(
        widget::row::with_capacity(3)
            .push(icon::from_name(ICON).size(TYPE_ICON_SIZE))
            .push(widget::text::body("Host").width(Length::Fill))
            .push(secondary_caption("System total".into())),
        HOST.into(),
    )
}

fn vm_row(vm: &Vm) -> Element<'static, Message> {
    menu_row(
        widget::row::with_capacity(4)
            .push(type_icon(vm.system))
            .push(widget::text::body(vm.name.clone()).width(Length::Fill))
            .push(secondary_caption(state_name(vm.state).into()))
            .push(status_dot(vm.state)),
        vm.name.clone(),
    )
}

fn menu_row(
    row: widget::Row<'static, Message, cosmic::Theme>,
    name: String,
) -> Element<'static, Message> {
    menu_button(
        row.spacing(cosmic::theme::spacing().space_xxs)
            .align_y(Vertical::Center),
    )
    // 1 px left lines the dots up with the button's; the right side clears the scrollbar.
    .padding(cosmic::iced::Padding {
        top: cosmic::theme::spacing().space_xxs.into(),
        right: cosmic::theme::spacing().space_s.into(),
        bottom: cosmic::theme::spacing().space_xxs.into(),
        left: 1.0,
    })
    .width(Length::Fill)
    .on_press(Message::Select(name))
    .into()
}

// The renderer ignores svg colour alpha, so dimming uses icon opacity.
fn tinted_icon(name: &'static str, size: u16, enabled: bool) -> Element<'static, Message> {
    icon::from_name(name)
        .size(size)
        .icon()
        .opacity(if enabled { 1.0 } else { DISABLED_ALPHA })
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(|theme| {
            cosmic::iced::widget::svg::Style {
                color: Some(name_color(theme)),
            }
        })))
        .into()
}

fn embedded_icon(svg: &'static [u8]) -> Element<'static, Message> {
    icon::from_svg_bytes(svg)
        .symbolic(true)
        .icon()
        .size(TYPE_ICON_SIZE)
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(|theme| {
            cosmic::iced::widget::svg::Style {
                color: Some(secondary_color(theme)),
            }
        })))
        .into()
}

fn balloon_hint(b: Balloon) -> Element<'static, Message> {
    widget::tooltip(
        embedded_icon(include_bytes!("../data/balloon-symbolic.svg")),
        widget::container(tip_lines([
            "Memory ballooning is on.".to_string(),
            format!(
                "This VM can use up to {}, but the host can reclaim up to {} of it when needed.",
                size(b.max),
                size(b.max.saturating_sub(b.base))
            ),
            "Memory the host has already reclaimed still counts as used here, so the real use may be lower than shown.".to_string(),
        ]))
        .width(Length::Fixed(TYPE_TIP_WIDTH)),
        widget::tooltip::Position::Bottom,
    )
    .into()
}

fn tip_lines(lines: impl IntoIterator<Item = String>) -> Element<'static, Message> {
    widget::column::with_children(lines.into_iter().map(|l| widget::text::body(l).into()))
        .spacing(cosmic::theme::spacing().space_xxxs)
        .into()
}

fn type_icon(system: bool) -> Element<'static, Message> {
    let name = if system {
        "applications-system-symbolic"
    } else {
        "view-app-grid-symbolic"
    };
    icon::from_name(name).size(TYPE_ICON_SIZE).into()
}

fn dot(size: f32, color: ThemeColor) -> Element<'static, Message> {
    widget::container(widget::Space::new())
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .class(cosmic::theme::Container::custom(move |theme| {
            cosmic::iced::widget::container::Style {
                background: Some(color(theme).into()),
                border: cosmic::iced::Border {
                    radius: (size / 2.0).into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        }))
        .into()
}

fn status_dot(state: State) -> Element<'static, Message> {
    widget::container(widget::Space::new())
        .width(Length::Fixed(DOT_SIZE))
        .height(Length::Fixed(DOT_SIZE))
        .class(cosmic::theme::Container::custom(move |theme| {
            let c = theme.cosmic();
            let color: cosmic::iced::Color = match state {
                State::Running => c.palette.bright_green.into(),
                State::Paused => c.palette.bright_orange.into(),
                State::Stopped => c.palette.neutral_6.into(),
            };
            let glow = if state == State::Stopped {
                cosmic::iced::Shadow::default()
            } else {
                cosmic::iced::Shadow {
                    color: color.scale_alpha(0.7),
                    offset: cosmic::iced::Vector::ZERO,
                    blur_radius: DOT_SIZE,
                }
            };
            cosmic::iced::widget::container::Style {
                background: Some(color.into()),
                shadow: glow,
                border: cosmic::iced::Border {
                    radius: (DOT_SIZE / 2.0).into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        }))
        .into()
}

/// Text colour of an applet menu button, so plain rows match the device names.
fn name_color(theme: &cosmic::Theme) -> cosmic::iced::Color {
    theme.cosmic().background(theme.transparent).on.into()
}

fn secondary_color(theme: &cosmic::Theme) -> cosmic::iced::Color {
    name_color(theme).scale_alpha(SECONDARY_ALPHA)
}

fn grid_color(theme: &cosmic::Theme) -> cosmic::iced::Color {
    name_color(theme).scale_alpha(GRID_ALPHA)
}

fn accent_color(theme: &cosmic::Theme) -> cosmic::iced::Color {
    theme.cosmic().accent.base.into()
}

fn rx_color(theme: &cosmic::Theme) -> cosmic::iced::Color {
    theme.cosmic().palette.accent_blue.into()
}

fn tx_color(theme: &cosmic::Theme) -> cosmic::iced::Color {
    theme.cosmic().palette.accent_orange.into()
}

fn used_color(theme: &cosmic::Theme) -> cosmic::iced::Color {
    theme.cosmic().palette.accent_purple.into()
}

fn free_color(theme: &cosmic::Theme) -> cosmic::iced::Color {
    name_color(theme).scale_alpha(FREE_ALPHA)
}

fn text_style(color: cosmic::iced::Color) -> cosmic::iced::widget::text::Style {
    cosmic::iced::widget::text::Style {
        color: Some(color),
        ..Default::default()
    }
}

fn accent_text(theme: &cosmic::Theme) -> cosmic::iced::widget::text::Style {
    text_style(theme.cosmic().accent_text_color().into())
}

fn destructive_text(theme: &cosmic::Theme) -> cosmic::iced::widget::text::Style {
    text_style(theme.cosmic().destructive_text_color().into())
}

fn warning_text(theme: &cosmic::Theme) -> cosmic::iced::widget::text::Style {
    text_style(theme.cosmic().warning_text_color().into())
}

fn name_text(theme: &cosmic::Theme) -> cosmic::iced::widget::text::Style {
    text_style(name_color(theme))
}

fn secondary_text(theme: &cosmic::Theme) -> cosmic::iced::widget::text::Style {
    text_style(secondary_color(theme))
}

fn secondary_caption<'a>(caption: String) -> widget::Text<'a, cosmic::Theme> {
    widget::text::caption(caption).class(cosmic::theme::Text::Custom(secondary_text))
}

fn row_icon(name: &'static str) -> Element<'static, Message> {
    widget::container(icon::from_name(name).size(ICON_SIZE))
        .width(Length::Fixed(ICON_BOX))
        .height(Length::Fixed(ICON_BOX))
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_formats_bytes_and_bits() {
        assert_eq!(rate(0.0, false), "0 KiB/s");
        assert_eq!(rate(1_572_864.0, false), "1.5 MiB/s");
        assert_eq!(rate(1000.0, true), "8 Kbps");
        assert_eq!(rate(8_175_000.0, true), "65.4 Mbps");
    }

    #[test]
    fn size_formats_kib_mib_and_gib() {
        assert_eq!(size(512 << 10), "512 KiB");
        assert_eq!(size(300 << 20), "300 MiB");
        assert_eq!(size(3 << 29), "1.5 GiB");
    }
}
