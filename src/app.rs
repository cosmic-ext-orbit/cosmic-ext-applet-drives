// SPDX-License-Identifier: GPL-3.0-only

use crate::fl;
use crate::monitor::DriveMonitor;
use cosmic::applet::{menu_button, padded_control};
use cosmic::iced::Length;
use cosmic::iced::futures::SinkExt;
use cosmic::iced::{Limits, Subscription, stream, window::Id};
use cosmic::prelude::*;
use cosmic::surface::action::LiveSettings;
use cosmic::widget;
use cosmic::widget::{column, row};
use cosmic_ext_applet_drives::{
    AppletMount, get_all_devices, open_path, send_notification, unmount,
};
use std::any::TypeId;
use std::borrow::Cow;
use std::collections::HashSet;
use std::future::pending;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Clone)]
struct EventReceiver(Arc<Mutex<tokio::sync::mpsc::UnboundedReceiver<()>>>);

impl Hash for EventReceiver {
    fn hash<H: Hasher>(&self, state: &mut H) {
        TypeId::of::<DriveMonitor>().hash(state);
    }
}

pub struct AppModel {
    core: cosmic::Core,
    popup: Option<Id>,
    appletmounts: Vec<AppletMount>,
    monitor: DriveMonitor,
    unmounting: HashSet<String>,
}

#[derive(Debug, Clone)]
pub enum Message {
    TogglePopup,
    PopupClosed(Id),
    Unmount(String),
    UnmountFinished(String),
    Open(Option<String>),
    RefreshMounts,
}

impl cosmic::Application for AppModel {
    type Executor = cosmic::executor::Default;
    type Flags = ();
    type Message = Message;
    const APP_ID: &'static str = "dev.cappsy.CosmicExtAppletDrives";

    fn core(&self) -> &cosmic::Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut cosmic::Core {
        &mut self.core
    }

    fn init(
        core: cosmic::Core,
        _flags: Self::Flags,
    ) -> (Self, Task<cosmic::Action<Self::Message>>) {
        let app = AppModel {
            core,
            appletmounts: get_all_devices().unwrap_or_default(),
            monitor: DriveMonitor::new(),
            popup: None,
            unmounting: HashSet::new(),
        };

        (app, Task::none())
    }

    fn on_close_requested(&self, id: Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    fn view(&self) -> Element<'_, Self::Message> {
        self.core
            .applet
            .icon_button("media-eject-symbolic")
            .on_press(Message::TogglePopup)
            .into()
    }

    fn view_window(&self, _id: Id) -> Element<'_, Self::Message> {
        let spacing = cosmic::theme::active().cosmic().spacing;
        let mut content_list = widget::column(vec![])
            .padding([spacing.space_xs, 0])
            .spacing(0)
            .width(Length::Fill);

        if self.appletmounts.is_empty() {
            content_list = content_list.push(
                widget::container(widget::text::heading(fl!("no-devices-mounted")))
                    .padding([spacing.space_xs, spacing.space_s]),
            );
        } else {
            let mut mounts_list = column!().spacing(0).width(Length::Fill);
            for entry in &self.appletmounts {
                mounts_list = mounts_list
                    .push(widget::Space::new().height(spacing.space_xs))
                    .push(
                        widget::container(
                            row!(
                                mount_icon(entry),
                                widget::button::custom(
                                    widget::text::heading(entry.label.as_str()).width(Length::Fill)
                                )
                                .on_press(Message::Open(Some(entry.path.clone())))
                                .class(cosmic::theme::Button::Text)
                                .width(Length::Fill)
                                .padding([spacing.space_xxxs, spacing.space_xxs]),
                                eject_button(entry, &self.unmounting),
                            )
                            .spacing(spacing.space_xxs)
                            .align_y(cosmic::iced::Alignment::Center),
                        )
                        .class(cosmic::theme::Container::Card)
                        .padding([spacing.space_xxs, spacing.space_xs]),
                    );
            }
            content_list = content_list.push(
                widget::container(
                    widget::scrollable(mounts_list)
                        .spacing(spacing.space_xxs)
                        .width(Length::Fill),
                )
                .padding([0, spacing.space_s]),
            );
        }

        content_list = content_list
            .push(
                padded_control(widget::divider::horizontal::default())
                    .padding([spacing.space_xxs, spacing.space_s]),
            )
            .push(
                menu_button(widget::text::body(fl!("open-file-manager")))
                    .on_press(Message::Open(None)),
            );

        self.core.applet.popup_container(content_list).into()
    }

    fn subscription(&self) -> Subscription<Self::Message> {
        let event_rx = EventReceiver(self.monitor.event_rx.clone());
        Subscription::run_with(event_rx, |event_rx| {
            let event_rx = event_rx.clone();
            stream::channel(
                1,
                |mut output: cosmic::iced::futures::channel::mpsc::Sender<Message>| async move {
                    while let Some(()) = event_rx.0.lock().await.recv().await {
                        let _ = output.send(Message::RefreshMounts).await;
                    }
                    pending::<()>().await;
                    unreachable!()
                },
            )
        })
    }

    fn update(&mut self, message: Self::Message) -> Task<cosmic::Action<Self::Message>> {
        match message {
            Message::Unmount(mountpoint) => {
                if !self.unmounting.insert(mountpoint.clone()) {
                    return Task::none();
                }
                let (done_tx, done_rx) = cosmic::iced::futures::channel::oneshot::channel();
                let target = mountpoint.clone();
                std::thread::spawn(move || {
                    if let Err(err) = unmount(&target) {
                        eprintln!("Error unmounting {target}: {err}");
                        send_notification(&fl!("unmount-failed"), &err);
                    }
                    let _ = done_tx.send(());
                });
                return Task::perform(
                    async move {
                        let _ = done_rx.await;
                        mountpoint
                    },
                    Message::UnmountFinished,
                )
                .map(cosmic::Action::App);
            }
            Message::UnmountFinished(mountpoint) => {
                self.unmounting.remove(&mountpoint);
                self.appletmounts = get_all_devices().unwrap_or_default();
            }
            Message::Open(mountpoint) => {
                open_path(mountpoint.as_deref());
            }
            Message::RefreshMounts => {
                self.appletmounts = get_all_devices().unwrap_or_default();
            }
            Message::TogglePopup => {
                return if let Some(p) = self.popup.take() {
                    cosmic::surface::surface_task(cosmic::surface::action::destroy_popup(p))
                } else {
                    cosmic::surface::surface_task(cosmic::surface::action::app_popup(
                        |_| LiveSettings::default(),
                        |app: &mut AppModel| {
                            let new_id = Id::unique();
                            app.popup.replace(new_id);
                            let mut popup_settings = app.core.applet.get_popup_settings(
                                app.core.main_window_id().unwrap(),
                                new_id,
                                None,
                                None,
                                None,
                            );
                            popup_settings.positioner.size_limits = Limits::NONE
                                .max_width(372.0)
                                .min_width(300.0)
                                .min_height(200.0)
                                .max_height(1080.0);
                            popup_settings
                        },
                        None,
                    ))
                };
            }
            Message::PopupClosed(id) => {
                if self.popup.as_ref() == Some(&id) {
                    self.popup = None;
                }
            }
        }
        Task::none()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }
}

fn mount_icon(entry: &AppletMount) -> widget::icon::Named {
    let names = entry.icon;
    let fallbacks = names[1..].iter().map(|name| Cow::Borrowed(*name)).collect();
    widget::icon::from_name(names[0]).fallback(Some(widget::icon::IconFallback::Names(fallbacks)))
}

fn eject_button<'a>(entry: &AppletMount, unmounting: &HashSet<String>) -> Element<'a, Message> {
    let mountpoint = entry.path.clone();
    if unmounting.contains(&mountpoint) {
        widget::button::custom(widget::progress_bar::indeterminate_circular().size(15.0))
            .class(cosmic::theme::Button::Icon)
            .padding(cosmic::theme::active().cosmic().space_xxs())
            .into()
    } else {
        widget::button::icon(widget::icon::from_name("media-eject-symbolic"))
            .icon_size(15)
            .on_press(Message::Unmount(mountpoint))
            .into()
    }
}
