//! The split-view container that owns the explorer's panes and their tabs.
//!
//! A single [`ExplorerPage`] holds one or two panes (2-way split is the P2 cap;
//! `docs/explorer-essentials.md` §3.1), each with its own list of tabs (§4). Each
//! tab navigates independently and renders its own header / listing / preview.
//! The container arranges the panes (left/right or top/bottom), routes the split
//! / focus / tab shortcuts (§3.2, §4, §6), and mirrors navigation across panes
//! when `synced_panes` is enabled.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Once};
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::resizable::ResizableState;
use prime_files_core::config::{Compact, DockSide, Explorer as ExplorerConfig, Layout, NewTabMode, SplitDirection, Ui};
use prime_files_core::telemetry::LogErr;
use prime_files_services::fs::trash::Ledger as TrashLedger;
use prime_files_services::search::SearchService;
use prime_files_store::{KvKey, KvStore, kv_key};
use prime_files_ui::theme::theme;
use serde::{Deserialize, Serialize};

use super::state::ExplorerPane;
use super::types::{PaneEvent, StatusLevel};
use crate::dock::{self, Gesture, Resized};
use crate::pane_group::{GroupDrag, PaneGroup, PaneGroupCallbacks};
use crate::terminal::{TERMINAL_CONTEXT, TerminalEvent, TerminalView};

// Key context the pane shortcuts are bound under, so they only fire while the
// explorer (and not another page) is focused.
const PANES_CONTEXT: &str = "ExplorerPanes";

// Host-KV key under which the tab session is persisted (`docs/persistence.md`
// §3: tab/session restore lives in redb `state.redb`).
const SESSION_KEY: KvKey = kv_key!("session.explorer_tabs");

// How long to coalesce rapid mutations (navigation, tab open/close) before
// writing the session snapshot, so high-frequency changes don't hammer redb's
// fsync-on-commit (`docs/persistence.md` §3).
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

const TERMINAL_DEFAULT_HEIGHT: f32 = 260.0;
const TERMINAL_MIN_HEIGHT: f32 = super::view::panels::TERMINAL_MIN_HEIGHT;
/// As a column beside the panes.
const TERMINAL_DEFAULT_WIDTH: f32 = 460.0;
const TERMINAL_MIN_WIDTH: f32 = super::view::panels::TERMINAL_MIN_WIDTH;
const TERMINAL_HEADER_HEIGHT: f32 = 28.0;
/// Room the panes always keep beside or above the terminal.
const PANES_MIN: f32 = 240.0;

/// A persisted snapshot of one pane: its tabs (each a directory) and which is
/// active.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PaneSnapshot {
    tabs: Vec<String>,
    active_tab: usize,
}

/// A persisted snapshot of the whole split for session restore (§4).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionSnapshot {
    panes: Vec<PaneSnapshot>,
    active_pane: usize,
    direction: SplitDirection,
}

actions!(
    explorer_panes,
    [
        /// Split the explorer into left/right panes (or flip an existing split).
        SplitVertical,
        /// Split the explorer into top/bottom panes (or flip an existing split).
        SplitHorizontal,
        /// Move focus to the first pane.
        FocusPane1,
        /// Move focus to the second pane.
        FocusPane2,
        /// Move focus to the next pane, wrapping around.
        FocusNextPane,
        /// Move focus to the previous pane, wrapping around.
        FocusPrevPane,
        /// Open a new tab in the active pane, at `[ui] new_tab_path`.
        NewTab,
        /// Open a tab on the active tab's folder, beside it.
        DuplicateTab,
        /// Open the box that searches the computer or takes a typed path.
        GoTo,
        /// Close the active tab (closing the pane if it was its last tab).
        CloseTab,
        /// Toggle the active tab's left quick-access sidebar.
        ToggleSidebar,
        /// Show or hide the terminal of the focused tab.
        ToggleTerminal,
    ]
);

static BIND_PANE_KEYS: Once = Once::new();

fn bind_pane_keys(cx: &mut App) {
    BIND_PANE_KEYS.call_once(|| {
        cx.bind_keys(vec![
            // Keys the shell needs more than the explorer does, while typing in
            // the terminal: Ctrl+B and Ctrl+[ ] \ are readline and escape keys.
            // A deeper context wins over the explorer's bindings whatever their
            // order, so these hold even after the shortcuts are rebound.
            KeyBinding::new("ctrl-b", NoAction, Some(TERMINAL_CONTEXT)),
            KeyBinding::new("ctrl-[", NoAction, Some(TERMINAL_CONTEXT)),
            KeyBinding::new("ctrl-]", NoAction, Some(TERMINAL_CONTEXT)),
            KeyBinding::new("ctrl-\\", NoAction, Some(TERMINAL_CONTEXT)),
        ]);
    });
    rebind_shortcuts(cx);
}

// The keys `rebind_shortcuts` last bound to the page's actions.
static BOUND_SHORTCUTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Binds the page's actions (tabs, panes, sidebar, terminal) to the keys the
/// shortcut table now gives them. gpui cannot take a binding back, so a key
/// that no longer belongs to any of them is bound to `NoAction`, which a
/// later binding overrides: the newest binding of a key wins.
pub fn rebind_shortcuts(cx: &mut App) {
    use prime_files_core::shortcuts::{Action, chords};
    let page_actions = [
        Action::NewTab,
        Action::DuplicateTab,
        Action::GoTo,
        Action::CloseTab,
        Action::SplitVertical,
        Action::SplitHorizontal,
        Action::FocusPane1,
        Action::FocusPane2,
        Action::NextPane,
        Action::PreviousPane,
        Action::ToggleSidebar,
        Action::ToggleTerminal,
    ];
    let wanted: Vec<(String, Action)> = page_actions
        .into_iter()
        .flat_map(|action| chords(action).into_iter().map(move |chord| (chord.to_config(), action)))
        // A key gpui cannot read would panic in `KeyBinding::new`.
        .filter(|(keys, _)| Keystroke::parse(keys).is_ok())
        .collect();
    let mut bound = BOUND_SHORTCUTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = Some(PANES_CONTEXT);
    let mut bindings: Vec<KeyBinding> = bound
        .iter()
        .filter(|keys| !wanted.iter().any(|(wanted_keys, _)| wanted_keys == *keys))
        .filter(|keys| Keystroke::parse(keys).is_ok())
        .map(|keys| KeyBinding::new(keys, NoAction, context))
        .collect();
    for (keys, action) in &wanted {
        bindings.push(match action {
            Action::NewTab => KeyBinding::new(keys, NewTab, context),
            Action::DuplicateTab => KeyBinding::new(keys, DuplicateTab, context),
            Action::GoTo => KeyBinding::new(keys, GoTo, context),
            Action::CloseTab => KeyBinding::new(keys, CloseTab, context),
            Action::SplitVertical => KeyBinding::new(keys, SplitVertical, context),
            Action::SplitHorizontal => KeyBinding::new(keys, SplitHorizontal, context),
            Action::FocusPane1 => KeyBinding::new(keys, FocusPane1, context),
            Action::FocusPane2 => KeyBinding::new(keys, FocusPane2, context),
            Action::NextPane => KeyBinding::new(keys, FocusNextPane, context),
            Action::PreviousPane => KeyBinding::new(keys, FocusPrevPane, context),
            Action::ToggleSidebar => KeyBinding::new(keys, ToggleSidebar, context),
            _ => KeyBinding::new(keys, ToggleTerminal, context),
        });
    }
    cx.bind_keys(bindings);
    *bound = wanted.into_iter().map(|(keys, _)| keys).collect();
}

/// Home directory used as the root of a freshly opened tab (§4).
///
/// Windows has no `HOME`, so reading it fell through to the process's current
/// directory: a new tab opened wherever the app was launched from (the repo
/// folder, under `cargo run`). `dirs` asks the Shell for the profile folder.
/// The current directory is no longer a fallback, for the same reason.
pub(crate) fn home_dir() -> String {
    dirs::home_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "C:\\".into())
}

/// Clamp `index` into `0..len` (or `0` when `len` is zero), for restoring a
/// possibly-stale active index from a snapshot.
fn clamp_index(index: usize, len: usize) -> usize {
    if len == 0 { 0 } else { index.min(len - 1) }
}

/// The explorer page: a 2-way split container over panes, each holding its own
/// tabs. With a single pane and a single tab it renders exactly like an unsplit
/// explorer.
///
/// The split/tab/resize machinery lives in the content-agnostic [`PaneGroup`];
/// `ExplorerPage` adds the explorer-specific layer on top: replaying `[ui]`
/// config onto new tabs and mirroring navigation across panes when
/// `synced_panes` is enabled (§3.2). It keeps a per-tab subscription map keyed by
/// the tab's `EntityId` by funneling every tab create/remove through the helpers
/// here, so the map stays consistent across the 2-D pane/tab structure.
pub struct ExplorerPage {
    pub(crate) group: PaneGroup<ExplorerPane>,
    // Navigation-event subscriptions, one per live tab, keyed by tab entity id.
    tab_subscriptions: HashMap<EntityId, Subscription>,
    /// Whether navigation in one pane mirrors into the others (§3.2).
    synced_panes: bool,
    // `[explorer] background_tabs`: a tab opened from an item stays behind.
    pub(crate) background_tabs: bool,
    /// `[explorer] open_from_other_apps`: where a folder sent by another
    /// program opens (`ipc.rs`).
    pub(crate) open_from_other_apps: prime_files_core::config::OpenFromOtherApps,
    /// The Ctrl+T search box, while it is open.
    pub(crate) palette: Option<super::palette::Palette>,
    /// The search box's pictures and size, kept between openings.
    pub(crate) palette_media: super::palette::PaletteMedia,
    // Last-applied `[ui]` settings, replayed onto tabs opened later so they match
    // config rather than reverting to pane defaults.
    pub(crate) ui: Ui,
    // Host KV store for session persistence (§4). `None` disables save/restore
    // (e.g. when the store failed to open, or in tests).
    store: Option<Arc<dyn KvStore>>,
    // The pending debounced session save, dropped (cancelling it) whenever a new
    // mutation reschedules.
    save_task: Option<Task<()>>,
    focus_handle: FocusHandle,
    // Each tab's terminals, started the first time the panel shows that tab.
    terminals: HashMap<EntityId, TerminalSet>,
    // The pending move of an unused terminal to its tab's folder, replaced
    // (and so cancelled) by each new navigation.
    terminal_follow: Option<Task<()>>,
    terminal_open: bool,
    // Where the terminal docks, and its size as a band (height) and as a
    // column (width), each kept while it is on the other kind of side.
    terminal_side: DockSide,
    terminal_height: Pixels,
    terminal_width: Pixels,
    // A drag of the terminal's inner edge, of its header toward another
    // side, or of the edge it waits at while closed.
    terminal_drag: Option<TerminalDrag>,
    // The area the panes and the terminal share, measured at paint.
    page_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    // A restarted terminal takes the focus the old one had, on the next
    // render, which is where the window is at hand.
    focus_terminal_on_next_render: Option<Entity<TerminalView>>,
}

impl Focusable for ExplorerPage {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ExplorerPage {
    /// Builds the explorer with a single pane holding a single tab. The pane
    /// resizable is supplied by the application (it owns the app-level state);
    /// each tab creates its own listing/preview resizable and search input.
    pub fn new(
        _pane_resizable: Entity<ResizableState>,
        search_service: Option<Arc<SearchService>>,
        store: Option<Arc<dyn KvStore>>,
        trash_ledger: TrashLedger,
        restore_tabs: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        bind_pane_keys(cx);
        // The Ctrl+T box searches again when the index arrives or changes,
        // and shows how far a first indexing has got.
        cx.observe_global::<super::everything::Everything>(|page, cx| page.palette_index_changed(cx)).detach();
        // Before any tab reads a folder, so the first one already opens as it
        // was left.
        super::folder_views::FolderViews::install(store.clone(), cx);
        super::waveforms::install_store(store.clone());
        super::tags::Tags::install(store.clone(), cx);
        super::network::NetworkPlaces::install(store.clone(), cx);
        super::bookmarks::Bookmarks::install(store.clone(), cx);
        // The credential window for a share opens over this one. Not in
        // tests: their windows have no platform handle to ask.
        #[cfg(not(test))]
        if let Some(hwnd) = crate::ipc::window_hwnd(window) {
            super::network::set_owner(hwnd);
        }
        // Before the first tab is built: it opens with the preview the last
        // run left (issue #66). Not in tests, which must not read this
        // machine's file.
        #[cfg(not(test))]
        super::view::panels::load_sizes();
        let build_search_service = search_service.clone();
        let (group, first_tab) = PaneGroup::new(
            Box::new(move |window, cx| {
                let search_service = build_search_service.clone();
                let trash_ledger = trash_ledger.clone();
                cx.new(|cx| ExplorerPane::build(search_service, trash_ledger, window, cx))
            }),
            window,
            cx,
        );
        let mut page = Self {
            group,
            tab_subscriptions: HashMap::new(),
            synced_panes: false,
            background_tabs: false,
            open_from_other_apps: Default::default(),
            palette: None,
            palette_media: Default::default(),
            ui: Ui::default(),
            store,
            save_task: None,
            focus_handle: cx.focus_handle(),
            terminals: HashMap::new(),
            terminal_follow: None,
            terminal_open: false,
            terminal_side: DockSide::Bottom,
            terminal_height: px(TERMINAL_DEFAULT_HEIGHT),
            terminal_width: px(TERMINAL_DEFAULT_WIDTH),
            terminal_drag: None,
            page_bounds: Rc::default(),
            focus_terminal_on_next_render: None,
        };
        page.subscribe_tab(&first_tab, cx);
        // The root pane's tab shows its sidebar; tabs opened later default to
        // hidden (issue #164, §2).
        first_tab.update(cx, |pane, _cx| pane.sidebar_visible = true);

        // Restore the previous session's tabs (§4), unless disabled by config.
        // A one-time synchronous read at startup is acceptable; ongoing writes go
        // through a background task (see `schedule_save`).
        if restore_tabs && let Some(snapshot) = page.load_session() {
            page.restore_session(snapshot, &first_tab, window, cx);
        } else {
            // Otherwise the first tab would open in the process's working
            // folder: the install folder from the shortcut, System32 from
            // Win+E (issue #63). Explorer opens This PC. A folder given on
            // the command line is opened over this by `open_initial_path`.
            // Not in tests, which build panes in their own folders.
            #[cfg(not(test))]
            page.configure_tab(&first_tab, Some(super::places::THIS_PC.to_string()), true, cx);
        }
        page
    }

    // Reads and deserializes the persisted session snapshot, if any.
    fn load_session(&self) -> Option<SessionSnapshot> {
        let bytes = self.store.as_ref()?.get(&SESSION_KEY).log_err()??;
        serde_json::from_slice(&bytes).log_err()
    }

    // Rebuilds panes and tabs from a restored snapshot. `first_tab` is the single
    // tab the group was constructed with; it is reused as pane 0's first tab.
    fn restore_session(
        &mut self,
        snapshot: SessionSnapshot,
        first_tab: &Entity<ExplorerPane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(first_pane) = snapshot.panes.first() else {
            return;
        };
        self.group.set_direction(snapshot.direction);

        // Pane 0 reuses the existing first tab for its first directory, then adds
        // the rest. The root pane keeps its sidebar visible (issue #164).
        if let Some(cwd) = first_pane.tabs.first() {
            self.configure_tab(first_tab, Some(cwd.clone()), true, cx);
        }
        for cwd in first_pane.tabs.iter().skip(1) {
            if let Some(tab) = self.group.add_tab(0, window, cx) {
                self.subscribe_tab(&tab, cx);
                self.configure_tab(&tab, Some(cwd.clone()), true, cx);
            }
        }
        let active = clamp_index(first_pane.active_tab, self.group.tab_count(0));
        self.group.set_active_tab(0, active, window, cx);

        // Pane 1, if the snapshot had a split. `add_explorer_pane` collapses its
        // sidebar (split-created), matching a freshly split second pane.
        if let Some(second_pane) = snapshot.panes.get(1)
            && let Some(index) =
                self.add_explorer_pane(second_pane.tabs.first().cloned(), window, cx)
        {
            for cwd in second_pane.tabs.iter().skip(1) {
                if let Some(tab) = self.group.add_tab(index, window, cx) {
                    self.subscribe_tab(&tab, cx);
                    self.configure_tab(&tab, Some(cwd.clone()), false, cx);
                }
            }
            let active = clamp_index(second_pane.active_tab, self.group.tab_count(index));
            self.group.set_active_tab(index, active, window, cx);
        }

        let active_pane = clamp_index(snapshot.active_pane, self.group.pane_count());
        self.group.set_active(active_pane, window, cx);
    }

    // Subscribes to a tab's navigation events, keyed by its entity id so the map
    // stays consistent regardless of pane/tab position.
    fn subscribe_tab(&mut self, tab: &Entity<ExplorerPane>, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        tab.update(cx, |pane, _| pane.copy_store=self.store.clone());
        let subscription = cx.subscribe(tab, Self::on_pane_event);
        self.tab_subscriptions.insert(tab.entity_id(), subscription);
    }

    // Replays the active `[ui]` config onto a freshly built tab and, when given,
    // roots it at `cwd` (forcing a reload). Shared by split, new-tab, and restore.
    fn configure_tab(
        &self,
        tab: &Entity<ExplorerPane>,
        cwd: Option<String>,
        sidebar_visible: bool,
        cx: &mut Context<Self>,
    ) {
        let ui = self.ui.clone();
        tab.update(cx, |pane, cx| {
            pane.apply_config_ui(&ui, cx);
            pane.sidebar_visible = sidebar_visible;
            if let Some(cwd) = cwd {
                pane.cwd = cwd;
                // Force a reload of the new root on the next render.
                pane.loaded = false;
            }
        });
    }

    // Creates a pane (with one tab) through the group, subscribes to the tab, and
    // replays the active `[ui]` config. Returns the new pane's index.
    fn add_explorer_pane(
        &mut self,
        cwd: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let (index, tab) = self.group.add_pane(window, cx)?;
        self.subscribe_tab(&tab, cx);
        // Split-created panes start with the sidebar collapsed (issue #164),
        // and the preview too: a second pane is for a second folder, and its
        // own preview would halve what is left of it (decided 05/11/2026).
        self.configure_tab(&tab, cwd, false, cx);
        tab.update(cx, |pane, _| pane.preview_visible = false);
        Some(index)
    }

    /// Whether the box opens instead of a tab: Shift asked for it, or
    /// `[ui] new_tab_mode` says so.
    pub(crate) fn new_tab_asks(&self, ask: bool) -> bool {
        ask || self.ui.new_tab_mode == NewTabMode::Box
    }

    /// What Ctrl+T and the `+` do: the box when `ask` is set (Shift) or
    /// `[ui] new_tab_mode` says so, a tab at `new_tab_path` otherwise.
    pub(crate) fn new_tab_request(
        &mut self,
        pane_index: usize,
        ask: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_active(pane_index, window, cx);
        if !self.new_tab_asks(ask) {
            self.new_tab_in_pane(pane_index, window, cx);
            return;
        }
        if self.palette.is_none() {
            self.toggle_palette(window, cx);
        }
    }

    /// Opens a new tab beside the one the request was made from, at
    /// `[ui] new_tab_path` when it is a folder that exists, and at home
    /// otherwise.
    ///
    /// The existence check is a filesystem call, and a configured path can be a
    /// network share that is asleep: asking for it on the UI thread would freeze
    /// the window for as long as the share takes to time out. So the check runs
    /// on the background executor and the tab opens when the answer arrives. An
    /// empty path skips the check and opens at home at once.
    ///
    /// The request is held by the id of the tab it was made beside, not by the
    /// pane's index: a pane can be closed or the split flipped while the check
    /// is in flight, and the new tab must not land in whatever pane took that
    /// index. If that tab is gone, the request is dropped.
    pub(crate) fn new_tab_in_pane(&mut self, pane_index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(anchor) = self
            .group
            .tab(pane_index, self.group.active_tab(pane_index))
            .map(|tab| tab.entity_id())
        else {
            // A pane always holds a tab; be safe rather than silent if that
            // invariant is ever broken.
            self.add_tab_at(pane_index, home_dir(), window, cx);
            return;
        };
        let configured = self.ui.new_tab_path.trim().to_string();
        if configured.is_empty() {
            self.add_tab_beside(anchor, home_dir(), window, cx);
            return;
        }
        let check = super::ask_disk::ask(cx, move || std::path::Path::new(&configured).is_dir().then_some(configured));
        cx.spawn_in(
            window,
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncWindowContext| {
                let found = check.await;
                this.update_in(cx, |this, window, cx| {
                    this.add_tab_beside(anchor, found.flatten().unwrap_or_else(home_dir), window, cx);
                })
                .ok();
            },
        )
        .detach();
    }

    /// Adds a tab beside `anchor`, unless that tab (and with it the pane) is
    /// gone by now.
    fn add_tab_beside(&mut self, anchor: gpui::EntityId, start: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((pane_index, _)) = self.group.locate_tab(anchor) else {
            return;
        };
        self.add_tab_at(pane_index, start, window, cx);
    }

    /// Opens a tab on the folder of the tab at `(pane_index, tab_index)`, right
    /// after it, and brings it forward: Explorer's "Duplicate tab" (issue #70).
    /// The tab need not be the active one: the menu opens on any tab.
    pub(crate) fn duplicate_tab(
        &mut self,
        pane_index: usize,
        tab_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.group.tab(pane_index, tab_index) else {
            return;
        };
        let (cwd, sidebar_visible) = {
            let source = source.read(cx);
            (source.cwd.clone(), source.sidebar_visible)
        };
        let Some(tab) = self.group.add_tab(pane_index, window, cx) else {
            return;
        };
        // `add_tab` appends; the copy goes beside its original, as Explorer's
        // and the browsers' do. The reorder keeps the new tab the active one.
        let last = self.group.tab_count(pane_index) - 1;
        self.group.reorder_tab(pane_index, last, tab_index + 1);
        self.subscribe_tab(&tab, cx);
        self.configure_tab(&tab, Some(cwd), sidebar_visible, cx);
        self.group.set_active(pane_index, window, cx);
        self.group.focus_active(window, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    /// The menu of a tab's right click: Duplicate and Close, for the tab
    /// under the pointer, which need not be the active one.
    fn open_tab_menu(&mut self, pane_index: usize, tab_index: usize, window: &mut Window, cx: &mut Context<Self>) {
        use crate::shell_menu::{self, Choice, Entry, Request, Target};
        const DUPLICATE: u32 = 1;
        const CLOSE: u32 = 2;
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        let Some(tab_id) = self.group.tab(pane_index, tab_index).map(|tab| tab.entity_id()) else {
            return;
        };
        let own = vec![
            Entry::command(DUPLICATE, prime_files_core::t!("Duplicar aba")).with_icon("icons/copy.svg"),
            Entry::Separator,
            Entry::command(CLOSE, prime_files_core::t!("Fechar aba")).with_icon("icons/close.svg"),
        ];
        let dark = prime_files_ui::theme::theme::is_dark();
        // The menu runs its own message loop until it closes: from a task, so
        // the app is not borrowed meanwhile. The tab is found again by its id
        // afterwards: it can have moved, or closed, while the menu was open.
        cx.spawn_in(
            window,
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncWindowContext| {
                let choice = shell_menu::show(&Request {
                    hwnd: hwnd as isize,
                    target: &Target::None,
                    own: &own,
                    before: &[],
                    own_first: true,
                    extended: false,
                    dark,
                    intercept: &[],
                    hide: &[],
                });
                let Choice::Own(id) = choice else {
                    return;
                };
                this.update_in(cx, |this, window, cx| {
                    let Some((pane, tab)) = this.group.locate_tab(tab_id) else {
                        return;
                    };
                    match id {
                        DUPLICATE => this.duplicate_tab(pane, tab, window, cx),
                        CLOSE => this.close_tab_in_pane(pane, tab, window, cx),
                        _ => {}
                    }
                })
                .ok();
            },
        )
        .detach();
    }

    /// Adds a tab in `pane_index` at `start`, then activates and focuses it.
    fn add_tab_at(&mut self, pane_index: usize, start: String, window: &mut Window, cx: &mut Context<Self>) {
        // Inherit the sidebar visibility of the pane's currently active tab so the
        // new tab looks continuous with what the user was just seeing.
        let sidebar_visible = self
            .group
            .tab(pane_index, self.group.active_tab(pane_index))
            .map(|tab| tab.read(cx).sidebar_visible)
            .unwrap_or(false);
        let Some(tab) = self.group.add_tab(pane_index, window, cx) else {
            return;
        };
        self.subscribe_tab(&tab, cx);
        self.configure_tab(&tab, Some(start), sidebar_visible, cx);
        // Make the pane active and focus its new (now active) tab.
        self.group.set_active(pane_index, window, cx);
        self.group.focus_active(window, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    /// Closes the tab at `(pane_index, tab_index)`. When it is the pane's last
    /// tab, the whole pane closes (§3.1, §4).
    fn close_tab_in_pane(
        &mut self,
        pane_index: usize,
        tab_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let outcome = self.group.close_tab(pane_index, tab_index, window, cx);
        if outcome.removed.is_empty() {
            return;
        }
        // Dropping each removed tab's subscription deregisters its event handler.
        for id in &outcome.removed {
            self.tab_subscriptions.remove(id);
            self.terminals.remove(id);
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// Activates `(pane_index, tab_index)`, making its pane active too.
    fn activate_tab(
        &mut self,
        pane_index: usize,
        tab_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.group.set_active_tab(pane_index, tab_index, window, cx) {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Moves a tab within its pane (drag reorder, §4).
    fn reorder_tab(&mut self, pane_index: usize, from: usize, to: usize, cx: &mut Context<Self>) {
        if self.group.reorder_tab(pane_index, from, to) {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// A tab let go onto this page's tab list from another pane, or from another
    /// window's page: a tab at the same path opens here at the slot the pointer
    /// was over, and the tab it came from closes. The moved tab is not made
    /// active, and this pane's active tab is left where it was.
    ///
    /// The dragged tab is named by its entity: the position it had when the drag
    /// started can be a different tab by the time of the drop (a tab can be
    /// closed while the drag is still going), so the current position is resolved
    /// here and the move is cancelled when the tab is gone. A drop inside the
    /// same pane is a reorder.
    fn move_tab(
        &mut self,
        dragged: EntityId,
        from_window: AnyWindowHandle,
        to_pane: usize,
        to_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here = window.window_handle();
        let same_window = from_window == here;
        let source = if same_window {
            None
        } else {
            crate::windows::page_for(from_window, cx)
        };
        // Where the dragged tab is now. Reading the other page from inside its
        // own update would panic, so the same page answers for itself.
        let position = match (same_window, source.as_ref()) {
            (true, _) => self.group.locate_tab(dragged),
            (false, Some(other)) => other.read(cx).group.locate_tab(dragged),
            (false, None) => None,
        };
        let Some((from_pane, from_tab)) = position else {
            tracing::info!("drop cancelled: the tab dragged ({dragged}) is no longer open");
            return;
        };
        // Same pane in the same window: a reorder, not a move.
        if same_window && from_pane == to_pane {
            self.reorder_tab(to_pane, from_tab, to_index, cx);
            return;
        }
        // Unsaved edits in the preview live only in the pane's editor, which the
        // move does not carry across pages; the tab that holds them is closed by
        // the move, so the edits would be lost. Refuse the move and say so where
        // the tab still is.
        let dirty = match (same_window, source.as_ref()) {
            (true, _) => self.group.tab(from_pane, from_tab).map(|tab| tab.read(cx).preview_dirty),
            (false, Some(other)) => other.read(cx).group.tab(from_pane, from_tab).map(|tab| tab.read(cx).preview_dirty),
            (false, None) => None,
        };
        if dirty == Some(true) {
            match source.as_ref() {
                Some(other) => other.update(cx, |page, cx| {
                    if let Some(tab) = page.group.tab(from_pane, from_tab) {
                        page.refuse_unsaved_edits(&tab, cx);
                    }
                }),
                None => {
                    if let Some(tab) = self.group.tab(from_pane, from_tab) {
                        self.refuse_unsaved_edits(&tab, cx);
                    }
                }
            }
            return;
        }
        // Reading this page from inside its own update would panic, so the
        // origin is read through `self` when the drop landed on the same window.
        let counts = if same_window {
            (self.group.tab_count(from_pane), self.group.pane_count())
        } else {
            let Some(other) = source.as_ref() else {
                return;
            };
            let other = other.read(cx);
            (other.group.tab_count(from_pane), other.group.pane_count())
        };
        // In the same window the last pane cannot be emptied, so a pane's only
        // tab stays where it is. Across windows the last tab may leave: the
        // window it came from has nothing to show afterwards and closes.
        if same_window && counts.0 <= 1 {
            return;
        }
        let origin_empty = !same_window && counts.0 <= 1 && counts.1 == 1;
        let tab = if same_window {
            self.group.tab(from_pane, from_tab)
        } else {
            let Some(other) = source.as_ref() else {
                return;
            };
            other.read(cx).group.tab(from_pane, from_tab)
        };
        let Some(tab) = tab else { return };
        let start = tab.read(cx).cwd.clone();
        let sidebar = tab.read(cx).sidebar_visible;
        // The shells are taken from the page that holds them now so they travel
        // with the tab instead of being ended when the origin tab closes.
        let origin_id = tab.entity_id();
        let carried = if same_window {
            self.terminals.remove(&origin_id)
        } else {
            let Some(other) = source.as_ref() else {
                return;
            };
            other.update(cx, |page, _cx| page.terminals.remove(&origin_id))
        };
        match self.place_tab(start, sidebar, to_pane, to_index, carried, window, cx) {
            Placement::Rejected(set) => {
                // Nothing was added there, so the shells go back to the page that
                // still owns the tab. In this window that is this page; across
                // windows the tab is still open on the page it came from, so the
                // shells have to go back there and not stay here.
                if let Some(set) = set {
                    match source.as_ref() {
                        Some(other) => {
                            other.update(cx, |page, _cx| page.terminals.insert(origin_id, set));
                        }
                        None => {
                            self.terminals.insert(origin_id, set);
                        }
                    }
                }
                return;
            }
            Placement::Placed => {}
        }
        // The tab it came from closes; its pane goes with it when it was the
        // pane's last tab, and the origin's active tab falls to a neighbour.
        if same_window {
            self.close_tab_in_pane(from_pane, from_tab, window, cx);
        } else {
            let Some(other) = source else {
                return;
            };
            other.update(cx, |page, cx| page.close_tab_quiet(from_pane, from_tab, cx));
            // Its only pane is left with no tab, so there is nothing to show:
            // the window it came from closes.
            if origin_empty {
                from_window.update(cx, |_, w, _| w.remove_window()).ok();
            }
        }
    }

    /// Opens a tab on the receiving page at the slot it was dropped on, at the
    /// same path, and leaves this pane's active tab where it was before.
    /// `Rejected` carries the shells that could not be attached, which is only
    /// when the tab was not added there; the caller gives them back to the tab
    /// they came from.
    fn place_tab(
        &mut self,
        start: String,
        sidebar: bool,
        to_pane: usize,
        to_index: usize,
        carried: Option<TerminalSet>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Placement {
        // The active tab is kept by identity, not by the number it had before:
        // the moved tab can land on that same slot, and then an index taken
        // beforehand would activate the moved tab instead.
        let active_id = self
            .group
            .tab(to_pane, self.group.active_tab(to_pane))
            .map(|tab| tab.entity_id());
        let Some(new_tab) = self.group.add_tab(to_pane, window, cx) else {
            return Placement::Rejected(carried);
        };
        self.subscribe_tab(&new_tab, cx);
        self.configure_tab(&new_tab, Some(start), sidebar, cx);
        let added = self.group.tab_count(to_pane) - 1;
        self.group.reorder_tab(to_pane, added, to_index.min(added));
        if let Some((_, position)) = active_id.and_then(|id| self.group.locate_tab(id)) {
            self.group.restore_active_tab(to_pane, position);
        }
        // The shells travel with the tab: the same views, only listened to by the
        // page that owns the tab now. Dropping the origin's entry would end them.
        if let Some(mut set) = carried {
            self.rebind_terminals(&new_tab, &mut set, cx);
            self.terminals.insert(new_tab.entity_id(), set);
        }
        self.schedule_save(cx);
        cx.notify();
        Placement::Placed
    }

    // A moved tab's terminal events must reach the page that owns it now, so the
    // handlers are re-registered for the tab it landed in.
    fn rebind_terminals(&mut self, tab: &Entity<ExplorerPane>, set: &mut TerminalSet, cx: &mut Context<Self>) {
        let tab_id = tab.entity_id();
        for slot in &mut set.terminals {
            let terminal = slot.0.clone();
            slot.1 = cx.subscribe(&terminal, move |page, terminal, event, cx| match event {
                TerminalEvent::RestartRequested => {
                    page.replace_terminal(tab_id, terminal.entity_id(), true, cx)
                }
            });
        }
    }

    /// Shells for a tab that was torn off into a window of its own. They arrive
    /// after that window opened, so the handlers are re-registered here before
    /// the shells run: the page that owns the tab now must receive its events.
    // Owning the shells is not enough: the panel that shows them is open only
    // when this page says so, so the tab that arrived also has to be marked as
    // showing one, on the side the tab was taken from.
    pub(crate) fn adopt_terminals(
        &mut self,
        mut set: TerminalSet,
        side: DockSide,
        size: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = (0..self.group.pane_count())
            .flat_map(|pane| (0..self.group.tab_count(pane)).map(move |tab| (pane, tab)))
            .find_map(|(pane, tab)| self.group.tab(pane, tab))
        else {
            return;
        };
        self.rebind_terminals(&tab, &mut set, cx);
        self.terminals.insert(tab.entity_id(), set);
        self.terminal_side = side;
        self.terminal_open = true;
        if size > 0.0 {
            self.set_terminal_size(size);
        }
        tab.update(cx, |pane, _| pane.terminal_shown = true);
        cx.notify();
    }

    /// A tab whose preview has unsaved edits cannot leave its page: the editor
    /// is not carried across pages, so the move is refused and said on the tab
    /// that still holds it.
    fn refuse_unsaved_edits(&mut self, tab: &gpui::Entity<ExplorerPane>, cx: &mut Context<Self>) {
        tracing::info!("drop refused: tab {} has unsaved preview edits", tab.entity_id());
        let message = prime_files_core::t!("A aba tem edições não salvas; a mudança foi cancelada").to_string();
        tab.update(cx, |pane, _cx| pane.set_status(StatusLevel::Error, message));
    }

    /// The other half of the tear-off, once the new window is known. The tab
    /// that left is closed only when that window exists and took the shells:
    /// when it did not, nothing owns them, so the tab stays and takes them back
    /// instead of closing with a shell nowhere to run.
    pub(crate) fn finish_tear_off(
        &mut self,
        pane: usize,
        tab: usize,
        tab_id: EntityId,
        outcome: Result<(), Option<(TerminalSet, DockSide, f32)>>,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            Ok(()) => {
                // A tab with unsaved edits is never closed by a move, so the copy
                // that landed elsewhere is the one to remove instead.
                if let Some(origin) = self.group.tab(pane, tab)
                    && origin.read(cx).preview_dirty
                {
                    self.refuse_unsaved_edits(&origin, cx);
                    return;
                }
                self.close_tab_quiet(pane, tab, cx);
            }
            Err(Some((set, _, _))) => {
                // The window never opened: the tab takes its shells back.
                self.terminals.insert(tab_id, set);
                cx.notify();
            }
            // The window never opened and the tab had no shell: keep the tab.
            Err(None) => {}
        }
    }

    /// [`Self::close_tab_in_pane`] without moving focus: the cross-window move
    /// closes a tab in a window it is not standing in.
    fn close_tab_quiet(&mut self, pane_index: usize, tab_index: usize, cx: &mut Context<Self>) {
        let outcome = self.group.close_tab_quiet(pane_index, tab_index);
        for id in &outcome.removed {
            self.tab_subscriptions.remove(id);
            self.terminals.remove(id);
        }
        self.schedule_save(cx);
        cx.notify();
    }

    // Mirrors a tab's navigation into the other panes while syncing is enabled.
    fn on_pane_event(
        &mut self,
        source: Entity<ExplorerPane>,
        event: &PaneEvent,
        cx: &mut Context<Self>,
    ) {
        let path = match event {
            PaneEvent::Navigated(path) => path,
            PaneEvent::SplitRequested { side, fraction } => {
                self.split_from_edge(*side, *fraction, cx);
                return;
            }
            PaneEvent::TerminalRequested { side, size } => {
                self.open_terminal_at(*side, *size, cx);
                return;
            }
            PaneEvent::OpenInNewTab { folder, select, middle } => {
                let background = *middle && self.background_tabs;
                self.open_in_new_tab_later(folder.clone(), select.clone(), background, cx);
                return;
            }
        };
        // A tab changed directory: persist the new session (a tab's cwd is part
        // of the snapshot), regardless of whether syncing is on.
        self.schedule_save(cx);
        if !self.synced_panes {
            return;
        }
        // Only mirror navigation from a visible (active) tab; a background tab
        // (e.g. one restored on startup) must not move the other panes.
        if !self.group.is_active_tab(source.entity_id()) {
            return;
        }
        for tab in self.group.other_active_tabs(source.entity_id()) {
            let path = path.clone();
            // `navigate_to_synced` (not `change_dir`) is deliberate: it does not
            // re-emit `PaneEvent::Navigated`, which would mirror back to the
            // source and loop indefinitely. Don't replace it with a regular
            // navigation method.
            tab.update(cx, |pane, cx| pane.navigate_to_synced(path, cx));
        }
    }

    /// Ensures a split exists and uses `direction`. With one pane it opens a
    /// second rooted at the active tab's directory; with two it just re-orients
    /// (so the other split shortcut flips horizontal/vertical). Always keeps the
    /// 2-way cap (§3.1).
    pub fn split(
        &mut self,
        direction: SplitDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.group.set_direction(direction);
        if self.group.pane_count() < 2 {
            let cwd = self.group.active_pane().read(cx).cwd.clone();
            if let Some(index) = self.add_explorer_pane(Some(cwd), window, cx) {
                self.group.set_active(index, window, cx);
            }
        } else {
            self.group.focus_active(window, cx);
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// Opens a second pane out of the `side` edge a pane was dragged by,
    /// taking `fraction` of the room on that side; it shows the folder the
    /// active tab shows, as the split shortcuts do.
    fn split_from_edge(&mut self, side: DockSide, fraction: f32, cx: &mut Context<Self>) {
        if self.group.pane_count() >= 2 {
            return;
        }
        let Some(window) = cx.windows().into_iter().next() else {
            return;
        };
        let direction = if side.is_column() { SplitDirection::Vertical } else { SplitDirection::Horizontal };
        let first = matches!(side, DockSide::Left | DockSide::Top);
        let this = cx.entity().downgrade();
        // The event arrives inside the pane's update; the new pane is built
        // with the window, which is reached from a task of its own.
        cx.spawn(async move |_, cx| {
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |page, cx| {
                        page.group.set_direction(direction);
                        let cwd = page.group.active_pane().read(cx).cwd.clone();
                        let index = if first { 0 } else { 1 };
                        let Some((index, tab)) = page.group.add_pane_at(index, window, cx) else {
                            return;
                        };
                        page.subscribe_tab(&tab, cx);
                        page.configure_tab(&tab, Some(cwd), false, cx);
                        // Without its own preview, as `add_explorer_pane` opens one.
                        tab.update(cx, |pane, _| pane.preview_visible = false);
                        page.group.set_ratio(if first { fraction } else { 1.0 - fraction });
                        page.group.set_active(index, window, cx);
                        page.schedule_save(cx);
                        cx.notify();
                    })
                    .log_err();
                })
                .log_err();
        })
        .detach();
    }

    /// Opens the terminal on `side`, `size` deep, from its bubble on an edge
    /// of the listing; docking it there is remembered in the config.
    fn open_terminal_at(&mut self, side: DockSide, size: f32, cx: &mut Context<Self>) {
        if self.terminal_side != side {
            self.terminal_side = side;
            super::view::panels::save_layout("terminal", format!("\"{}\"", side.as_str()), cx);
        }
        self.set_terminal_size(size);
        if self.terminal_open {
            cx.notify();
            return;
        }
        let Some(window) = cx.windows().into_iter().next() else {
            return;
        };
        let this = cx.entity().downgrade();
        // As for a split: the event arrives inside the pane's update, and
        // opening focuses the shell, which needs the window.
        cx.spawn(async move |_, cx| {
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |page, cx| {
                        if !page.terminal_open {
                            page.toggle_terminal(window, cx);
                        }
                    })
                    .log_err();
                })
                .log_err();
        })
        .detach();
    }

    /// Closes a whole pane (its × button), keeping at least one open (§3.1).
    /// No-op for the last pane.
    pub fn close_pane(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let removed = self.group.remove_pane(index, window, cx);
        if removed.is_empty() {
            return;
        }
        for id in &removed {
            self.tab_subscriptions.remove(id);
            self.terminals.remove(id);
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// Makes `index` the active pane and moves keyboard focus to it.
    pub fn set_active(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.group.set_active(index, window, cx) {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    fn focus_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.group.focus_next(window, cx) {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    fn focus_prev(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.group.focus_prev(window, cx) {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Applies the `[ui]` config section to every tab (§5 of `config.md`).
    pub fn apply_config_ui(&mut self, ui: &Ui, cx: &mut Context<Self>) {
        self.ui = ui.clone();
        for tab in self.group.all_tabs() {
            tab.update(cx, |pane, cx| pane.apply_config_ui(ui, cx));
        }
    }

    /// Applies the `[explorer]` config section: the default split orientation and
    /// the synced-panes opt-in. Enabling sync immediately mirrors the active
    /// tab's directory into the other panes.
    pub fn apply_config_explorer(&mut self, explorer: &ExplorerConfig, cx: &mut Context<Self>) {
        // Only adopt the configured orientation while unsplit, so a config reload
        // does not silently flip a split the user arranged via the shortcuts.
        if self.group.pane_count() < 2 {
            self.group.set_direction(explorer.split_direction);
        }
        let enabling = explorer.synced_panes && !self.synced_panes;
        self.synced_panes = explorer.synced_panes;
        self.background_tabs = explorer.background_tabs;
        self.open_from_other_apps = explorer.open_from_other_apps;
        if enabling {
            let active_id = self.group.active_pane().entity_id();
            let path = self.group.active_pane().read(cx).cwd.clone();
            for tab in self.group.other_active_tabs(active_id) {
                let path = path.clone();
                tab.update(cx, |pane, cx| pane.navigate_to_synced(path, cx));
            }
            // Mirroring changed the other tabs' directories, but
            // `navigate_to_synced` deliberately emits no `Navigated` event, so
            // nothing else schedules a save. Persist the new session here.
            self.schedule_save(cx);
        }
        cx.notify();
    }

    /// Applies the `[layout]` config section: where the sidebar, the preview
    /// and the terminal dock, and the tabs' layout.
    pub fn apply_config_layout(&mut self, layout: &Layout, cx: &mut Context<Self>) {
        super::view::panels::load_sizes();
        super::view::panels::set_sides(layout.sidebar, layout.preview);
        self.terminal_side = layout.terminal;
        self.group.set_vertical_tabs(layout.vertical_tabs);
        super::view::panels::set_move_grips(layout.move_grips);
        // The panes draw the sidebar: each one redraws.
        if super::tags::set_in_sidebar(layout.sidebar_tags) {
            cx.refresh_windows();
        }
        cx.notify();
    }

    /// Applies the `[sidebar]` config section: the style and its parts.
    pub fn apply_config_sidebar(
        &mut self,
        sidebar: &prime_files_core::config::Sidebar,
        cx: &mut Context<Self>,
    ) {
        let look = sidebar.look();
        super::view::panels::set_icon_strip(look.icons_only);
        // The panes draw the sidebar: each one redraws.
        if super::places::set_look(look) {
            cx.refresh_windows();
        }
        cx.notify();
    }

    /// Applies the `[compact]` config section to the tab rows.
    pub fn apply_config_compact(&mut self, compact: &Compact, cx: &mut Context<Self>) {
        self.group.set_compact(compact.clone());
        cx.notify();
    }

    /// Footer status for the active tab (a config error in `RootView` still
    /// takes precedence over this).
    pub fn status_for_footer(&self, cx: &App) -> Option<(String, StatusLevel)> {
        self.group.active_pane().read(cx).status_for_footer()
    }

    /// Selection and listing counts for the active tab, as `(selected, total)`,
    /// for the footer's "N selected" / "N items" indicators.
    pub fn selection_counts(&self, cx: &App) -> (usize, usize) {
        let pane = self.group.active_pane().read(cx);
        (pane.selection.len(), pane.filtered_entries.len())
    }

    /// Folders and files in the active tab, for the footer: `(folders, files
    /// shown, files in the folder)`. Shown is after the filter or search.
    pub fn listing_counts(&self, cx: &App) -> (usize, usize, usize) {
        let pane = self.group.active_pane().read(cx);
        let is_file = |entry: &&std::sync::Arc<prime_files_services::fs::listing::FileEntryDto>| entry.kind != "dir";
        let folders = pane.filtered_entries.iter().filter(|entry| entry.kind == "dir").count();
        let shown = pane.filtered_entries.iter().filter(is_file).count();
        // Search results come from other folders too: compared with this
        // folder's files they read as "1121 of 272".
        let total = if pane.search_results.is_some() {
            shown
        } else {
            pane.entries.iter().filter(is_file).count()
        };
        (folders, shown, total)
    }

    /// Listing zoom of the active tab, for the footer's zoom control.
    pub fn zoom(&self, cx: &App) -> f32 {
        self.group.active_pane().read(cx).zoom
    }

    /// Sets the listing zoom of the active tab.
    pub fn set_zoom(&self, zoom: f32, cx: &mut App) {
        self.group
            .active_pane()
            .update(cx, |pane, cx| pane.set_zoom(zoom, cx));
    }

    /// Shows `folder` and selects `select` in it, the way another program
    /// asks for a path: a new tab in the active pane, unless the active tab is
    /// already showing that folder.
    pub fn open_path(
        &mut self,
        folder: String,
        select: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_path_with(folder, select, false, window, cx);
    }

    /// Shows `folder` in the tab on screen instead of a new one: a window
    /// opened for one folder (a tab torn off) has just that tab.
    pub fn open_path_in_place(
        &mut self,
        folder: String,
        select: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_path_with(folder, select, true, window, cx);
    }

    fn open_path_with(
        &mut self,
        folder: String,
        select: Option<String>,
        in_place: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane_index = self.group.active();
        let current = self.group.active_pane().clone();
        let already_there = super::same_path(&current.read(cx).cwd, &folder);
        let tab = if already_there {
            current
        } else if in_place {
            let sidebar_visible = current.read(cx).sidebar_visible;
            self.configure_tab(&current, Some(folder), sidebar_visible, cx);
            current
        } else {
            let sidebar_visible = current.read(cx).sidebar_visible;
            let Some(tab) = self.group.add_tab(pane_index, window, cx) else {
                return;
            };
            self.subscribe_tab(&tab, cx);
            self.configure_tab(&tab, Some(folder), sidebar_visible, cx);
            self.group.set_active(pane_index, window, cx);
            tab
        };
        tab.update(cx, |pane, cx| {
            // Loaded now rather than on the next frame, so the file asked for is
            // there to select.
            pane.ensure_loaded(cx);
            if let Some(select) = &select {
                pane.reveal(select);
            }
            cx.notify();
        });
        self.group.focus_active(window, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    /// Opens a tab beside the active one on `folder`, selecting `select` in
    /// it, from an item's middle click or its menu. Unlike [`Self::open_path`]
    /// it always makes a tab, and `background` leaves it behind the current
    /// one, as a browser's middle click does.
    pub fn open_in_new_tab(
        &mut self,
        folder: String,
        select: Option<String>,
        background: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane_index = self.group.active();
        let current = self.group.active_pane().clone();
        let sidebar_visible = current.read(cx).sidebar_visible;
        let Some(tab) = self.group.add_tab(pane_index, window, cx) else {
            return;
        };
        self.subscribe_tab(&tab, cx);
        self.configure_tab(&tab, Some(folder), sidebar_visible, cx);
        tab.update(cx, |pane, cx| {
            pane.ensure_loaded(cx);
            if let Some(select) = &select {
                pane.reveal(select);
            }
        });
        if background {
            // `add_tab` activated the new tab; the one clicked in comes back.
            if let Some((pane, index)) = self.group.locate_tab(current.entity_id()) {
                self.group.set_active_tab(pane, index, window, cx);
            }
        }
        self.group.set_active(pane_index, window, cx);
        self.group.focus_active(window, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    // The event arrives inside the pane's update, and a tab is built with the
    // window, which is reached from a task of its own (as for a split).
    fn open_in_new_tab_later(&mut self, folder: String, select: Option<String>, background: bool, cx: &mut Context<Self>) {
        let Some(window) = cx.windows().into_iter().next() else {
            return;
        };
        let this = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |page, cx| page.open_in_new_tab(folder, select, background, window, cx)).log_err();
                })
                .log_err();
        })
        .detach();
    }

    /// Points the tab with entity id `tab_id` at `folder`, selecting `select`
    /// in it. Returns whether such a tab exists.
    pub fn navigate_tab(
        &mut self,
        tab_id: u64,
        folder: String,
        select: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self
            .group
            .all_tabs()
            .into_iter()
            .find(|tab| tab.entity_id().as_u64() == tab_id)
        else {
            return false;
        };
        if let Some((pane_index, tab_index)) = self.group.locate_tab(tab.entity_id()) {
            self.group.set_active_tab(pane_index, tab_index, window, cx);
            self.group.set_active(pane_index, window, cx);
        }
        tab.update(cx, |pane, cx| {
            pane.change_dir(folder, window, cx);
            pane.ensure_loaded(cx);
            if let Some(select) = &select {
                pane.reveal(select);
            }
        });
        self.group.focus_active(window, cx);
        cx.notify();
        true
    }

    /// Every open tab as `(entity id, folder, whether it is the active one)`.
    pub fn tabs(&self, cx: &App) -> Vec<(u64, String, bool)> {
        let active = self.group.active_pane().entity_id();
        self.group
            .all_tabs()
            .into_iter()
            .map(|tab| {
                let id = tab.entity_id();
                (id.as_u64(), tab.read(cx).cwd.clone(), id == active)
            })
            .collect()
    }

    /// Absolute path of the active tab's current directory, for the footer.
    pub fn current_path(&self, cx: &App) -> String {
        self.group.active_pane().read(cx).cwd.clone()
    }

    // Captures the current panes/tabs into a persistable snapshot (§4).
    fn session_snapshot(&self, cx: &App) -> SessionSnapshot {
        let panes = (0..self.group.pane_count())
            .map(|pane_index| {
                let tabs = (0..self.group.tab_count(pane_index))
                    .filter_map(|tab_index| {
                        self.group
                            .tab(pane_index, tab_index)
                            .map(|tab| tab.read(cx).cwd.clone())
                    })
                    .collect();
                PaneSnapshot {
                    tabs,
                    active_tab: self.group.active_tab(pane_index),
                }
            })
            .collect();
        SessionSnapshot {
            panes,
            active_pane: self.group.active(),
            direction: self.group.direction(),
        }
    }

    // Debounced session save: every mutation reschedules this, so a burst of
    // changes results in a single redb write after `SAVE_DEBOUNCE` of quiet. The
    // blocking `put` runs on the background executor, off the UI thread.
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if self.store.is_none() {
            return;
        }
        self.save_task = Some(cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let cx = cx.clone();
            async move {
                cx.background_executor().timer(SAVE_DEBOUNCE).await;
                let prepared = this
                    .read_with(&cx, |this, cx| {
                        let store = this.store.clone()?;
                        let bytes = serde_json::to_vec(&this.session_snapshot(cx)).log_err()?;
                        Some((store, bytes))
                    })
                    .ok()
                    .flatten();
                let Some((store, bytes)) = prepared else {
                    return;
                };
                cx.background_spawn(async move {
                    store.put(&SESSION_KEY, &bytes).log_err();
                })
                .await;
            }
        }));
    }

    // Builds the render callbacks routing every tab/pane interaction back here.
    fn pane_callbacks() -> PaneGroupCallbacks<Self> {
        PaneGroupCallbacks {
            on_activate_pane: Rc::new(|this: &mut Self, pane, window, cx| {
                this.set_active(pane, window, cx)
            }),
            on_close_pane: Rc::new(|this: &mut Self, pane, window, cx| {
                this.close_pane(pane, window, cx)
            }),
            // The "+" opens what `[ui] new_tab_mode` says: a tab at once, or
            // the box. Shift+click always asks.
            on_new_tab: Rc::new(|this: &mut Self, pane, window, cx| {
                let ask = window.modifiers().shift;
                this.new_tab_request(pane, ask, window, cx);
            }),
            on_activate_tab: Rc::new(|this: &mut Self, pane, tab, window, cx| {
                this.activate_tab(pane, tab, window, cx)
            }),
            on_close_tab: Rc::new(|this: &mut Self, pane, tab, window, cx| {
                this.close_tab_in_pane(pane, tab, window, cx)
            }),
            on_tab_menu: Rc::new(|this: &mut Self, pane, tab, window, cx| {
                this.open_tab_menu(pane, tab, window, cx)
            }),
            on_move_tab: Rc::new(|this: &mut Self, dragged, from_window, to_pane, to_index, window, cx| {
                this.move_tab(dragged, from_window, to_pane, to_index, window, cx)
            }),
            on_group_drag: Rc::new(|this: &mut Self, drag, _window, cx| {
                this.group.begin_drag(drag);
                if drag == GroupDrag::EvenOut {
                    this.schedule_save(cx);
                }
                cx.notify();
            }),
        }
    }
}

/// One explorer tab's terminals: the panel's own tabs, one shown.
pub(crate) struct TerminalSet {
    terminals: Vec<(Entity<TerminalView>, Subscription)>,
    active: usize,
}

/// Whether a dropped tab was taken by the receiving page.
enum Placement {
    Placed,
    Rejected(Option<TerminalSet>),
}

impl TerminalSet {
    fn active(&self) -> Option<&Entity<TerminalView>> {
        self.terminals.get(self.active).or(self.terminals.last()).map(|(terminal, _)| terminal)
    }

    fn index_of(&self, id: EntityId) -> Option<usize> {
        self.terminals.iter().position(|(terminal, _)| terminal.entity_id() == id)
    }
}

/// How long the folder must stay put before an unused terminal follows it:
/// arrowing through folders would otherwise start and kill a shell at each.
const TERMINAL_FOLLOW_DELAY: Duration = Duration::from_millis(350);

impl ExplorerPage {
    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_open = !self.terminal_open;
        if self.terminal_open {
            let mut terminal = self.focused_terminal(cx);
            // Opening shows the tab's folder at once; the follow delay is for
            // moving through folders with the panel open.
            let tab = self.group.active_pane().clone();
            let wanted = terminal_directory(&tab.read(cx).cwd);
            let view = terminal.read(cx);
            if !view.is_used() && !view.has_exited() && view.directory() != wanted.as_path() {
                self.replace_terminal(tab.entity_id(), terminal.entity_id(), false, cx);
                terminal = self.focused_terminal(cx);
            }
            window.focus(&terminal.focus_handle(cx));
        } else {
            self.group.focus_active(window, cx);
        }
        cx.notify();
    }

    // The focused tab's shown terminal, started in that tab's folder if it
    // has none.
    fn focused_terminal(&mut self, cx: &mut Context<Self>) -> Entity<TerminalView> {
        let tab = self.group.active_pane().clone();
        if let Some(terminal) = self.terminals.get(&tab.entity_id()).and_then(TerminalSet::active) {
            return terminal.clone();
        }
        self.add_terminal(&tab, cx)
    }

    // A new terminal in the tab's folder, shown.
    fn add_terminal(&mut self, tab: &Entity<ExplorerPane>, cx: &mut Context<Self>) -> Entity<TerminalView> {
        let (terminal, subscription) = self.spawn_terminal(tab, cx);
        let set = self
            .terminals
            .entry(tab.entity_id())
            .or_insert_with(|| TerminalSet { terminals: Vec::new(), active: 0 });
        set.terminals.push((terminal.clone(), subscription));
        set.active = set.terminals.len() - 1;
        terminal
    }

    fn spawn_terminal(
        &mut self,
        tab: &Entity<ExplorerPane>,
        cx: &mut Context<Self>,
    ) -> (Entity<TerminalView>, Subscription) {
        let directory = terminal_directory(&tab.read(cx).cwd);
        let terminal = cx.new(|cx| TerminalView::new(directory, cx));
        let tab_id = tab.entity_id();
        let subscription = cx.subscribe(&terminal, move |page: &mut Self, terminal, event, cx| match event {
            TerminalEvent::RestartRequested => page.replace_terminal(tab_id, terminal.entity_id(), true, cx),
        });
        (terminal, subscription)
    }

    // A new shell in the folder the tab is in now, in place of `terminal_id`.
    fn replace_terminal(&mut self, tab_id: EntityId, terminal_id: EntityId, take_focus: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.group.all_tabs().into_iter().find(|tab| tab.entity_id() == tab_id) else {
            return;
        };
        let Some(index) = self.terminals.get(&tab_id).and_then(|set| set.index_of(terminal_id)) else {
            return;
        };
        let replacement = self.spawn_terminal(&tab, cx);
        let terminal = replacement.0.clone();
        if let Some(slot) = self.terminals.get_mut(&tab_id).and_then(|set| set.terminals.get_mut(index)) {
            // Dropping the old view ends its shell.
            *slot = replacement;
        }
        if take_focus {
            self.focus_terminal_on_next_render = Some(terminal);
        }
        cx.notify();
    }

    fn close_terminal(&mut self, tab_id: EntityId, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(set) = self.terminals.get_mut(&tab_id) else {
            return;
        };
        if index < set.terminals.len() {
            // Dropping the view and its subscription ends the shell.
            drop(set.terminals.remove(index));
        }
        if set.terminals.is_empty() {
            // The last one closed: the panel goes with it, as in VS Code.
            self.terminals.remove(&tab_id);
            self.terminal_open = false;
            self.group.focus_active(window, cx);
        } else {
            set.active = set.active.min(set.terminals.len() - 1);
            if let Some(terminal) = set.active() {
                window.focus(&terminal.focus_handle(cx));
            }
        }
        cx.notify();
    }

    // The shown terminal of the focused tab, if nothing was typed into it and
    // the tab is now in another folder, moves there: a fresh shell, after the
    // folder has stayed put a moment. Asked on every render of the panel, so
    // navigating, switching tabs and opening the panel all land here.
    fn follow_tab_folder(&mut self, terminal: &Entity<TerminalView>, window: &Window, cx: &mut Context<Self>) {
        let tab = self.group.active_pane().clone();
        let wanted = terminal_directory(&tab.read(cx).cwd);
        let view = terminal.read(cx);
        if view.is_used() || view.has_exited() || view.directory() == wanted.as_path() {
            self.terminal_follow = None;
            return;
        }
        if self.terminal_follow.is_some() {
            return;
        }
        let take_focus = terminal.focus_handle(cx).is_focused(window);
        let (tab_id, terminal_id) = (tab.entity_id(), terminal.entity_id());
        self.terminal_follow = Some(cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
            cx.background_executor().timer(TERMINAL_FOLLOW_DELAY).await;
            this.update(cx, |page, cx| {
                page.terminal_follow = None;
                // Still the shown one, still unused: a key pressed during the
                // wait keeps it.
                let shown = page.terminals.get(&tab_id).and_then(TerminalSet::active).cloned();
                if shown.is_some_and(|shown| shown.entity_id() == terminal_id && !shown.read(cx).is_used()) {
                    page.replace_terminal(tab_id, terminal_id, take_focus, cx);
                }
            })
            .log_err();
        }));
    }

    // `AnyElement`, not `impl IntoElement`: that would keep `self` and `cx`
    // borrowed for as long as the element lives.
    fn render_terminal_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let terminal = self.focused_terminal(cx);
        if self.focus_terminal_on_next_render.take().is_some() {
            window.focus(&terminal.focus_handle(cx));
        }
        self.follow_tab_folder(&terminal, window, cx);
        let tab_id = self.group.active_pane().entity_id();
        // The folder, not the title the shell sets: PowerShell sets it to
        // its own executable's path, which says nothing about where it is.
        let label = terminal.read(cx).directory().display().to_string();
        let (names, active) = match self.terminals.get(&tab_id) {
            Some(set) => (
                set.terminals
                    .iter()
                    .map(|(terminal, _)| {
                        let directory = terminal.read(cx).directory().to_path_buf();
                        directory
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| directory.display().to_string())
                    })
                    .collect::<Vec<_>>(),
                set.active,
            ),
            None => (Vec::new(), 0),
        };

        let tabs = names.into_iter().enumerate().map(|(index, name)| {
            let shown = index == active;
            div()
                .id(("terminal-tab", index))
                .flex_shrink_0()
                .h(px(22.0))
                .pl(px(8.0))
                .pr(px(4.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .rounded(px(4.0))
                .text_xs()
                .cursor_pointer()
                .when(shown, |tab| tab.bg(rgb(theme::bg_hover())).text_color(rgb(theme::fg())))
                .when(!shown, |tab| {
                    tab.text_color(rgb(theme::fg_secondary())).hover(|tab| tab.bg(rgb(theme::bg_hover())))
                })
                .on_click(cx.listener(move |page, _, window, cx| {
                    if let Some(set) = page.terminals.get_mut(&tab_id) {
                        set.active = index;
                        if let Some(terminal) = set.active() {
                            window.focus(&terminal.focus_handle(cx));
                        }
                    }
                    cx.notify();
                }))
                .child(div().max_w(px(140.0)).whitespace_nowrap().text_ellipsis().overflow_hidden().child(name))
                .child(
                    div()
                        .id(("terminal-tab-close", index))
                        .p(px(2.0))
                        .rounded(px(3.0))
                        .hover(|button| button.bg(rgb(theme::border())))
                        .on_click(cx.listener(move |page, _, window, cx| {
                            cx.stop_propagation();
                            page.close_terminal(tab_id, index, window, cx);
                        }))
                        .child(
                            gpui_component::Icon::new(gpui_component::IconName::Close)
                                .size_3()
                                .text_color(rgb(theme::fg_secondary())),
                        ),
                )
        });

        let side = self.terminal_side;
        let size = self.fitted_terminal_size();
        let carrying = self.terminal_drag.is_some_and(|drag| drag.gesture == Gesture::Move);
        let resizing = self
            .terminal_drag
            .is_some_and(|drag| matches!(drag.gesture, Gesture::Resize { .. }));
        dock::frame(side, size, 1.0)
            .child(
                div()
                    .h(px(TERMINAL_HEADER_HEIGHT))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .bg(rgb(theme::toolbar_bg()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .child(
                                // The title is the terminal's handle: dragged,
                                // it carries the panel to another side.
                                div()
                                    .id("terminal-handle")
                                    .flex_shrink_0()
                                    .mr(px(4.0))
                                    .px(px(4.0))
                                    .rounded(px(4.0))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::fg()))
                                    .cursor(CursorStyle::OpenHand)
                                    .hover(|handle| handle.bg(rgb(theme::bg_hover())))
                                    .when(carrying, |handle| handle.bg(rgb(theme::accent_subtle())))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|page, event: &MouseDownEvent, _window, cx| {
                                            cx.stop_propagation();
                                            page.terminal_drag = Some(TerminalDrag {
                                                gesture: Gesture::Move,
                                                pointer: event.position,
                                                collapsing: false,
                                            });
                                            cx.notify();
                                        }),
                                    )
                                    .child("Terminal"),
                            )
                            .children(tabs)
                            .child(
                                // Another shell, in the tab's folder.
                                div()
                                    .id("terminal-new")
                                    .flex_shrink_0()
                                    .p(px(4.0))
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .hover(|button| button.bg(rgb(theme::bg_hover())))
                                    .on_click(cx.listener(|page, _, window, cx| {
                                        let tab = page.group.active_pane().clone();
                                        let terminal = page.add_terminal(&tab, cx);
                                        window.focus(&terminal.focus_handle(cx));
                                        cx.notify();
                                    }))
                                    .child(
                                        gpui_component::Icon::new(gpui_component::IconName::Plus)
                                            .size_3p5()
                                            .text_color(rgb(theme::fg_secondary())),
                                    ),
                            )
                            .child(
                                div()
                                    .ml(px(4.0))
                                    .min_w(px(0.0))
                                    .text_xs()
                                    .text_color(rgb(theme::fg_secondary()))
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .overflow_hidden()
                                    .child(label),
                            ),
                    )
                    .child(
                        div()
                            .id("terminal-close")
                            .flex_shrink_0()
                            .p(px(4.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .hover(|button| button.bg(rgb(theme::bg_hover())))
                            .on_click(cx.listener(|page, _, window, cx| page.toggle_terminal(window, cx)))
                            .child(
                                gpui_component::Icon::new(gpui_component::IconName::Close)
                                    .size_4()
                                    .text_color(rgb(theme::fg_secondary())),
                            ),
                    ),
            )
            .child(div().flex_1().min_h(px(0.0)).child(terminal))
            .child(
                // The inner edge: drag to change the size (past half the
                // smallest it closes), double click for the default. Last
                // so it lies over the header.
                dock::place_on_inner_edge(dock::strip("terminal-resize", side, resizing), side).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|page, event: &MouseDownEvent, _window, cx| {
                        if event.click_count >= 2 {
                            page.set_terminal_size(page.terminal_default_size());
                            page.terminal_drag = None;
                        } else {
                            page.terminal_drag = Some(TerminalDrag {
                                gesture: Gesture::Resize {
                                    start: dock::along(page.terminal_side, event.position),
                                    start_size: page.fitted_terminal_size(),
                                },
                                pointer: event.position,
                                collapsing: false,
                            });
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ),
            )
            .into_any_element()
    }
}

/// A drag of the terminal's inner edge, of its title toward another side, or
/// of the edge it waits at while closed (`dock::Gesture`).
#[derive(Clone, Copy, Debug)]
struct TerminalDrag {
    gesture: Gesture,
    pointer: Point<Pixels>,
    /// Pulled under half its smallest size: closed when the button comes up.
    collapsing: bool,
}

impl ExplorerPage {
    fn terminal_range(&self) -> (f32, f32) {
        let bounds = self.page_bounds.get();
        if self.terminal_side.is_column() {
            (TERMINAL_MIN_WIDTH, f32::from(bounds.size.width) - PANES_MIN)
        } else {
            (TERMINAL_MIN_HEIGHT, f32::from(bounds.size.height) - PANES_MIN.min(TERMINAL_MIN_HEIGHT * 2.0))
        }
    }

    fn terminal_size(&self) -> f32 {
        f32::from(if self.terminal_side.is_column() { self.terminal_width } else { self.terminal_height })
    }

    fn set_terminal_size(&mut self, size: f32) {
        if self.terminal_side.is_column() {
            self.terminal_width = px(size);
        } else {
            self.terminal_height = px(size);
        }
    }

    fn terminal_default_size(&self) -> f32 {
        if self.terminal_side.is_column() { TERMINAL_DEFAULT_WIDTH } else { TERMINAL_DEFAULT_HEIGHT }
    }

    // The size the terminal is drawn at: the one it was left at, within the
    // room the window has now, so a smaller window does not push the panes out.
    fn fitted_terminal_size(&self) -> f32 {
        let (min, max) = self.terminal_range();
        let size = self.terminal_size();
        if self.page_bounds.get().size.width <= px(0.0) { size } else { size.clamp(min, max.max(min)) }
    }

    // Follows a terminal drag. Returns whether one is under way.
    fn update_terminal_drag(&mut self, pointer: Point<Pixels>) -> bool {
        let Some(mut drag) = self.terminal_drag else {
            return false;
        };
        drag.pointer = pointer;
        let side = self.terminal_side;
        match drag.gesture {
            Gesture::Resize { start, start_size } => {
                let (min, max) = self.terminal_range();
                let raw = start_size + (dock::along(side, pointer) - start) * dock::growth(side);
                match dock::resized(raw, min, max) {
                    Resized::Size(size) => {
                        drag.collapsing = false;
                        self.set_terminal_size(size);
                    }
                    Resized::Collapse => drag.collapsing = true,
                }
            }
            // The terminal is opened from the listing's edges (their bubbles),
            // never pulled out of an edge of its own.
            Gesture::Open | Gesture::Move => {}
        }
        self.terminal_drag = Some(drag);
        true
    }

    // The button came up: ends the divider's drag (closing a pane squeezed
    // shut) and the terminal's (closing it, or docking it where it was let go).
    // The tab being dragged, let go at `event`: outside the window it closes
    // here and opens in a new window under the pointer. The last tab of the
    // window stays: tearing it off would leave this window empty.
    fn tear_off_tab(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((dragged, _from_window)) = crate::pane_group::take_dragged_tab() else {
            return;
        };
        // The tab can be closed while the drag is still going, so its position is
        // read now, not the one it had when the button was pressed.
        let Some((pane, tab)) = self.group.locate_tab(dragged) else {
            return;
        };
        // The same rule as the drop on another page: unsaved edits live only in
        // this page's editor, so a tear-off would throw them away.
        if let Some(origin_tab) = self.group.tab(pane, tab)
            && origin_tab.read(cx).preview_dirty
        {
            self.refuse_unsaved_edits(&origin_tab, cx);
            return;
        }
        if !cx.has_active_drag() {
            return;
        }
        let viewport = window.viewport_size();
        let position = event.position;
        let outside = position.x < px(0.0)
            || position.y < px(0.0)
            || position.x > viewport.width
            || position.y > viewport.height;
        let tabs: usize = (0..self.group.pane_count()).map(|index| self.group.tab_count(index)).sum();
        if !outside {
            return;
        }
        // A window with a single tab can still cross over, but only into another
        // window: let go over empty space it would leave this window with nothing
        // to show, so the tab stays.
        let only_tab = tabs <= 1;
        // gpui gives the release to the window the drag started in, so a tab let
        // go over another Prime Files window is seen here rather than on that
        // window's tab row. Hit-test the other windows: over one of their tab
        // rows the tab moves there; over nothing at all it opens a window.
        let here = window.window_handle();
        let origin = window.bounds().origin;
        let global = point(
            px(f32::from(origin.x) + f32::from(position.x)),
            px(f32::from(origin.y) + f32::from(position.y)),
        );
        tracing::info!(
            "tab let go at ({}, {}); {} other windows",
            f32::from(global.x),
            f32::from(global.y),
            cx.windows().len() - 1,
        );
        // The window's own root view is not `RootView` (it is wrapped), so
        // `downcast` never matched: the page of another window comes from the
        // registry in `windows.rs`. The pointer is taken from that window
        // itself, which is where gpui keeps the live position.
        let Some(origin_tab) = self.group.tab(pane, tab) else {
            return;
        };
        let start = origin_tab.read(cx).cwd.clone();
        let sidebar = origin_tab.read(cx).sidebar_visible;
        // Front to back, so a window that is covered cannot answer for a pointer
        // that is over the window on top of it. `cx.windows()` is creation order,
        // not the order on screen.
        let front_to_back = cx.window_stack().unwrap_or_else(|| cx.windows());
        let mut landing = None;
        for handle in front_to_back {
            if handle == here {
                continue;
            }
            let Some(page) = crate::windows::page_for(handle, cx) else {
                continue;
            };
            let Ok((bounds, pointer)) = handle.update(cx, |_, w, _| (w.bounds(), w.mouse_position())) else {
                continue;
            };
            tracing::info!(
                "window other: ({}, {}) {}x{}, pointer ({}, {})",
                f32::from(bounds.origin.x),
                f32::from(bounds.origin.y),
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
                f32::from(pointer.x),
                f32::from(pointer.y),
            );
            // Only the window the pointer is actually inside. Without this the
            // first window in the list wins on its last-known pointer, so a tab
            // let go over empty space lands in whichever window gpui painted
            // last. `mouse_position` is stale for a window the pointer is not
            // over, so the local point comes from the release point, as the
            // pointer would be inside this window's own coordinates.
            if !bounds.contains(&global) {
                continue;
            }
            let local = point(
                px(f32::from(global.x) - f32::from(bounds.origin.x)),
                px(f32::from(global.y) - f32::from(bounds.origin.y)),
            );
            let on_row = page.read(cx).group.landing(local);
            let Some((to_pane, to_index)) = on_row else {
                // The pointer is inside the window on top, so the tab was meant
                // for it: a window behind does not answer for that spot.
                tracing::info!("the pointer was inside that window but not on a measured tab row");
                break;
            };
            tracing::info!("landing at pane {to_pane}, slot {to_index}");
            landing = Some((handle, page, to_pane, to_index));
            break;
        }
        if let Some((target, page, to_pane, to_index)) = landing {
            // Only hand the shells over once a window actually takes the tab;
            // on a path where nothing takes it, this tab keeps them.
            let carried = self.terminals.remove(&origin_tab.entity_id());
            let outcome = target
                .update(cx, move |_, w, app| {
                    page.update(app, |page, app| {
                        page.place_tab(start.clone(), sidebar, to_pane, to_index, carried, w, app)
                    })
                })
                .ok();
            let placed = match outcome {
                Some(Placement::Placed) => true,
                Some(Placement::Rejected(set)) => {
                    // The tab was not added there, so the shells stay with this tab.
                    if let Some(set) = set {
                        self.terminals.insert(origin_tab.entity_id(), set);
                    }
                    false
                }
                // The receiving page is gone, so the placement never ran and
                // nothing landed; the shells went with that page.
                None => false,
            };
            if placed {
                self.close_tab_in_pane(pane, tab, window, cx);
                // This window is left with no tab, so it closes. Deferred: this
                // page is the one being updated here, and a window cannot be
                // removed from inside its own update.
                if only_tab {
                    cx.defer(move |cx| {
                        here.update(cx, |_, w, _| w.remove_window()).ok();
                    });
                }
                return;
            }
        }
        // Its only tab, let go over empty space: it stays where it is, otherwise
        // this window would have nothing left to show.
        if only_tab {
            return;
        }
        let Some(entity) = self.group.tab(pane, tab) else {
            return;
        };
        let folder = entity.read(cx).cwd.clone();
        let window_bounds = window.bounds();
        let origin = window_bounds.origin + position;
        let window_size = window_bounds.size;
        // Shells taken before the tab closes, so they can be handed to the window
        // that opens; the old page keeps nothing of its own once the tab is gone.
        // The side and size travel with them: the new window draws the panel only
        // when it is told to, and where.
        let carried = self
            .terminals
            .remove(&entity.entity_id())
            .map(|set| (set, self.terminal_side, self.fitted_terminal_size()));
        let tab_id = entity.entity_id();
        let page = cx.entity().downgrade();
        // After this update: a window opened from inside another's update
        // would borrow the app twice. The tab is closed only once that window
        // exists and has taken the shells: if it never opened, the tab stays and
        // takes its shells back instead of closing with a shell dropped with
        // nothing left to run it.
        cx.defer(move |cx| {
            let outcome = crate::windows::open_window_at(folder, origin, window_size, carried, cx);
            page.update(cx, |page, cx| page.finish_tear_off(pane, tab, tab_id, outcome, cx)).ok();
        });
    }

    fn finish_page_drags(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.group.finish_drag() {
            self.close_pane(index, window, cx);
        }
        self.schedule_save(cx);
        if let Some(drag) = self.terminal_drag.take() {
            match drag.gesture {
                Gesture::Resize { start_size, .. } if drag.collapsing => {
                    self.set_terminal_size(start_size);
                    if self.terminal_open {
                        self.toggle_terminal(window, cx);
                    }
                }
                Gesture::Move => {
                    let target = dock::nearest_side(self.page_bounds.get(), drag.pointer);
                    if target != self.terminal_side {
                        self.terminal_side = target;
                        super::view::panels::save_layout("terminal", format!("\"{}\"", target.as_str()), cx);
                    }
                }
                _ => {}
            }
        }
        cx.notify();
    }

    // While the terminal is carried, where it would land.
    fn render_terminal_landing(&self) -> Option<AnyElement> {
        let drag = self.terminal_drag.filter(|drag| drag.gesture == Gesture::Move)?;
        let bounds = self.page_bounds.get();
        let target = dock::nearest_side(bounds, drag.pointer);
        let (room, size, min) = if target.is_column() {
            (f32::from(bounds.size.width), f32::from(self.terminal_width), TERMINAL_MIN_WIDTH)
        } else {
            (f32::from(bounds.size.height), f32::from(self.terminal_height), TERMINAL_MIN_HEIGHT)
        };
        Some(dock::landing(target, size.min(room * 0.45).max(min.min(room))).into_any_element())
    }
}

// The tab's folder when it is one on disk; places like "This PC", a tag or
// the network have no folder a shell can start in. Told by the address
// alone: this is asked on every render of the panel (`follow_tab_folder`),
// and until 12/11/2026 it asked the disk, which on a share that stopped
// answering held the window 21 s per frame (docs/PERFORMANCE.md, pass 19).
// The tab only holds folders it listed, so an address on disk is a folder.
fn terminal_directory(cwd: &str) -> std::path::PathBuf {
    if is_disk_folder_address(cwd) { std::path::PathBuf::from(cwd) } else { std::path::PathBuf::from(home_dir()) }
}

// A drive's folder (`C:\…`) or a share's (`\\server\share\…`); not a
// server alone, whose shares are a list and no folder.
fn is_disk_folder_address(address: &str) -> bool {
    let path = std::path::Path::new(address);
    if !path.is_absolute() {
        return false;
    }
    match address.strip_prefix(r"\\") {
        Some(rest) => {
            let mut parts = rest.split(['\\', '/']).filter(|part| !part.is_empty());
            match parts.next() {
                // `\\?\C:\…`: a drive's folder, written long.
                Some("?") => true,
                // `\\.\…`: a device, not a folder.
                Some(".") | None => false,
                Some(_server) => parts.next().is_some(),
            }
        }
        None => true,
    }
}

impl Render for ExplorerPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A video in full screen covers the window: the tab bar, the other
        // panes and the terminal stay out of the way until it leaves.
        let active = self.group.active_pane().clone();
        if active.read(cx).media_fullscreen {
            return div().size_full().bg(rgb(theme::preview_backdrop())).child(active).into_any_element();
        }
        let callbacks = Self::pane_callbacks();
        self.group.set_title_bar_allowed(!self.terminal_beside());
        // The listing's edges offer the terminal while it is closed.
        let terminal_open = self.terminal_open;
        for tab in self.group.active_tabs() {
            tab.update(cx, |pane, _| pane.terminal_shown = terminal_open);
        }
        let body = self.group.render(window, cx, &callbacks);
        let collapsing = self.terminal_drag.is_some_and(|drag| drag.collapsing);
        let terminal_panel = (self.terminal_open && !collapsing).then(|| self.render_terminal_panel(window, cx));
        let side = self.terminal_side;
        let panes = div().flex_1().min_h(px(0.0)).min_w(px(0.0)).flex().flex_col().child(body);
        // The panes and the terminal on its side of them, first in the row
        // or column when it docks left or above.
        let (before, after) = if matches!(side, DockSide::Left | DockSide::Top) {
            (terminal_panel, None)
        } else {
            (None, terminal_panel)
        };
        let arranged = div()
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .flex()
            .when(side.is_column(), |this| this.flex_row())
            .when(!side.is_column(), |this| this.flex_col())
            .children(before)
            .child(panes)
            .children(after)
            .child(dock::measure(self.page_bounds.clone()))
            .children(self.render_terminal_landing());

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(gpui::rgba(if theme::is_glass() {0} else {((theme::bg()&0xFFFFFF)<<8)|255}))
            .key_context(PANES_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &SplitVertical, window, cx| {
                this.split(SplitDirection::Vertical, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SplitHorizontal, window, cx| {
                this.split(SplitDirection::Horizontal, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPane1, window, cx| {
                this.set_active(0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPane2, window, cx| {
                this.set_active(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusNextPane, window, cx| {
                this.focus_next(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPrevPane, window, cx| {
                this.focus_prev(window, cx);
            }))
            // Ctrl+T follows `[ui] new_tab_mode` and nothing else: the live
            // modifier is read for the "+" click, not here, so a Shift chord
            // rebound to this command still honours the folder mode. GoTo, and
            // Shift+click on the "+", are the ways to ask.
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                let pane = this.group.active();
                this.new_tab_request(pane, false, window, cx);
            }))
            // Ctrl+Shift+T opens the box that searches the computer or takes
            // a typed path.
            .on_action(cx.listener(|this, _: &DuplicateTab, window, cx| {
                let pane = this.group.active();
                let tab = this.group.active_tab(pane);
                this.duplicate_tab(pane, tab, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoTo, window, cx| {
                this.toggle_palette(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                let pane = this.group.active();
                // The last tab of the last pane closes the window, as Ctrl+W
                // does in the Explorer and in browsers (issue #9); before, it
                // did nothing.
                if this.group.pane_count() == 1 && this.group.tab_count(pane) <= 1 {
                    window.remove_window();
                    return;
                }
                let tab = this.group.active_tab(pane);
                this.close_tab_in_pane(pane, tab, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleTerminal, _window, cx| {
                #[cfg(any(target_os="linux", windows))]
                this.group.active_pane().clone().update(cx, |pane,cx| pane.open_current_native_terminal(cx));
                #[cfg(not(any(target_os="linux", windows)))]
                this.toggle_terminal(_window, cx);
            }))
            // A tab let go outside the window opens in a window of its own,
            // as a browser tab torn off; let go inside, it was a reorder.
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|page, event: &MouseUpEvent, window, cx| page.tear_off_tab(event, window, cx)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|_page, _event: &MouseUpEvent, _window, _cx| {
                    crate::pane_group::take_dragged_tab();
                }),
            )
            .when(self.terminal_drag.is_some() || self.group.dragging(), |this| {
                this.on_mouse_move(cx.listener(|page, event: &MouseMoveEvent, window, cx| {
                    if event.pressed_button != Some(MouseButton::Left) {
                        // The button came up outside the window.
                        page.finish_page_drags(window, cx);
                        return;
                    }
                    if page.group.drag_to(event.position) {
                        cx.notify();
                    }
                    if page.update_terminal_drag(event.position) {
                        cx.notify();
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|page, _: &MouseUpEvent, window, cx| page.finish_page_drags(window, cx)),
                )
                // Let go over the title bar, which is the root's, not the page's.
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|page, _: &MouseUpEvent, window, cx| page.finish_page_drags(window, cx)),
                )
            })
            .on_action(cx.listener(|this, _: &ToggleSidebar, _window, cx| {
                let pane = this.group.active();
                let tab_index = this.group.active_tab(pane);
                if let Some(tab) = this.group.tab(pane, tab_index) {
                    tab.update(cx, |tab, cx| tab.toggle_sidebar(cx));
                }
            }))
            .child(arranged)
            .children(self.render_palette(window, cx))
            .into_any_element()
    }
}

impl crate::Page for ExplorerPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        <Self as Render>::render(self, window, cx).into_any_element()
    }
}

impl ExplorerPage {
    /// Whether the tab row draws the window's buttons, so the root leaves
    /// out its own title bar.
    pub fn tabs_in_title_bar(&self) -> bool {
        // Asked by the root before this page renders: worked out from the
        // terminal here, not from what the group was told last frame.
        self.group.pane_count() == 1 && !self.group.vertical_tabs() && !self.terminal_beside()
    }

    // The terminal open on a side of the panes, reaching the window's top.
    fn terminal_beside(&self) -> bool {
        self.terminal_open && self.terminal_side.is_column()
    }
}

impl ExplorerPage {
    /// The tab on screen, of the pane in use.
    pub(crate) fn shown_pane(&self) -> Entity<ExplorerPane> {
        self.group.active_pane().clone()
    }
}

#[cfg(test)]
impl ExplorerPage {
    pub(crate) fn pane_count(&self) -> usize {
        self.group.pane_count()
    }

    pub(crate) fn active_index(&self) -> usize {
        self.group.active()
    }

    pub(crate) fn direction(&self) -> SplitDirection {
        self.group.direction()
    }

    pub(crate) fn is_synced(&self) -> bool {
        self.synced_panes
    }

    /// Number of tabs in `pane_index`.
    pub(crate) fn tab_count(&self, pane_index: usize) -> usize {
        self.group.tab_count(pane_index)
    }

    /// Active tab index of `pane_index`.
    pub(crate) fn active_tab(&self, pane_index: usize) -> usize {
        self.group.active_tab(pane_index)
    }

    /// The active tab of `pane_index` (the visible `ExplorerPane`).
    pub(crate) fn pane(&self, index: usize) -> Entity<ExplorerPane> {
        self.group
            .tab(index, self.group.active_tab(index))
            .expect("test requested an out-of-range pane")
    }

    /// The `cwd` of the tab at `(pane_index, tab_index)`.
    pub(crate) fn tab_cwd(&self, pane_index: usize, tab_index: usize, cx: &App) -> Option<String> {
        self.group
            .tab(pane_index, tab_index)
            .map(|tab| tab.read(cx).cwd.clone())
    }

    /// The active tab's `cwd` for `pane_index`.
    pub(crate) fn pane_cwd(&self, index: usize, cx: &App) -> Option<String> {
        self.tab_cwd(index, self.group.active_tab(index), cx)
    }

    /// Test entry points for the tab actions exercised without keybindings.
    /// Sets `[ui] new_tab_mode` for a test, as the config would.
    pub(crate) fn test_set_new_tab_mode(&mut self, mode: NewTabMode) {
        self.ui.new_tab_mode = mode;
    }

    /// Sets `[ui] new_tab_path` for a test, as the config would.
    pub(crate) fn test_set_new_tab_path(&mut self, path: &str) {
        self.ui.new_tab_path = path.to_string();
    }

    /// Presses the tab strip's `+` for a test, through the same callback the
    /// button calls.
    pub(crate) fn test_press_plus(&mut self, pane_index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let callbacks = Self::pane_callbacks();
        (callbacks.on_new_tab)(self, pane_index, window, cx);
    }

    pub(crate) fn test_new_tab(
        &mut self,
        pane_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab_in_pane(pane_index, window, cx);
    }

    pub(crate) fn test_close_tab(
        &mut self,
        pane_index: usize,
        tab_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tab_in_pane(pane_index, tab_index, window, cx);
    }

    pub(crate) fn test_activate_tab(
        &mut self,
        pane_index: usize,
        tab_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_tab(pane_index, tab_index, window, cx);
    }

    pub(crate) fn test_reorder_tab(
        &mut self,
        pane_index: usize,
        from: usize,
        to: usize,
        cx: &mut Context<Self>,
    ) {
        self.reorder_tab(pane_index, from, to, cx);
    }

    /// A tab let go onto this page's tab list, for a test: `from_window` is the
    /// window it was picked up in, so the same page answers for a cross-pane drop.
    pub(crate) fn test_move_tab(
        &mut self,
        dragged: gpui::EntityId,
        from_window: gpui::AnyWindowHandle,
        to_pane: usize,
        to_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_tab(dragged, from_window, to_pane, to_index, window, cx);
    }

    /// Lets go a tab outside the window, as the release that opens a window of
    /// its own does. Point inside the viewport would be a move to another row.
    #[cfg(test)]
    pub(crate) fn test_tear_off(
        &mut self,
        dragged: gpui::EntityId,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::pane_group::test_set_dragged_tab(dragged, window.window_handle());
        let event = gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position,
            modifiers: Default::default(),
            click_count: 1,
        };
        self.tear_off_tab(&event, window, cx);
    }

    /// Number of live per-tab subscriptions; used to assert the subscription map
    /// stays consistent across splits/closes/new tabs.
    pub(crate) fn subscription_count(&self) -> usize {
        self.tab_subscriptions.len()
    }

    /// Whether this page owns the shells of a tab; used to assert a moved tab
    /// carries them to the page that owns it now.
    pub(crate) fn holds_terminal(&self, pane_index: usize, tab_index: usize) -> bool {
        let Some(tab) = self.group.tab(pane_index, tab_index) else {
            return false;
        };
        self.terminals.contains_key(&tab.entity_id())
    }

    /// Puts an empty shell set on a tab without starting a shell: the ownership
    /// of the map is what a test checks with it.
    #[cfg(test)]
    pub(crate) fn test_placeholder_terminal(&mut self, pane_index: usize, tab_index: usize) {
        let tab = self.group.tab(pane_index, tab_index).expect("the tab is there");
        self.terminals
            .entry(tab.entity_id())
            .or_insert_with(|| TerminalSet { terminals: Vec::new(), active: 0 });
    }

    /// Whether this page shows the terminal panel.
    #[cfg(test)]
    pub(crate) fn test_terminal_open(&self) -> bool {
        self.terminal_open
    }

    /// Takes the shell set a tab owns, as the tear-off does before the window
    /// opens. Nothing is left on the page it was taken from.
    #[cfg(test)]
    pub(crate) fn test_take_terminals(&mut self, pane_index: usize, tab_index: usize) -> Option<TerminalSet> {
        let tab = self.group.tab(pane_index, tab_index).expect("the tab is there");
        self.terminals.remove(&tab.entity_id())
    }
}

#[cfg(test)]
mod terminal_directory_tests {
    use super::{home_dir, is_disk_folder_address, terminal_directory};

    // Told by the address: a share that stopped answering is still a folder
    // here, and costs nothing to ask about.
    #[test]
    fn the_terminal_folder_is_told_by_the_address_alone() {
        let dead_share = "\\\\192.0.2.1\\morto";
        for folder in ["C:\\Users", "D:\\", "\\\\192.0.2.1\\morto\\pasta", "\\\\servidor\\share", "\\\\?\\C:\\longo"] {
            assert!(is_disk_folder_address(folder), "{folder} is a folder");
        }
        for place in [
            crate::explorer::places::THIS_PC,
            crate::explorer::recycle_bin::RECYCLE_BIN,
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\\\\?\\usb#vid_1",
            "\\\\servidor",
            "\\\\servidor\\",
            "\\\\.\\PhysicalDrive0",
            "tag:3",
            "",
        ] {
            assert!(!is_disk_folder_address(place), "{place} is no folder");
        }
        let started = std::time::Instant::now();
        assert_eq!(terminal_directory(dead_share), std::path::PathBuf::from(dead_share));
        assert!(started.elapsed() < std::time::Duration::from_millis(50), "the disk was asked");
        assert_eq!(terminal_directory("tag:3"), std::path::PathBuf::from(home_dir()));
    }
}
