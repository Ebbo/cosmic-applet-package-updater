use cosmic::app::{Core, Task};
use cosmic::cosmic_config::Config;
use cosmic::iced::{time, Subscription, window::Id, Limits};
use cosmic::iced::platform_specific::shell::wayland::commands::popup::{destroy_popup, get_popup};
use cosmic::iced::window;
use cosmic::iced::Length;
use cosmic::widget::{
    autosize, button, radio, scrollable, segmented_button, segmented_control, settings, text,
    text_input, toggler, Column, Row,
};
use cosmic::Element;
use std::time::{Duration, Instant};
use std::path::PathBuf;

use crate::config::PackageUpdaterConfig;
use crate::package_manager::{
    PackageManager, PackageManagerDetector, PackageSource, PackageUpdate, UpdateChecker, UpdateInfo,
};

pub struct CosmicAppletPackageUpdater {
    core: Core,
    popup: Option<Id>,
    active_tab: PopupTab,
    tab_model: segmented_button::SingleSelectModel,
    config: PackageUpdaterConfig,
    config_handler: Config,
    update_info: UpdateInfo,
    last_check: Option<Instant>,
    checking_updates: bool,
    error_message: Option<String>,
    available_package_managers: Vec<PackageManager>,
    has_flatpak: bool,
    ignore_next_sync: bool,
    interval_input: String,
    last_notified_count: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupTab {
    Updates,
    Settings,
}

#[derive(Debug, Clone)]
pub enum Message {
    TogglePopup,
    PopupClosed(Id),
    SwitchTab(segmented_button::Entity),
    CheckForUpdates,
    DelayedStartupCheck,
    UpdatesChecked(Result<UpdateInfo, String>),
    ConfigChanged(PackageUpdaterConfig),
    LaunchTerminalUpdate,
    TerminalFinished,
    Timer,
    DiscoverPackageManagers,
    SelectPackageManager(PackageManager),
    SetCheckIntervalInput(String),
    ToggleAutoCheck(bool),
    ToggleIncludeAur(bool),
    ToggleIncludeFlatpak(bool),
    ToggleShowNotifications(bool),
    ToggleShowUpdateCount(bool),
    SetPreferredTerminal(String),
    SyncFileChanged,
}

impl cosmic::Application for CosmicAppletPackageUpdater {
    type Executor = cosmic::executor::Default;
    type Flags = ();
    type Message = Message;

    const APP_ID: &'static str = "com.github.cosmic_ext.PackageUpdater";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }

    fn init(core: Core, _flags: Self::Flags) -> (Self, Task<Self::Message>) {
        let (config_handler, config) = PackageUpdaterConfig::load();
        let available_package_managers = PackageManagerDetector::detect_available();
        let has_flatpak = PackageManagerDetector::has_flatpak();
        let interval_input = config.check_interval_minutes.to_string();

        let tab_model = segmented_button::Model::builder()
            .insert(|b| b.text("Updates").data(PopupTab::Updates).activate())
            .insert(|b| b.text("Settings").data(PopupTab::Settings))
            .build();

        let app = Self {
            core,
            popup: None,
            active_tab: PopupTab::Updates,
            tab_model,
            config,
            config_handler,
            update_info: UpdateInfo::new(),
            last_check: None,
            checking_updates: false,
            error_message: None,
            available_package_managers,
            has_flatpak,
            ignore_next_sync: true,
            interval_input,
            last_notified_count: None,
        };

        let mut tasks = vec![];

        // Auto-discover package managers on startup if none is configured
        if app.config.package_manager.is_none() {
            tasks.push(Task::done(cosmic::Action::App(Message::DiscoverPackageManagers)));
        }

        // Check for updates on startup if enabled and package manager is available
        if app.config.auto_check_on_startup {
            if app.config.package_manager.is_some() {
                // Add a delay to allow system to stabilize
                tasks.push(Task::perform(
                    async move {
                        tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
                    },
                    |_| cosmic::Action::App(Message::CheckForUpdates),
                ));
            } else {
                // Delay the update check until after package manager discovery
                tasks.push(Task::done(cosmic::Action::App(Message::DelayedStartupCheck)));
            }
        }

        (app, Task::batch(tasks))
    }

    fn on_close_requested(&self, id: Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    fn view(&self) -> Element<'_, Self::Message> {
        if self.config.show_update_count {
            // Always show custom button with icon and count (empty string when 0)
            let count_text = if self.update_info.total_updates > 0 {
                format!("{}", self.update_info.total_updates)
            } else {
                String::new()
            };

            let custom_button = button::custom(
                Row::new()
                    .align_y(cosmic::iced::Alignment::Center)
                    .spacing(2)
                    .push(cosmic::widget::icon::from_name(self.get_icon_name()).size(16))
                    .push(text(count_text).size(12))
            )
            .padding([8, 4])
            .class(cosmic::theme::Button::AppletIcon)
            .on_press(Message::TogglePopup);

            let limits = Limits::NONE.min_width(1.0).min_height(1.0);

            let content: Element<_> = if self.update_info.has_updates() {
                cosmic::widget::mouse_area(custom_button)
                    .on_middle_press(Message::LaunchTerminalUpdate)
                    .into()
            } else {
                custom_button.into()
            };

            autosize::autosize(content, cosmic::widget::Id::unique())
                .limits(limits)
                .into()
        } else {
            let icon_button = self.core
                .applet
                .icon_button(self.get_icon_name())
                .on_press(Message::TogglePopup);

            if self.update_info.has_updates() {
                cosmic::widget::mouse_area(icon_button)
                    .on_middle_press(Message::LaunchTerminalUpdate)
                    .into()
            } else {
                icon_button.into()
            }
        }
    }

    fn view_window(&self, _id: Id) -> Element<'_, Self::Message> {
        let cosmic::cosmic_theme::Spacing { space_m, .. } =
            cosmic::theme::active().cosmic().spacing;

        let tabs = segmented_control::horizontal(&self.tab_model)
            .on_activate(Message::SwitchTab)
            .width(Length::Fill);

        let tab_content = match self.active_tab {
            PopupTab::Updates => self.view_updates_tab(),
            PopupTab::Settings => self.view_settings_tab(),
        };

        let content = Column::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .spacing(space_m)
            .padding([space_m, space_m, space_m, space_m])
            .push(tabs)
            .push(
                cosmic::widget::container(tab_content)
                    .width(Length::Fill)
                    .height(Length::Fill),
            );

        self.core
            .applet
            .popup_container(content)
            .limits(
                Limits::NONE
                    .min_width(400.0)
                    .max_width(400.0)
                    .min_height(500.0)
                    .max_height(500.0),
            )
            .into()
    }

    fn update(&mut self, message: Self::Message) -> Task<Self::Message> {
        match message {
            Message::TogglePopup => self.handle_toggle_popup(),
            Message::PopupClosed(id) => self.handle_popup_closed(id),
            Message::SwitchTab(tab) => self.handle_switch_tab(tab),
            Message::CheckForUpdates => {
                if let Some(pm) = self.config.package_manager {
                    self.checking_updates = true;
                    self.error_message = None;
                    let checker = UpdateChecker::new(pm);
                    let include_aur = self.config.include_aur_updates;
                    let include_flatpak = self.config.include_flatpak_updates;
                    return Task::perform(
                        async move {
                            checker.check_updates(include_aur, include_flatpak).await
                        },
                        |result| cosmic::Action::App(Message::UpdatesChecked(result.map_err(|e| e.to_string()))),
                    );
                }
                Task::none()
            }
            Message::UpdatesChecked(result) => {
                self.checking_updates = false;
                match result {
                    Ok(update_info) => {
                        let total = update_info.total_updates;
                        self.update_info = update_info;
                        self.last_check = Some(Instant::now());
                        self.error_message = None;

                        if total == 0 {
                            self.last_notified_count = None;
                        } else if self.config.show_notifications
                            && self.last_notified_count != Some(total)
                        {
                            self.last_notified_count = Some(total);
                            return Task::perform(
                                Self::send_update_notification(total),
                                |_| cosmic::Action::None,
                            );
                        }
                    }
                    Err(error) => {
                        // Handle specific Wayland errors that might occur after system updates
                        if error.contains("Protocol error") || error.contains("wl_surface") {
                            self.error_message = Some("Display system updated. Please restart the applet if issues persist.".to_string());
                        } else {
                            self.error_message = Some(error);
                        }
                    }
                }
                Task::none()
            }
            Message::LaunchTerminalUpdate => {
                if let Some(pm) = self.config.package_manager {
                    let terminal = if self.config.preferred_terminal.trim().is_empty() {
                        "cosmic-term".to_string()
                    } else {
                        self.config.preferred_terminal.clone()
                    };
                    let command = pm.system_update_command_with_flatpak(self.config.include_flatpak_updates);

                    return Task::perform(
                        async move {
                            // Create a unique marker file to track when the terminal closes
                            let runtime_dir = std::env::var("XDG_RUNTIME_DIR")
                                .unwrap_or_else(|_| "/tmp".to_string());
                            let ts = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_millis();
                            let marker_file = format!(
                                "{}/cosmic-package-updater-terminal-{}-{}.marker",
                                runtime_dir,
                                std::process::id(),
                                ts
                            );

                            // Create the marker file
                            let _ = std::fs::File::create(&marker_file);

                            // Build command that always removes marker file on exit (even if window is closed)
                            let wrapped_command = format!(
                                "trap 'rm -f \"{marker}\"' EXIT; {cmd}; echo \"\"; echo \"Press Enter to exit...\"; read _",
                                cmd = command,
                                marker = marker_file
                            );

                            // Spawn the terminal (it will return immediately due to daemonization)
                            match tokio::process::Command::new(&terminal)
                                .arg("-e")
                                .arg("sh")
                                .arg("-c")
                                .arg(&wrapped_command)
                                .spawn()
                            {
                                Ok(_) => {
                                    // Poll for marker file deletion (terminal closed)
                                    loop {
                                        if !std::path::Path::new(&marker_file).exists() {
                                            break;
                                        }
                                        tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
                                    }

                                    // Add a delay to allow system to stabilize after update
                                    tokio::time::sleep(tokio::time::Duration::from_secs(3)).await;
                                }
                                Err(e) => {
                                    eprintln!("Failed to launch terminal '{}': {}", terminal, e);
                                    // Clean up marker file on error
                                    let _ = std::fs::remove_file(&marker_file);
                                }
                            }
                        },
                        |()| cosmic::Action::App(Message::TerminalFinished),
                    );
                }
                Task::none()
            }
            Message::TerminalFinished => {
                // Terminal has finished, trigger update check immediately
                Task::done(cosmic::Action::App(Message::CheckForUpdates))
            }
            Message::ConfigChanged(config) => {
                let old_package_manager = self.config.package_manager;
                self.config = config;
                PackageUpdaterConfig::set_entry(&self.config_handler, &self.config);

                // If package manager was just auto-configured and startup check is enabled,
                // trigger the delayed startup check
                if old_package_manager.is_none() && self.config.package_manager.is_some() && self.config.auto_check_on_startup {
                    Task::done(cosmic::Action::App(Message::DelayedStartupCheck))
                } else {
                    Task::none()
                }
            }
            Message::Timer => {
                // Automatically check for updates if a package manager is configured
                // and we're not already checking
                if !self.checking_updates && self.config.package_manager.is_some() {
                    Task::done(cosmic::Action::App(Message::CheckForUpdates))
                } else {
                    Task::none()
                }
            }
            Message::DiscoverPackageManagers => {
                self.available_package_managers = PackageManagerDetector::detect_available();
                self.has_flatpak = PackageManagerDetector::has_flatpak();
                if self.config.package_manager.is_none() {
                    if let Some(preferred) = PackageManagerDetector::get_preferred() {
                        let mut config = self.config.clone();
                        config.package_manager = Some(preferred);
                        return Task::done(cosmic::Action::App(Message::ConfigChanged(config)));
                    }
                }
                Task::none()
            }
            Message::DelayedStartupCheck => {
                // Triggered after package manager discovery to perform startup update check
                if self.config.auto_check_on_startup && self.config.package_manager.is_some() {
                    // Add a delay to allow system to stabilize
                    Task::perform(
                        async move {
                            tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
                        },
                        |_| cosmic::Action::App(Message::CheckForUpdates),
                    )
                } else {
                    Task::none()
                }
            }
            Message::SelectPackageManager(pm) => {
                let mut config = self.config.clone();
                config.package_manager = Some(pm);
                Task::done(cosmic::Action::App(Message::ConfigChanged(config)))
            }
            Message::SetCheckIntervalInput(input) => {
                self.interval_input = input.clone();
                if let Ok(parsed) = input.trim().parse::<u32>() {
                    let clamped = parsed.clamp(1, 1440);
                    let mut config = self.config.clone();
                    config.check_interval_minutes = clamped;
                    return Task::done(cosmic::Action::App(Message::ConfigChanged(config)));
                }
                Task::none()
            }
            Message::ToggleAutoCheck(enabled) => {
                let mut config = self.config.clone();
                config.auto_check_on_startup = enabled;
                Task::done(cosmic::Action::App(Message::ConfigChanged(config)))
            }
            Message::ToggleIncludeAur(enabled) => {
                let mut config = self.config.clone();
                config.include_aur_updates = enabled;
                Task::done(cosmic::Action::App(Message::ConfigChanged(config)))
            }
            Message::ToggleIncludeFlatpak(enabled) => {
                let mut config = self.config.clone();
                config.include_flatpak_updates = enabled;
                Task::done(cosmic::Action::App(Message::ConfigChanged(config)))
            }
            Message::ToggleShowNotifications(enabled) => {
                let mut config = self.config.clone();
                config.show_notifications = enabled;
                Task::done(cosmic::Action::App(Message::ConfigChanged(config)))
            }
            Message::ToggleShowUpdateCount(enabled) => {
                let mut config = self.config.clone();
                config.show_update_count = enabled;
                Task::done(cosmic::Action::App(Message::ConfigChanged(config)))
            }
            Message::SetPreferredTerminal(terminal) => {
                let mut config = self.config.clone();
                config.preferred_terminal = terminal;
                Task::done(cosmic::Action::App(Message::ConfigChanged(config)))
            }
            Message::SyncFileChanged => {
                // Ignore the first sync event on startup (file creation triggers watcher)
                if self.ignore_next_sync {
                    self.ignore_next_sync = false;
                    return Task::none();
                }

                // Another instance completed an update check, sync our state
                // Only sync if we're not already checking and haven't checked very recently
                if !self.checking_updates && self.config.package_manager.is_some() {
                    let should_sync = self.last_check.map_or(true, |last| {
                        last.elapsed().as_secs() > 10 // Only sync if our last check was more than 10 seconds ago
                    });

                    if should_sync {
                        Task::done(cosmic::Action::App(Message::CheckForUpdates))
                    } else {
                        Task::none()
                    }
                } else {
                    Task::none()
                }
            }
        }
    }

    fn subscription(&self) -> Subscription<Self::Message> {
        let mut subscriptions = vec![];

        // Timer subscription for periodic checks
        if self.config.package_manager.is_some() {
            let timer_subscription = time::every(Duration::from_secs(self.config.check_interval_minutes as u64 * 60))
                .map(|_| Message::Timer);
            subscriptions.push(timer_subscription);

            // File watcher subscription to sync with other instances
            let sync_subscription = Subscription::run_with(
                "sync_watcher",
                |_| Self::watch_sync_file()
            );
            subscriptions.push(sync_subscription);
        }

        if subscriptions.is_empty() {
            Subscription::none()
        } else {
            Subscription::batch(subscriptions)
        }
    }
}

impl CosmicAppletPackageUpdater {
    async fn send_update_notification(total_updates: usize) {
        let Ok(connection) = zbus::Connection::session().await else {
            return;
        };
        let body = if total_updates == 1 {
            "1 package update is available.".to_string()
        } else {
            format!("{total_updates} package updates are available.")
        };
        let hints: std::collections::HashMap<&str, zbus::zvariant::Value<'_>> =
            std::collections::HashMap::new();
        let _ = connection
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    "Package Updater",
                    0u32,
                    "software-update-available-symbolic",
                    "Updates Available",
                    body,
                    Vec::<&str>::new(),
                    hints,
                    5000i32,
                ),
            )
            .await;
    }

    fn get_sync_path() -> PathBuf {
        let runtime_dir = std::env::var("XDG_RUNTIME_DIR")
            .unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(runtime_dir).join("cosmic-package-updater.sync")
    }

    fn watch_sync_file() -> impl futures::Stream<Item = Message> {
        use notify::{Watcher, RecursiveMode, Event};
        use futures::channel::mpsc;
        use futures::StreamExt;

        async_stream::stream! {
            let sync_path = Self::get_sync_path();

            // Ensure the parent directory exists
            if let Some(parent) = sync_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }

            // Create the sync file if it doesn't exist
            if !sync_path.exists() {
                let _ = std::fs::File::create(&sync_path);
            }

            let (tx, mut rx) = mpsc::unbounded();

            let mut watcher = match notify::recommended_watcher(move |res: Result<Event, _>| {
                if let Ok(event) = res {
                    if event.kind.is_modify() || event.kind.is_create() {
                        let _ = tx.unbounded_send(());
                    }
                }
            }) {
                Ok(w) => w,
                Err(e) => {
                    eprintln!("Failed to create file watcher: {}", e);
                    return;
                }
            };

            if let Err(e) = watcher.watch(&sync_path, RecursiveMode::NonRecursive) {
                eprintln!("Failed to watch sync file: {}", e);
                return;
            }

            while rx.next().await.is_some() {
                // Small delay to avoid rapid fire events
                tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
                yield Message::SyncFileChanged;
            }
        }
    }

    fn handle_toggle_popup(&mut self) -> Task<Message> {
        if let Some(p) = self.popup.take() {
            destroy_popup(p)
        } else {
            // Add error handling for popup creation
            if let Some(main_window_id) = self.core.main_window_id() {
                let new_id = Id::unique();
                self.popup.replace(new_id);
                let mut popup_settings = self.core.applet.get_popup_settings(
                    main_window_id,
                    new_id,
                    None,
                    None,
                    None,
                );
                popup_settings.positioner.size_limits = Limits::NONE
                    .max_width(400.0)
                    .min_width(400.0)
                    .min_height(500.0)
                    .max_height(500.0);

                Task::batch(vec![
                    get_popup(popup_settings),
                    window::gain_focus(new_id),
                ])
            } else {
                eprintln!("Failed to get main window ID for popup");
                self.error_message = Some("Unable to open popup window".to_string());
                Task::none()
            }
        }
    }

    fn handle_popup_closed(&mut self, id: Id) -> Task<Message> {
        if self.popup.as_ref() == Some(&id) {
            self.popup = None;
            self.active_tab = PopupTab::Updates;
            self.tab_model.activate_position(0);
        }
        Task::none()
    }

    fn handle_switch_tab(&mut self, entity: segmented_button::Entity) -> Task<Message> {
        self.tab_model.activate(entity);
        if let Some(&tab) = self.tab_model.data::<PopupTab>(entity) {
            self.active_tab = tab;
        }
        Task::none()
    }

    fn get_icon_name(&self) -> &'static str {
        if self.checking_updates {
            "view-refresh-symbolic"
        } else if self.error_message.is_some() {
            "dialog-error-symbolic"
        } else if self.update_info.has_updates() {
            "software-update-available-symbolic"
        } else {
            "package-x-generic-symbolic"
        }
    }

    fn last_checked_text(&self) -> Option<String> {
        let elapsed = self.last_check?.elapsed().as_secs();
        Some(match elapsed {
            0..=59 => "Checked just now".to_string(),
            60..=3599 => format!("Checked {} min ago", elapsed / 60),
            _ => format!("Checked {} h ago", elapsed / 3600),
        })
    }

    fn source_breakdown(&self) -> Option<String> {
        let info = &self.update_info;
        let parts: Vec<String> = [
            (info.official_updates, "system"),
            (info.aur_updates, "AUR"),
            (info.flatpak_updates, "Flatpak"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect();

        (parts.len() > 1).then(|| parts.join(" · "))
    }

    fn pill_button<'a>(
        label: &'a str,
        class: cosmic::theme::Button,
        on_press: Option<Message>,
    ) -> Element<'a, Message> {
        let cosmic::cosmic_theme::Spacing { space_l, space_s, .. } =
            cosmic::theme::active().cosmic().spacing;
        button::custom(
            cosmic::widget::container(text::body(label))
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fixed(f32::from(space_l)))
        .padding([0, space_s])
        .class(class)
        .on_press_maybe(on_press)
        .into()
    }

    fn package_row(package: &PackageUpdate) -> Element<'_, Message> {
        let row = Row::new()
            .spacing(cosmic::theme::active().cosmic().spacing.space_s)
            .align_y(cosmic::iced::Alignment::Center)
            .push(text::body(&package.name).width(Length::Fill))
            .push(text::caption(&package.new_version));

        if package.current_version == "unknown" {
            row.into()
        } else {
            cosmic::widget::tooltip(
                row,
                text::caption(format!("{} → {}", package.current_version, package.new_version)),
                cosmic::widget::tooltip::Position::Bottom,
            )
            .into()
        }
    }

    fn view_updates_tab(&self) -> Element<'_, Message> {
        let cosmic::cosmic_theme::Spacing { space_xxs, space_xs, space_s, .. } =
            cosmic::theme::active().cosmic().spacing;
        let info = &self.update_info;

        // Status card
        let (icon_name, title) = if self.checking_updates {
            ("view-refresh-symbolic", "Checking for updates…".to_string())
        } else if self.error_message.is_some() {
            ("dialog-error-symbolic", "Update check failed".to_string())
        } else if info.has_updates() {
            let noun = if info.total_updates == 1 { "update" } else { "updates" };
            (
                "software-update-available-symbolic",
                format!("{} {noun} available", info.total_updates),
            )
        } else {
            ("emblem-ok-symbolic", "System is up to date".to_string())
        };

        let mut status_text = Column::new().spacing(space_xxs).push(text::title4(title));
        if let Some(error) = &self.error_message {
            status_text = status_text.push(text::caption(error));
        } else if let Some(breakdown) = self.source_breakdown() {
            status_text = status_text.push(text::caption(breakdown));
        }
        if let Some(checked) = self.last_checked_text() {
            status_text = status_text.push(text::caption(checked));
        }

        let status_card = cosmic::widget::container(
            Row::new()
                .spacing(space_s)
                .align_y(cosmic::iced::Alignment::Center)
                .push(cosmic::widget::icon::from_name(icon_name).size(32))
                .push(status_text.width(Length::Fill)),
        )
        .class(cosmic::style::Container::Card)
        .padding(space_s)
        .width(Length::Fill);

        // Actions
        let check_label = if self.checking_updates { "Checking…" } else { "Check now" };
        let mut actions = Row::new().width(Length::Fill).spacing(space_xs).push(
            Self::pill_button(
                check_label,
                cosmic::theme::Button::Standard,
                (!self.checking_updates).then_some(Message::CheckForUpdates),
            ),
        );
        if info.has_updates() {
            actions = actions.push(Self::pill_button(
                "Update system",
                cosmic::theme::Button::Suggested,
                Some(Message::LaunchTerminalUpdate),
            ));
        }

        let mut content = Column::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .spacing(space_s)
            .push(status_card)
            .push(actions);

        // Package list
        if info.has_updates() {
            let groups: [(&str, PackageSource); 3] = [
                ("System", PackageSource::Official),
                ("AUR", PackageSource::Aur),
                ("Flatpak", PackageSource::Flatpak),
            ];
            let non_empty = groups
                .iter()
                .filter(|(_, source)| info.packages.iter().any(|p| p.source == *source))
                .count();

            let mut list = Column::new().spacing(space_xs).padding([0, space_s, 0, 0]);
            for (label, source) in groups {
                let packages: Vec<_> = info.packages.iter().filter(|p| p.source == source).collect();
                if packages.is_empty() {
                    continue;
                }
                if non_empty > 1 {
                    list = list.push(text::caption_heading(format!("{label} · {}", packages.len())));
                }
                for package in packages {
                    list = list.push(Self::package_row(package));
                }
            }

            content = content
                .push(text::heading("Packages"))
                .push(
                    cosmic::widget::container(
                        scrollable(list).height(Length::Fill),
                    )
                    .class(cosmic::style::Container::Card)
                    .padding(space_s)
                    .width(Length::Fill)
                    .height(Length::Fill),
                )
                .push(text::caption("Tip: middle-click the panel icon to update"));
        }

        content.into()
    }

    fn view_settings_tab(&self) -> Element<'_, Message> {
        let cosmic::cosmic_theme::Spacing { space_s, .. } = cosmic::theme::active().cosmic().spacing;
        let config = &self.config;

        // Package manager
        let mut manager_section = settings::section().title("Package manager");
        if self.available_package_managers.is_empty() {
            manager_section = manager_section
                .add(text::body("No package managers found"))
                .add(button::standard("Detect again").on_press(Message::DiscoverPackageManagers));
        } else {
            for &pm in &self.available_package_managers {
                manager_section = manager_section.add(radio(
                    pm.name(),
                    pm,
                    config.package_manager,
                    Message::SelectPackageManager,
                ));
            }
        }

        // Checking behaviour
        let mut checks_section = settings::section()
            .title("Checking")
            .add(settings::item(
                "Interval (minutes)",
                text_input("60", &self.interval_input)
                    .on_input(Message::SetCheckIntervalInput)
                    .width(Length::Fixed(80.0)),
            ))
            .add(settings::item(
                "Check on startup",
                toggler(config.auto_check_on_startup).on_toggle(Message::ToggleAutoCheck),
            ));
        if config.package_manager.is_some_and(|pm| pm.supports_aur()) {
            checks_section = checks_section.add(settings::item(
                "Include AUR",
                toggler(config.include_aur_updates).on_toggle(Message::ToggleIncludeAur),
            ));
        }
        if self.has_flatpak && config.package_manager != Some(PackageManager::Flatpak) {
            checks_section = checks_section.add(settings::item(
                "Include Flatpak",
                toggler(config.include_flatpak_updates).on_toggle(Message::ToggleIncludeFlatpak),
            ));
        }

        // Appearance and launching
        let general_section = settings::section()
            .title("General")
            .add(settings::item(
                "Notifications",
                toggler(config.show_notifications).on_toggle(Message::ToggleShowNotifications),
            ))
            .add(settings::item(
                "Show count in panel",
                toggler(config.show_update_count).on_toggle(Message::ToggleShowUpdateCount),
            ))
            .add(settings::item(
                "Terminal",
                text_input("cosmic-term", &config.preferred_terminal)
                    .on_input(Message::SetPreferredTerminal)
                    .width(Length::Fixed(160.0)),
            ));

        scrollable(
            Column::new()
                .spacing(space_s)
                .padding([0, space_s, 0, 0])
                .push(manager_section)
                .push(checks_section)
                .push(general_section),
        )
        .height(Length::Fill)
        .into()
    }
}