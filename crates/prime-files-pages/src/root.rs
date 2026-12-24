//! Root view of the Explorer window — one of the app's two top-level "pillars"
//! (the other being the launcher window, `prime-files-launcher`, added in P3).
//!
//! This lives in `prime-files-pages` rather than the binary because it is the
//! Explorer pillar's window root: it owns the page entities and routes between
//! them, depending only downward on `prime-files-ui` (chrome) and `prime-files-services`
//! (search). The binary just opens a window hosting this view; the future
//! launcher window will be a symmetric root in `prime-files-launcher`.

use prime_files_core::{t, tf};
use crate::explorer::ExplorerPage;
use crate::explorer::StatusLevel;
use crate::{
    PageKind, git::GitPage, s3::S3Page,
    settings::{SettingsPage, SettingsSection},
};
use gpui::{
    AnyElement, App, AsyncWindowContext, Context, Entity, FocusHandle, Focusable,
    InteractiveElement, Render, WeakEntity, Window, div, prelude::*, px, rgb,
};
use gpui_component::resizable::ResizableState;
use gpui_component::{Icon, IconName, Root, Theme, ThemeMode as GpuiThemeMode, WindowExt as _};
use prime_files_core::config::{self, Config, ConfigOverride, ConfigWatcher};
use prime_files_core::telemetry::LogErr;
use prime_files_services::fs::trash::Ledger as TrashLedger;
use prime_files_services::search::SearchService;
use prime_files_store::KvStore;
use prime_files_ui::components::layout::footer::{FooterProps, StatusTone, footer};
use prime_files_ui::components::layout::unified_toolbar::{
    AccountMenuAction, AccountMenuCommand, unified_toolbar,
};
use prime_files_ui::theme::theme;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

/// Fast enough for the indexing bar to move smoothly, slow enough to cost
/// nothing while there is nothing to index.
const PROGRESS_POLL_INTERVAL: Duration = Duration::from_millis(100);

// The explorer's own status levels, in the terms the footer paints in. Two
// vocabularies rather than one because `prime-files-ui` knows nothing about file
// operations and should not: what reaches it is how a message should read, not
// what produced it.
fn tone_of(level: StatusLevel) -> StatusTone {
    match level {
        StatusLevel::Info => StatusTone::Normal,
        StatusLevel::Warning => StatusTone::Warning,
        StatusLevel::Error => StatusTone::Error,
    }
}

/// The application root view that hosts the page sidebar, the active page, and
/// the shared configuration and search state.
pub struct RootView {
    current_page: PageKind,
    focus_handle: FocusHandle,
    // Page entities
    explorer: Entity<ExplorerPage>,
    git: Entity<GitPage>,
    s3: Entity<S3Page>,
    settings: Entity<SettingsPage>,
    // The welcome screen, while `ui.welcome_done` is false: it covers the
    // pages until it is finished or skipped.
    welcome: Option<Entity<crate::welcome::WelcomePage>>,
    search_service: Option<Arc<SearchService>>,
    indexing_progress: Option<f32>,
    // Currently-applied configuration and the inputs needed to recompute it on
    // hot reload: the file path and the env/CLI override layers that sit above
    // the file (config.md §3).
    config: Config,
    config_path: PathBuf,
    config_overrides: Vec<ConfigOverride>,
    // Latest config load error, surfaced in the footer. Held here (not in the
    // explorer's transient status) so it is not cleared by an explorer
    // directory reload and survives across pages.
    config_status: Option<String>,
    // Kept alive for the window's lifetime so the OS watch is not dropped.
    _config_watcher: Option<ConfigWatcher>,
    // The Name box, file types and Open/Cancel while a browser's Open dialog
    // waits on Prime Files (`picking_bar`).
    /// The dialog this window was brought forward to answer: with several
    /// windows open, a "Save as" belongs to one.
    pub(crate) picking_target: isize,
    /// Opened for that dialog alone, and closed with it.
    pub(crate) save_window: bool,
    pub(crate) picking_bar: Option<crate::picking_bar::PickingBar>,
    // This window among the Shell's folder windows, so a "show in folder"
    // aimed at the folder it shows selects the file here (issue #56), and
    // the folder it was last placed on.
    shell_window: Option<crate::shell_window::ShellWindow>,
    shell_folder: String,
}

impl RootView {
    /// Build the Explorer window root: instantiate the page entities and start
    /// the indexing-progress poll. `resizable` is created at the application
    /// level and the search service is initialized by the binary (it owns the
    /// async runtime), keeping `prime-files-pages` free of runtime concerns.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        resizable: Entity<ResizableState>,
        search_service: Option<Arc<SearchService>>,
        store: Option<Arc<dyn KvStore>>,
        trash_ledger: TrashLedger,
        config: Config,
        config_path: PathBuf,
        config_overrides: Vec<ConfigOverride>,
        config_error: Option<String>,
        primary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();

        let restore_tabs = config.explorer.restore_tabs;
        let explorer = cx.new(|cx| {
            ExplorerPage::new(
                resizable,
                search_service.clone(),
                store,
                trash_ledger,
                restore_tabs,
                window,
                cx,
            )
        });
        let git = cx.new(|_cx| GitPage::new());
        let s3 = cx.new(|_cx| S3Page::new());
        let settings = cx.new(SettingsPage::new);

        let mut view = RootView {
            current_page: PageKind::Explorer,
            focus_handle,
            explorer,
            git,
            s3,
            settings,
            welcome: None,
            search_service,
            indexing_progress: Some(1.0), // Start as hidden/done
            // Start from defaults so the initial `apply_config` below treats the
            // loaded config as a change and applies theme + ui uniformly.
            config: Config::default(),
            config_path,
            config_overrides,
            config_status: None,
            _config_watcher: None,
            picking_target: 0,
            save_window: false,
            picking_bar: None,
            shell_window: None,
            shell_folder: String::new(),
        };
        view.start_progress_loop(window, cx);
        view.start_shell_window(window, cx);
        view.apply_config(config, config_error, window, cx);
        view.start_config_watch(window, cx);
        // Once per run, in the main window; each answers through the window
        // used last (`crate::windows`).
        if primary {
            crate::ipc::serve(window, cx);
            crate::file_dialog::watch(window, cx);
            crate::quick_search::install(cx);
            crate::reveal::watch(window, cx);
            view.start_updates(window, cx);
        }
        cx.observe_window_activation(window, |root, window, cx| {
            if window.is_window_active() {
                crate::windows::touch(window, cx);
                root.follow_explorer_visit(window, cx);
            }
        })
        .detach();
        // `system` was resolved only when the config was applied, so a switch
        // between light and dark in Windows showed up only after a restart
        // (issue #20). gpui reports the change per window.
        cx.observe_window_appearance(window, |root, window, cx| {
            if root.config.theme.mode == config::ThemeMode::System {
                root.apply_theme(window, cx);
            }
        })
        .detach();
        view
    }

    /// Makes this the window that answers the "Save as" `dialog`.
    pub(crate) fn answer_save(&mut self, dialog: isize) {
        self.picking_target = dialog;
        self.save_window = true;
        self.shell_window = None;
    }

    // Lists this window among the Shell's folder windows (issue #56). The
    // folder is given on the first frame (`follow_shell_folder`): the tabs
    // are still loading here. What the Shell asks to select arrives on a
    // thread of its own and is shown in this window.
    fn start_shell_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        let (sink, selected) = async_channel::unbounded::<crate::shell_window::Selected>();
        let folder = self.explorer.read(cx).current_path(cx);
        self.shell_window = Some(crate::shell_window::ShellWindow::register(hwnd, &folder, sink));
        self.shell_folder = folder;
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(selected) = selected.recv().await {
                let Some(item) = selected.items.first() else {
                    continue;
                };
                let folder = selected.folder.to_string_lossy().into_owned();
                let item = item.to_string_lossy().into_owned();
                let shown = this.update_in(cx, |root, window, cx| {
                    root.show_explorer(cx);
                    root.explorer_entity().update(cx, |page, cx| page.open_path(folder, Some(item), window, cx));
                    window.activate_window();
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    // Tells the Shell when the folder on screen changes, so it finds this
    // window there. Compared each frame: one string, against the cost of
    // missing a tab switch, a pane switch or a navigation.
    fn follow_shell_folder(&mut self, cx: &mut Context<Self>) {
        let Some(shell_window) = &self.shell_window else {
            return;
        };
        let cwd = self.explorer.read(cx).current_path(cx);
        if cwd == self.shell_folder {
            return;
        }
        shell_window.navigate(&cwd);
        self.shell_folder = cwd;
    }

    // Looks for an update a few seconds after the window is up (so it never
    // competes with the first listing), and says so when one is ready.
    fn start_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::updater::VERIFIED_UPDATE_CHANNEL_AVAILABLE { return; }
        let updater = crate::updater::updater(cx);
        let mut announced = false;
        cx.observe_in(&updater, window, move |_root, updater, window, cx| {
            if let crate::updater::Status::Ready { version, .. } = &updater.read(cx).status
                && !announced
            {
                announced = true;
                let message = if updater.read(cx).automatic {
                    tf!("A versão {version} foi baixada e será instalada quando você fechar o Prime Files.", version = version)
                } else {
                    tf!("A versão {version} foi baixada. Instale em Configurações › Sobre.", version = version)
                };
                window.push_notification(
                    gpui_component::notification::Notification::info(message).title(t!("Atualização pronta")),
                    cx,
                );
            }
        })
        .detach();
        if !self.config.updates.automatic {
            return;
        }
        cx.spawn(async move |_root, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
            if let Err(error) = updater.update(cx, |updater, cx| updater.check(cx)) {
                tracing::debug!("app closed before the update check: {error}");
            }
        })
        .detach();
    }

    /// Apply a freshly-merged configuration to the live UI: switch the theme
    /// mode, propagate `[ui]` settings to the explorer, and surface any load
    /// error in the status bar. Safe to call repeatedly (hot reload).
    pub fn apply_config(
        &mut self,
        config: Config,
        config_error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Resolved on every apply rather than only when the setting changed:
        // the starting `Config::default()` is already `system`, so on a dark OS
        // the first apply would otherwise find nothing to do and leave both
        // palettes light.
        let mode = match config.theme.mode {
            config::ThemeMode::Light => GpuiThemeMode::Light,
            config::ThemeMode::Dark | config::ThemeMode::Glass => GpuiThemeMode::Dark,
            // `system` follows the OS appearance reported by the window.
            config::ThemeMode::System => GpuiThemeMode::from(window.appearance()),
        };
        crate::explorer::note_theme_mode(config.theme.mode);
        crate::quick_search::apply_config(&config);
        crate::explorer::context_menu::note_menu(&config.menu);
        // Every view reads the language while it renders, so a change only
        // needs all windows to draw again (the settings page, the menus, the
        // title bar — not only the explorer this function updates).
        if prime_files_core::i18n::apply_preference(&config.ui.language) {
            cx.refresh_windows();
        }
        // The explorer reads the keymap on every key press and the menus show
        // its keys; only the page's own actions need binding again.
        if prime_files_core::shortcuts::apply(&config.keybindings.bindings) {
            crate::explorer::rebind_shortcuts(cx);
            cx.refresh_windows();
        }
        theme::set_glass(config.theme.mode == config::ThemeMode::Glass);
        Self::apply_palette(mode, &config.theme.accent, window, cx);

        // Condense the (possibly multi-line) diagnostic to a single line plus the
        // file path for the one-line status bar; full detail is in the logs.
        self.config_status = config_error.as_ref().map(|error| {
            let summary = error.lines().next().unwrap_or(error.as_str());
            format!("config: {summary} ({})", self.config_path.display())
        });

        crate::file_dialog::set_save_enabled(config.explorer.save_in_prime_files);
        crate::file_dialog::set_open_enabled(config.explorer.open_in_prime_files);
        crate::file_dialog::set_preview_enabled(config.explorer.save_preview);
        crate::reveal::set_enabled(config.explorer.reveal_from_other_apps);
        let ui = config.ui.clone();
        let explorer_cfg = config.explorer.clone();
        let compact = config.compact.clone();
        let layout = config.layout.clone();
        let sidebar = config.sidebar.clone();
        self.explorer.update(cx, |page, cx| {
            page.apply_config_ui(&ui, cx);
            page.apply_config_explorer(&explorer_cfg, cx);
            page.apply_config_compact(&compact, cx);
            page.apply_config_layout(&layout, cx);
            page.apply_config_sidebar(&sidebar, cx);
        });
        let shown = config.clone();
        self.settings.update(cx, |page, cx| page.set_config(shown, cx));
        if config.ui.welcome_done {
            self.welcome = None;
        } else {
            match &self.welcome {
                Some(welcome) => {
                    let shown = config.clone();
                    welcome.update(cx, |page, cx| page.set_config(shown, cx));
                }
                None => {
                    let shown = config.clone();
                    self.welcome = Some(cx.new(|cx| crate::welcome::WelcomePage::new(shown, cx)));
                }
            }
        }
        let automatic = config.updates.automatic;
        crate::updater::updater(cx).update(cx, |updater, cx| updater.set_automatic(automatic, cx));

        self.config = config;
        cx.notify();
    }

    /// Reconcile `gpui_component`'s palette with this app's tokens, for the two
    /// places where its defaults read wrong here. Must be re-applied after every
    /// `Theme::change`, which restores the shipped values.
    ///
    /// - `overlay` ships at 5% black, invisible against these white surfaces, so
    ///   the file-operation dialogs read as floating panels rather than modals.
    /// - `primary` ships near-black and drives every accent-bearing widget
    ///   (buttons, checkbox, switch, radio, tabs), which left the dialogs
    ///   looking unrelated to the rest of the window.
    // Light or dark and the accent, on both palettes the UI draws from.
    fn apply_palette(mode: GpuiThemeMode, accent: &str, window: &mut Window, cx: &mut App) {
        // Before `restyle_components`, which reads these tokens.
        theme::set_dark(mode.is_dark());
        theme::set_accent(theme::parse_accent(accent));
        Theme::change(mode, Some(window), cx);

        // Applied unconditionally: `Theme::change` restores the shipped palette,
        // and on the first call the mode often already matches, so this cannot
        // hang off a check of whether the mode changed.
        Self::restyle_components(cx);
    }

    // Windows switched between light and dark while `theme.mode` is `system`.
    fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = GpuiThemeMode::from(window.appearance());
        let accent = self.config.theme.accent.clone();
        Self::apply_palette(mode, &accent, window, cx);
        // Every window draws from the same tokens.
        cx.refresh_windows();
    }

    fn restyle_components(cx: &mut App) {
        let palette = Theme::global_mut(cx);
        palette.overlay = gpui::Rgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: theme::MODAL_SCRIM_ALPHA,
        }
        .into();
        palette.primary = rgb(theme::accent()).into();
        palette.primary_hover = rgb(theme::accent_hover()).into();
        palette.primary_active = rgb(theme::accent_hover()).into();
        palette.primary_foreground = rgb(theme::accent_fg()).into();

        // The shipped dark palette is near-black, and its code-editor style
        // paints the line-number gutter in its own editor background: the
        // preview showed a black strip down the side of every text file. Both
        // follow this app's surfaces instead.
        palette.background = rgb(theme::bg()).into();
        palette.foreground = rgb(theme::fg()).into();
        palette.border = rgb(theme::border()).into();
        palette.muted_foreground = rgb(theme::fg_secondary()).into();
        let editor = &mut Arc::make_mut(&mut palette.highlight_theme).style;
        editor.editor_background = Some(rgb(theme::bg()).into());
        editor.editor_active_line = Some(rgb(theme::bg_hover()).into());
        editor.editor_line_number = Some(rgb(theme::muted()).into());
        editor.editor_active_line_number = Some(rgb(theme::fg_secondary()).into());
    }

    /// Back from an Explorer window while a browser's Open dialog waits:
    /// the tab on screen goes to that window's folder, as Listary takes a
    /// dialog there.
    fn follow_explorer_visit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::file_dialog::picking().is_some() && !self.save_window {
            return;
        }
        let Some(hwnd) = crate::file_dialog::take_explorer_visit() else {
            return;
        };
        // The Shell is asked on a thread of its own: COM, and it may be slow.
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            sender.send_blocking(crate::file_dialog::explorer_folder(hwnd)).ok();
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some(folder)) = receiver.recv().await else {
                return;
            };
            this.update_in(cx, |root, window, cx| {
                let pane = root.explorer.read(cx).group.active_pane().clone();
                pane.update(cx, |pane, cx| pane.change_dir(folder, window, cx));
            })
            .ok();
        })
        .detach();
    }

    /// The strip shown while a browser's Open dialog waits on Prime Files: what is
    /// waiting and how to answer it.
    fn render_picking_banner(
        &self,
        dialog: crate::file_dialog::Dialog,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let browser = dialog.browser.trim_end_matches(".exe").to_string();
        div()
            .id("picking-banner")
            .flex_shrink_0()
            .h(px(36.0))
            .px(px(16.0))
            .flex()
            .items_center()
            .gap_3()
            .bg(rgb(theme::accent_subtle()))
            .border_b_1()
            .border_color(rgb(theme::accent()))
            .text_sm()
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(rgb(theme::accent()))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(if dialog.save {
                        tf!("Salvando para {app} ({title})", app = browser, title = dialog.title)
                    } else {
                        tf!("Escolhendo para {browser} ({title})", browser = browser, title = dialog.title)
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(rgb(theme::fg_secondary()))
                    .child(if dialog.save {
                        t!("Abra a pasta, confira o nome e clique em Salvar. Esc devolve a janela do Windows.")
                    } else if dialog.folder {
                        t!("Abra a pasta e clique em Selecionar pasta. Esc devolve a janela do Windows.")
                    } else {
                        t!("Duplo clique ou Enter num arquivo para enviá-lo. Esc devolve a janela.")
                    }),
            )
    }

    /// Watch `config.toml` and re-apply on change. The `notify` callback runs on
    /// a background thread and only pings a channel; a foreground poll loop does
    /// the reload so all entity updates happen on the GPUI thread.
    fn start_config_watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (sender, receiver) = mpsc::channel::<()>();
        match ConfigWatcher::new(&self.config_path, move || {
            // A closed channel just means the app is shutting down.
            sender.send(()).log_err();
        }) {
            Ok(watcher) => self._config_watcher = Some(watcher),
            Err(error) => {
                tracing::warn!("config hot reload disabled: {error}");
                return;
            }
        }

        cx.spawn_in(
            window,
            move |this: WeakEntity<RootView>, cx: &mut AsyncWindowContext| {
                let mut cx = cx.clone();
                async move {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(400))
                            .await;
                        let mut changed = false;
                        let mut disconnected = false;
                        loop {
                            match receiver.try_recv() {
                                Ok(()) => changed = true,
                                Err(mpsc::TryRecvError::Empty) => break,
                                // The watcher was dropped; stop polling rather
                                // than spinning every 400ms forever.
                                Err(mpsc::TryRecvError::Disconnected) => {
                                    disconnected = true;
                                    break;
                                }
                            }
                        }
                        if disconnected {
                            break;
                        }
                        if !changed {
                            continue;
                        }
                        let update = this.update_in(&mut cx, |this, window, cx| {
                            let (mut config, diagnostics) =
                                config::load_from_path(&this.config_path);
                            for over in &this.config_overrides {
                                config.apply_override(over);
                            }
                            let config_error = config::report_diagnostics(&diagnostics);
                            this.apply_config(config, config_error, window, cx);
                        });
                        if update.is_err() {
                            break; // The view (and window) is gone.
                        }
                    }
                }
            },
        )
        .detach();
    }

    /// The explorer page, for requests arriving over the IPC channel.
    pub(crate) fn explorer_entity(&self) -> Entity<ExplorerPage> {
        self.explorer.clone()
    }

    /// Switches to the file explorer, from whichever page is showing.
    pub(crate) fn show_explorer(&mut self, cx: &mut Context<Self>) {
        self.set_page(PageKind::Explorer, cx);
    }

    /// Switches the active page, notifying for a redraw only if it changed.
    pub fn set_page(&mut self, page: PageKind, cx: &mut Context<Self>) {
        if self.current_page != page {
            self.current_page = page;
            cx.notify();
        }
    }

    fn start_progress_loop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Without a search service there is no indexing progress to poll, so avoid
        // rescheduling a per-frame no-op forever.
        if self.search_service.is_none() {
            return;
        }

        // Polled on a timer, and redrawn only when the value moves. Asking for
        // the next frame from here kept the window drawing at the refresh rate
        // for as long as it was visible: `notify` ran on every frame whether
        // or not indexing had advanced, which cost 10-20% of a core at rest.
        cx.spawn_in(
            window,
            move |this: WeakEntity<RootView>, cx: &mut AsyncWindowContext| {
                let mut cx = cx.clone();
                async move {
                    loop {
                        let update = this.update(&mut cx, |this, cx| {
                            let progress = this.check_progress_update();
                            if progress.is_some() && progress != this.indexing_progress {
                                this.indexing_progress = progress;
                                cx.notify();
                            }
                        });
                        if update.is_err() {
                            break; // The view (and window) is gone.
                        }
                        cx.background_executor()
                            .timer(PROGRESS_POLL_INTERVAL)
                            .await;
                    }
                }
            },
        )
        .detach();
    }

    fn check_progress_update(&self) -> Option<f32> {
        let service = self.search_service.as_ref()?;
        let rx = service.progress_subscription();
        // Just read current value
        let val = *rx.borrow();
        Some(val)
    }
}

impl Focusable for RootView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::startup::first_render(window);
        self.follow_shell_folder(cx);
        self.sync_picking_bar(window, cx);
        let picking_bar = self.render_picking_bar(cx);
        // On the explorer with one pane the tab row is the title bar, as in
        // the Explorer of Windows 11; elsewhere the toolbar holds the buttons.
        let own_title_bar = self.welcome.is_some()
            || self.current_page != PageKind::Explorer
            || !self.explorer.read(cx).tabs_in_title_bar();
        let toolbar = own_title_bar.then(|| unified_toolbar(window, cx));

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::bg()))
            .relative()
            .when(theme::is_glass(),|root|root.child(
                div().absolute().top_0().left_0().right_0().bottom_0().size_full().child(
                    gpui::img("prime-glass/background.png").size_full().object_fit(gpui::ObjectFit::Cover)
                ).child(div().absolute().top_0().left_0().right_0().bottom_0().bg(gpui::rgba(theme::glass_tint())))
            ))
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_account_action))
            .children(toolbar)
            .when_some(crate::file_dialog::picking().filter(|dialog| dialog.id() == self.picking_target), |this, dialog| {
                this.child(self.render_picking_banner(dialog, cx))
            })
            .child(
                // Main content: toolbar + page
                div()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .min_h(px(0.0))
                    .child(
                        // Main content area - render active page
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .child(match &self.welcome {
                                Some(welcome) => welcome.clone().into_any_element(),
                                None => self.render_active_page(window, cx),
                            }),
                    ),
            )
            .children(picking_bar)
            .children(
                // Footer status bar
                {
                    // A config load error takes precedence over the explorer's
                    // transient status and is always shown as an error.
                    let (status_message, status_tone) = match &self.config_status {
                        Some(message) => (Some(message.clone()), StatusTone::Error),
                        None => match self.explorer.read(cx).status_for_footer(cx) {
                            Some((text, level)) => (Some(text), tone_of(level)),
                            None => (None, StatusTone::Normal),
                        },
                    };
                    let (selected_count, total_count) = self.explorer.read(cx).selection_counts(cx);
                    let current_path = self.explorer.read(cx).current_path(cx);
                    let props = FooterProps {
                        selected_count,
                        total_count,
                        current_path,
                        indexing_progress: self.indexing_progress,
                        status_message,
                        status_tone,
                        ..Default::default()
                    };
                    // The explorer has its own bar (filter, counts, zoom), as
                    // File Pilot does; the footer stays for the other pages
                    // and for a config file that failed to load.
                    let shown = self.welcome.is_none()
                        && (self.current_page != PageKind::Explorer || self.config_status.is_some());
                    shown.then(|| footer(props, None, cx))
                },
            )
            .children(Root::render_dialog_layer(window, cx))
            .children(Root::render_sheet_layer(window, cx))
            .children(Root::render_notification_layer(window, cx))
    }
}

impl RootView {
    fn handle_account_action(
        &mut self,
        action: &AccountMenuAction,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // "Settings" itself goes back to where the column was left, not to
        // its top: it glided up to General on every visit (the owner,
        // 10/11/2026). The entries that name a section still go to it.
        let section = match action.command {
            AccountMenuCommand::Settings => None,
            AccountMenuCommand::Keymap => Some(SettingsSection::Shortcuts),
            AccountMenuCommand::Themes => Some(SettingsSection::Appearance),
            AccountMenuCommand::Menu => Some(SettingsSection::Menu),
        };
        if let Some(section) = section {
            self.settings.update(cx, |page, cx| page.show_section(section, cx));
        }
        let pane = self.explorer.read(cx).shown_pane();
        self.settings.update(cx, |page, cx| page.follow_pane(&pane, cx));
        self.set_page(PageKind::Settings, cx);
    }

    fn render_active_page(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let page = match self.current_page {
            PageKind::Explorer => return self.explorer.clone().into_any_element(),
            PageKind::Git => self.git.clone().into_any_element(),
            PageKind::S3 => self.s3.clone().into_any_element(),
            PageKind::Settings => self.settings.clone().into_any_element(),
        };
        // The page rail is gone, so the pages the account menu opens carry
        // their own way back; without it they would be a dead end.
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("back-to-explorer")
                    .flex_shrink_0()
                    .h(px(36.0))
                    .px(px(16.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(rgb(theme::fg_secondary()))
                    .border_b_1()
                    .border_color(rgb(theme::border()))
                    .hover(|style| style.text_color(rgb(theme::fg())))
                    .on_click(cx.listener(|view, _event, _window, cx| {
                        view.set_page(PageKind::Explorer, cx);
                    }))
                    .child(Icon::new(IconName::ArrowLeft).size_4())
                    .child(t!("Voltar aos arquivos")),
            )
            .child(div().flex_1().min_h(px(0.0)).child(page))
            .into_any_element()
    }
}

