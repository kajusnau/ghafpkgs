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
use cosmic::iced::platform_specific::shell::commands::popup::{destroy_popup, get_popup};
use cosmic::iced::{Length, Limits, Subscription, window};
use cosmic::widget::{self, divider, icon};
use cosmic::{Application, Element, Task};

use givc_common::pb::stats::StatsResponse;

use crate::Balloon;

use crate::config;
use crate::givc::{self, Conn};
use crate::model::{self, ADMIN_VM, Action, GUI_VM, History, Sort, State, Vm};

const ICON: &str = "computer-symbolic";
const ICON_WARNING: &str = "dialog-warning-symbolic";
const POPUP_WIDTH: f32 = 420.0;
// Fixed so content changes never resize the popup; a resize flashes the panel.
const POPUP_HEIGHT: f32 = 560.0;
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
const GRAPH_HEIGHT: f32 = 64.0;
const SORT_ICON_SIZE: u16 = 12;
const ACTION_ICON_SIZE: u16 = 16;
const GRID_ALPHA: f32 = 0.12;
const PLOT_SHADE: f32 = 0.15;
const DISABLED_ALPHA: f32 = 0.35;
// About six menu rows; the list scrolls beyond that.
const MENU_HEIGHT: f32 = 230.0;
const GIB: u64 = 1 << 30;

pub fn run(conn: Conn, ballooned: HashMap<String, Balloon>) -> cosmic::iced::Result {
    cosmic::applet::run::<VmApplet>((conn, ballooned))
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
    ConfirmStop,
    CancelStop,
    Acted(Result<(), String>),
    Tick,
    Stats(String, Instant, Result<StatsResponse, String>),
    SortBy(Sort),
    Scale(bool),
    ScaleHover(Option<bool>),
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
const SPINNER_SIZE: f32 = 24.0;

pub struct VmApplet {
    core: Core,
    conn: Conn,
    ballooned: HashMap<String, Balloon>,
    popup: Option<window::Id>,
    vms: Vec<Vm>,
    connected: bool,
    conn_error: Option<String>,
    selected: String,
    menu_open: bool,
    confirm_stop: bool,
    busy: bool,
    pending: Option<Pending>,
    action_error: Option<String>,
    history: History,
    host: History,
    latest: Option<StatsResponse>,
    stale: bool,
    sort: Sort,
    descending: bool,
    last_poll: Option<Instant>,
    last_host_poll: Option<Instant>,
    host_unavailable: bool,
    host_view: bool,
    scale_hover: Option<bool>,
    vm_in_flight: bool,
    host_in_flight: bool,
}

impl Application for VmApplet {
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
                connected: false,
                conn_error: None,
                selected: GUI_VM.into(),
                menu_open: false,
                confirm_stop: false,
                busy: false,
                pending: None,
                action_error: None,
                history: History::default(),
                host: History::default(),
                latest: None,
                stale: false,
                sort: Sort::Cpu,
                descending: true,
                last_poll: None,
                last_host_poll: None,
                host_unavailable: false,
                host_view: false,
                scale_hover: None,
                vm_in_flight: false,
                host_in_flight: false,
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
        let mut content = widget::column::with_capacity(7);
        if self.connected {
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
            if let Some(vm) = self.selected_vm() {
                if self.confirm_stop && self.allowed(Action::Stop) {
                    content = content.push(padded_control(
                        widget::row::with_capacity(3)
                            .push(
                                widget::text::body(format!("Stop {}?", vm.name))
                                    .width(Length::Fill),
                            )
                            .push(widget::button::standard("Cancel").on_press(Message::CancelStop))
                            .push(
                                widget::button::destructive("Stop")
                                    .class(restyle(
                                        || cosmic::theme::Button::Destructive,
                                        white_text,
                                        |s, _| s,
                                    ))
                                    .on_press(Message::ConfirmStop),
                            )
                            .spacing(cosmic::theme::spacing().space_xs)
                            .align_y(Vertical::Center),
                    ));
                }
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
                    content = content.extend(self.stats_view());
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
                    .min_height(POPUP_HEIGHT)
                    .min_width(POPUP_WIDTH)
                    .max_width(POPUP_WIDTH)
                    .max_height(POPUP_HEIGHT),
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
                    .min_height(POPUP_HEIGHT)
                    .max_height(POPUP_HEIGHT);
                self.select(self.selected.clone());
                self.fall_back();
                self.menu_open = false;
                self.host_unavailable = false;
                self.host_view = false;
                return get_popup(popup_settings);
            }
            Message::PopupClosed(id) => {
                if self.popup == Some(id) {
                    self.popup = None;
                }
            }
            Message::Givc(givc::Event::Connected(vms)) => {
                self.vms = vms;
                self.connected = true;
                self.conn_error = None;
                self.fall_back();
            }
            Message::Givc(givc::Event::Upsert(vm)) => {
                if self
                    .selected_vm()
                    .is_some_and(|v| v.unit == vm.unit && v.state != vm.state)
                {
                    self.action_error = None;
                    if vm.state != State::Running {
                        self.clear_stats();
                    }
                }
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.vm == vm.name && p.from != vm.state)
                {
                    self.pending = None;
                }
                model::upsert(&mut self.vms, vm);
            }
            Message::Givc(givc::Event::Removed(unit)) => {
                model::remove(&mut self.vms, &unit);
                self.fall_back();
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
            }
            Message::Act(Action::Stop) => self.confirm_stop = self.allowed(Action::Stop),
            Message::Act(a) => return self.act(a),
            Message::ConfirmStop => return self.act(Action::Stop),
            Message::CancelStop => self.confirm_stop = false,
            Message::Acted(r) => {
                self.busy = false;
                if r.is_err() {
                    self.pending = None;
                }
                self.action_error = r.err();
            }
            Message::Tick => return self.poll(),
            Message::Stats(vm, at, r) => self.record(&vm, at, r),
            Message::Scale(host) => {
                self.host_view = host;
                self.scale_hover = None;
            }
            Message::ScaleHover(h) => self.scale_hover = h,
            Message::SortBy(s) => {
                self.descending = s != self.sort || !self.descending;
                self.sort = s;
            }
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let watch = Subscription::run_with(self.conn.clone(), givc::events).map(Message::Givc);
        if self.connected
            && self.popup.is_some()
            && self
                .selected_vm()
                .is_some_and(|v| v.state == State::Running)
        {
            Subscription::batch([
                watch,
                cosmic::iced::time::every(Duration::from_secs(1)).map(|_| Message::Tick),
            ])
        } else {
            watch
        }
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }
}

impl VmApplet {
    /// The selected VM, or gui-vm once the selected one has disappeared.
    fn selected_vm(&self) -> Option<&Vm> {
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
        self.confirm_stop = false;
        self.action_error = None;
        self.clear_stats();
    }

    fn clear_stats(&mut self) {
        self.history.clear();
        self.host.clear();
        self.latest = None;
        self.stale = false;
        self.last_poll = None;
        self.last_host_poll = None;
        self.vm_in_flight = false;
        self.host_in_flight = false;
    }

    fn fall_back(&mut self) {
        if self.selected != GUI_VM && !self.vms.iter().any(|v| v.name == self.selected) {
            self.select(GUI_VM.into());
        }
    }

    fn poll(&mut self) -> Task<cosmic::Action<Message>> {
        let Some(vm) = self.selected_vm().map(|v| v.name.clone()) else {
            return Task::none();
        };
        if !self.showing_stats() {
            return Task::none();
        }
        let (poll_vm, poll_host) = due(
            self.vm_in_flight,
            !self.host_unavailable,
            self.host_in_flight,
        );
        self.vm_in_flight |= poll_vm;
        self.host_in_flight |= poll_host;
        let names = poll_vm
            .then_some(vm)
            .into_iter()
            .chain(poll_host.then(|| givc::HOST.to_string()));
        // The agent's deltas span call to call, so time the call, not its reply.
        let at = Instant::now();
        Task::batch(names.map(|name| {
            Task::perform(givc::stats(self.conn.clone(), name.clone()), move |r| {
                cosmic::Action::App(Message::Stats(name.clone(), at, r))
            })
        }))
    }

    fn record(&mut self, vm: &str, at: Instant, r: Result<StatsResponse, String>) {
        if vm == givc::HOST {
            self.host_in_flight = false;
            match r {
                Ok(s) => push(&mut self.host, &mut self.last_host_poll, &s, at),
                Err(e) => {
                    if !self.host_unavailable {
                        tracing::warn!("host stats unavailable: {e}");
                    }
                    self.host_unavailable = true;
                    self.host_view = false;
                }
            }
        } else if vm == self.selected {
            self.vm_in_flight = false;
            if !self.showing_stats() {
                return;
            }
            match r {
                Ok(s) => {
                    push(&mut self.history, &mut self.last_poll, &s, at);
                    self.latest = Some(s);
                    self.stale = false;
                }
                Err(_) => self.stale = true,
            }
        }
    }

    fn act(&mut self, action: Action) -> Task<cosmic::Action<Message>> {
        if !self.allowed(action) {
            return Task::none();
        }
        let Some(vm) = self.selected_vm().cloned() else {
            return Task::none();
        };
        self.busy = true;
        self.confirm_stop = false;
        self.action_error = None;
        self.pending = Some(Pending {
            vm: vm.name.clone(),
            action,
            from: vm.state,
            since: Instant::now(),
        });
        if matches!(action, Action::Pause | Action::Stop) {
            self.clear_stats();
        }
        Task::perform(givc::act(self.conn.clone(), vm, action), |r| {
            cosmic::Action::App(Message::Acted(r))
        })
    }

    fn showing_stats(&self) -> bool {
        self.selected_transition().is_none()
            && self
                .selected_vm()
                .is_some_and(|v| v.state == State::Running)
    }

    fn header(&self) -> Element<'_, Message> {
        let Some(vm) = self.selected_vm() else {
            return padded_control(widget::text::body("No virtual machines")).into();
        };
        let dropdown = widget::responsive(move |size| self.dropdown(size.width))
            .width(Length::Fill)
            .height(Length::Shrink);

        let middle = if vm.state == State::Paused {
            Action::Resume
        } else {
            Action::Pause
        };
        let buttons = [Action::Start, middle, Action::Stop].map(|a| {
            let allowed = self.allowed(a);
            let button =
                widget::button::custom(tinted_icon(action_icon(a), ACTION_ICON_SIZE, allowed))
                    .class(cosmic::theme::Button::Icon)
                    .padding(cosmic::theme::spacing().space_xxs)
                    .on_press_maybe(allowed.then_some(Message::Act(a)));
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
        let kind = widget::row::with_capacity(3)
            .push(type_icon(vm.system))
            .push(secondary_caption(
                if vm.system { "System VM" } else { "App VM" }.into(),
            ))
            .push(help)
            .spacing(cosmic::theme::spacing().space_xxs)
            .align_y(Vertical::Center);
        padded_control(
            widget::column::with_capacity(2)
                .push(
                    widget::row::with_capacity(4)
                        .push(dropdown)
                        .extend(buttons)
                        .spacing(cosmic::theme::spacing().space_xxs)
                        .align_y(Vertical::Center),
                )
                .push(kind)
                .spacing(cosmic::theme::spacing().space_xxs),
        )
        .into()
    }

    fn dropdown(&self, width: f32) -> Element<'_, Message> {
        let Some(vm) = self.selected_vm() else {
            return widget::Space::new().into();
        };
        let dropdown = widget::button::custom(
            widget::row::with_capacity(4)
                .push(status_dot(vm.state))
                .push(
                    widget::text::body(vm.name.clone())
                        .class(cosmic::theme::Text::Custom(name_text))
                        .width(Length::Fill),
                )
                .push(secondary_caption(
                    self.selected_transition()
                        .map_or(state_name(vm.state), transition_label)
                        .into(),
                ))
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

    fn stats_view(&self) -> Vec<Element<'_, Message>> {
        let spacing = cosmic::theme::spacing();
        let mut out = Vec::with_capacity(5);

        let mut title = widget::row::with_capacity(2)
            .push(
                widget::text::heading("Resource usage")
                    .class(cosmic::theme::Text::Custom(name_text))
                    .width(Length::Fill),
            )
            .align_y(Vertical::Center);
        if !self.host_unavailable {
            title = title.push(self.scale_switch());
        }
        out.push(padded_control(title).into());

        let host_total = self.host.samples.back().map(|s| s.mem_total);
        let host_view = self.host_view && host_total.is_some();
        let ratio = |used: u64, total: u64| {
            if total == 0 {
                return 0.0;
            }
            #[allow(clippy::cast_precision_loss)]
            let v = used as f32 / total as f32;
            v.clamp(0.0, 1.0)
        };
        let cpu = |s: &model::Sample| {
            let v = if host_view {
                model::host_share(s.cpu, self.history.cpus, self.host.cpus)
            } else {
                s.cpu
            };
            v.clamp(0.0, 1.0)
        };
        let mem = |s: &model::Sample| {
            ratio(
                s.mem_used,
                if host_view {
                    host_total.unwrap_or(0)
                } else {
                    s.mem_total
                },
            )
        };
        let wants_host = self.host_view && !host_view;
        let last = self.history.samples.back().filter(|_| !wants_host);
        let (cpu_caption, mem_caption) = match last {
            None => (String::new(), String::new()),
            Some(s) if host_view => (
                format!("{} of {} host cores", self.history.cpus, self.host.cpus),
                format!("{} / {}", size(s.mem_used), size(host_total.unwrap_or(0))),
            ),
            Some(s) => (
                format!("{} vCPUs", self.history.cpus),
                format!("{} / {}", size(s.mem_used), size(s.mem_total)),
            ),
        };
        let (cpus, mems): (Vec<f32>, Vec<f32>) = if wants_host {
            (Vec::new(), Vec::new())
        } else {
            (
                self.history.samples.iter().map(cpu).collect(),
                self.history.samples.iter().map(mem).collect(),
            )
        };
        out.push(
            padded_control(
                widget::row::with_capacity(2)
                    .push(self.card("CPU", last.map(cpu), &cpus, cpu_caption, Graph::Cpu))
                    .push(self.card("Memory", last.map(mem), &mems, mem_caption, Graph::Mem))
                    .spacing(spacing.space_xs),
            )
            .into(),
        );

        if let Some(l) = self.latest.as_ref().and_then(|s| s.load.as_ref()) {
            out.push(
                padded_control(secondary_caption(format!(
                    "Last 60 s · Load {:.2} · {:.2} · {:.2}",
                    l.load1_min, l.load5_min, l.load15_min
                )))
                .into(),
            );
        }
        out.push(section_divider());
        out.push(
            padded_control(
                widget::text::heading("Top processes")
                    .class(cosmic::theme::Text::Custom(name_text)),
            )
            .into(),
        );
        let procs = self
            .latest
            .as_ref()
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
            let cpu = if self.host_view && self.host.cpus > 0 {
                format!(
                    "{:.1} %",
                    model::host_share(p.cpu, self.history.cpus, self.host.cpus)
                )
            } else {
                format!("{:.1} %", p.cpu)
            };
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
        out.push(padded_control(table).into());
        out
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

    fn card(
        &self,
        title: &'static str,
        value: Option<f32>,
        values: &[f32],
        caption: String,
        graph: Graph,
    ) -> Element<'_, Message> {
        let approx = if self.host_view { "≈ " } else { "" };
        let value = value.map_or_else(|| "—".into(), |v| format!("{approx}{:.0} %", v * 100.0));
        let balloon = self
            .ballooned
            .get(&self.selected)
            .filter(|_| matches!(graph, Graph::Mem))
            .copied();
        let mut captions = widget::row::with_capacity(4)
            .push(secondary_caption(caption))
            .push_maybe(balloon.map(balloon_hint))
            .push(widget::Space::new().width(Length::Fill))
            .spacing(cosmic::theme::spacing().space_xxs)
            .align_y(Vertical::Center);
        if self.stale {
            captions = captions.push(secondary_caption("stale".into()));
        }
        widget::container(
            widget::column::with_capacity(4)
                .push(
                    widget::row::with_capacity(4)
                        .push(cell(title.into(), !self.stale).width(Length::Fill))
                        .push(cell(value, !self.stale)),
                )
                .push(bars(values, graph))
                .push(captions)
                .spacing(cosmic::theme::spacing().space_xxs),
        )
        .padding(cosmic::theme::spacing().space_xs)
        .class(cosmic::theme::Container::Card)
        .width(Length::FillPortion(1))
        .into()
    }

    fn scale_switch(&self) -> Element<'static, Message> {
        let (host_view, hover) = (self.host_view, self.scale_hover);
        let word = |label: &'static str, host: bool| -> Element<'static, Message> {
            let active = host_view == host;
            let hovered = !active && hover == Some(host);
            let text =
                cosmic::iced::widget::rich_text([cosmic::iced::widget::span::<(), _>(label)
                    .underline(hovered)
                    .font(cosmic::font::Font {
                        weight: if active {
                            cosmic::iced::font::Weight::Bold
                        } else {
                            cosmic::iced::font::Weight::Normal
                        },
                        ..cosmic::font::default()
                    })])
                .size(12)
                .class(cosmic::theme::Text::Custom(if active || hovered {
                    accent_text
                } else {
                    name_text
                }));
            if active {
                return text.into();
            }
            widget::mouse_area(text)
                .interaction(cosmic::iced::mouse::Interaction::Pointer)
                .on_press(Message::Scale(host))
                .on_enter(Message::ScaleHover(Some(host)))
                .on_exit(Message::ScaleHover(None))
                .into()
        };
        widget::row::with_capacity(3)
            .push(word("VM", false))
            .push(secondary_caption("·".into()))
            .push(word("host", true))
            .spacing(cosmic::theme::spacing().space_xxxs)
            .align_y(Vertical::Center)
            .into()
    }

    fn menu(&self, width: f32) -> Element<'_, Message> {
        let (live, stopped) = model::ordered(&self.vms);
        let mut column = widget::column::with_capacity(live.len() + stopped.len() + 2)
            .extend(live.into_iter().map(vm_row));
        if !stopped.is_empty() {
            let spacing = cosmic::theme::spacing();
            column = column
                .push(
                    padded_control(divider::horizontal::default())
                        .padding([spacing.space_xxs, spacing.space_s]),
                )
                .push(padded_control(Element::from(secondary_caption(
                    "Stopped".into(),
                ))))
                .extend(stopped.into_iter().map(vm_row));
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

fn push(history: &mut History, last: &mut Option<Instant>, s: &StatsResponse, at: Instant) {
    let elapsed = at.saturating_duration_since(last.unwrap_or(at));
    *last = Some(at);
    if !elapsed.is_zero()
        && let Some(x) = model::sample(s, elapsed)
    {
        history.push(x);
    }
}

#[derive(Clone, Copy)]
enum Graph {
    Cpu,
    Mem,
}

/// Which of the VM and host calls to issue, skipping any still in flight.
fn due(vm_in_flight: bool, host: bool, host_in_flight: bool) -> (bool, bool) {
    (!vm_in_flight, host && !host_in_flight)
}

fn bars(values: &[f32], graph: Graph) -> Element<'static, Message> {
    let empty = model::HISTORY.saturating_sub(values.len());
    let row = widget::row::with_capacity(model::HISTORY)
        .extend((0..empty).map(|_| widget::Space::new().width(Length::Fill).into()))
        .extend(values.iter().map(|&v| {
            widget::container(widget::Space::new())
                .width(Length::Fill)
                .height(Length::Fixed(GRAPH_HEIGHT * v))
                .class(cosmic::theme::Container::custom(move |theme| {
                    let c = theme.cosmic();
                    let color: cosmic::iced::Color = match graph {
                        Graph::Cpu => c.accent.base.into(),
                        Graph::Mem => c.palette.accent_purple.into(),
                    };
                    cosmic::iced::widget::container::Style {
                        background: Some(color.into()),
                        ..Default::default()
                    }
                }))
                .into()
        }))
        .height(Length::Fill)
        .align_y(Vertical::Bottom);
    let line = || {
        widget::container(widget::Space::new())
            .width(Length::Fill)
            .height(Length::Fixed(1.0))
            .class(cosmic::theme::Container::custom(|theme| {
                cosmic::iced::widget::container::Style {
                    background: Some(name_color(theme).scale_alpha(GRID_ALPHA).into()),
                    ..Default::default()
                }
            }))
            .into()
    };
    let band = || widget::Space::new().height(Length::Fill).into();
    let grid =
        widget::column::with_children(vec![band(), line(), band(), line(), band(), line(), band()])
            .width(Length::Fill)
            .height(Length::Fill);
    widget::container(cosmic::iced::widget::stack![grid, row])
        .width(Length::Fill)
        .height(Length::Fixed(GRAPH_HEIGHT))
        .clip(true)
        .class(cosmic::theme::Container::custom(|theme| {
            let c = theme.cosmic();
            cosmic::iced::widget::container::Style {
                background: Some(cosmic::iced::Color::BLACK.scale_alpha(PLOT_SHADE).into()),
                border: cosmic::iced::Border {
                    radius: c.corner_radii.radius_xs.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        }))
        .into()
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

fn white_text(
    mut s: cosmic::widget::button::Style,
    _: &cosmic::Theme,
) -> cosmic::widget::button::Style {
    s.text_color = Some(cosmic::iced::Color::WHITE);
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
    }
}

fn transition_label(action: Action) -> &'static str {
    match action {
        Action::Start => "Starting…",
        Action::Pause => "Pausing…",
        Action::Resume => "Resuming…",
        Action::Stop => "Stopping…",
    }
}

fn action_name(action: Action) -> &'static str {
    match action {
        Action::Start => "Start",
        Action::Pause => "Pause",
        Action::Resume => "Resume",
        Action::Stop => "Stop",
    }
}

fn action_icon(action: Action) -> &'static str {
    match action {
        Action::Start | Action::Resume => "media-playback-start-symbolic",
        Action::Pause => "media-playback-pause-symbolic",
        Action::Stop => "media-playback-stop-symbolic",
    }
}

fn vm_row(vm: &Vm) -> Element<'static, Message> {
    menu_button(
        widget::row::with_capacity(3)
            .push(type_icon(vm.system))
            .push(widget::text::body(vm.name.clone()).width(Length::Fill))
            .push(secondary_caption(state_name(vm.state).into()))
            .push(status_dot(vm.state))
            .spacing(ICON_SPACING)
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
    .on_press(Message::Select(vm.name.clone()))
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

fn balloon_hint(b: Balloon) -> Element<'static, Message> {
    widget::tooltip(
        icon::from_svg_bytes(&include_bytes!("../data/balloon-symbolic.svg")[..])
            .symbolic(true)
            .icon()
            .size(TYPE_ICON_SIZE)
            .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(|theme| {
                cosmic::iced::widget::svg::Style {
                    color: Some(name_color(theme).scale_alpha(SECONDARY_ALPHA)),
                }
            }))),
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

fn accent_text(theme: &cosmic::Theme) -> cosmic::iced::widget::text::Style {
    cosmic::iced::widget::text::Style {
        color: Some(theme.cosmic().accent_text_color().into()),
        ..Default::default()
    }
}

fn name_text(theme: &cosmic::Theme) -> cosmic::iced::widget::text::Style {
    cosmic::iced::widget::text::Style {
        color: Some(name_color(theme)),
        ..Default::default()
    }
}

fn secondary_caption(caption: String) -> widget::Text<'static, cosmic::Theme> {
    widget::text::caption(caption).class(cosmic::theme::Text::Custom(|theme| {
        cosmic::iced::widget::text::Style {
            color: Some(secondary_color(theme)),
            ..Default::default()
        }
    }))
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
    fn due_skips_calls_in_flight() {
        assert_eq!(due(false, false, false), (true, false));
        assert_eq!(due(true, true, false), (false, true));
        assert_eq!(due(false, true, true), (true, false));
    }

    #[test]
    fn size_formats_kib_mib_and_gib() {
        assert_eq!(size(512 << 10), "512 KiB");
        assert_eq!(size(300 << 20), "300 MiB");
        assert_eq!(size(3 << 29), "1.5 GiB");
    }
}
