//! The sidebar's places, read from the Shell the way Explorer's navigation
//! pane shows them: Quick access (pinned, then frequent), the drives under
//! This PC with their Explorer names, Network and Linux.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, WeakEntity, Window};
use prime_files_core::t;
use prime_files_core::telemetry::LogErr;

use super::ExplorerPane;
use super::thumbnails::Thumbnails;
use super::types::StatusLevel;

/// One sidebar entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The name Explorer shows ("Área de Trabalho", "Disco Local (C:)").
    pub name: String,
    /// The folder on disk, when there is one. Virtual places (Recycle Bin,
    /// Network) have none and open in Explorer.
    pub path: Option<String>,
    /// The Shell's parsing name: the path, or `::{CLSID}` for a virtual
    /// place. What the icon and the context menu are asked for.
    pub parsing_name: String,
    /// Pinned to Quick access, rather than there because it is frequent.
    pub pinned: bool,
}

#[cfg(any(windows,target_os="linux"))]
fn default_shortcuts() -> Vec<Place> {
            let mut quick_access = Vec::new();
            let candidates = [
                ("Desktop", dirs::desktop_dir()), ("Documents", dirs::document_dir()),
                ("Downloads", dirs::download_dir()), ("Pictures", dirs::picture_dir()),
                ("Screenshots", dirs::picture_dir().map(|p| p.join("Screenshots"))),
                ("Videos", dirs::video_dir()),
            ];
            for (name,path) in candidates {
                if let Some(path)=path.filter(|p| p.is_dir() && Some(p) != dirs::home_dir().as_ref()) {
                    let path=path.to_string_lossy().into_owned();
                    if !quick_access.iter().any(|p:&Place|p.path.as_deref()==Some(path.as_str())) {
                        quick_access.push(Place{name:name.into(),path:Some(path.clone()),parsing_name:path,pinned:true});
                    }
                }
            }
    quick_access
}

/// Everything the sidebar lists.
#[derive(Clone, Debug, Default)]
pub struct Places {
    pub quick_access: Vec<Place>,
    /// Files added with Windows' "Add to favorites". The Shell lists them
    /// among the Quick access folders; they get a group of their own
    /// (issue #24).
    pub favorites: Vec<Place>,
    /// This PC itself, for its localized name.
    pub this_pc: Option<Place>,
    pub drives: Vec<Place>,
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) volumes: Vec<super::machine_nav::Volume>,
    /// What This PC holds that is no folder on disk: phones and cameras
    /// plugged in by USB (MTP), media servers. Until 10/11/2026 they were
    /// left out, and a phone plugged in showed nowhere (a report on X).
    /// They open here, read through the Shell (`device.rs`).
    pub devices: Vec<Place>,
    /// Network and Linux, when present.
    pub other: Vec<Place>,
    /// Home, Desktop, Documents, Downloads, Pictures, Music and Videos,
    /// with the names Explorer gives them, for the styles that list them
    /// apart (Finder's Favorites, File Pilot's Places).
    pub user_folders: Vec<Place>,
}

thread_local! {
    // `[sidebar]` as the config last left it; every pane draws by it.
    static LOOK: std::cell::RefCell<prime_files_core::config::SidebarLook> =
        std::cell::RefCell::new(prime_files_core::config::SidebarLook::default());
}

/// The sidebar the config asks for. Whether it changed.
pub(crate) fn set_look(look: prime_files_core::config::SidebarLook) -> bool {
    LOOK.with_borrow_mut(|current| {
        let changed = *current != look;
        *current = look;
        changed
    })
}

/// The sidebar to draw.
pub(crate) fn look() -> prime_files_core::config::SidebarLook {
    LOOK.with_borrow(Clone::clone)
}

/// Reads the places. Slow (the Shell may touch network drives), so it runs
/// on a background thread.
pub fn load() -> Places {
    let mut places = platform::load();
    if let Some(pc) = places.this_pc.as_mut() { pc.name = "This Machine".to_string(); }
    if let Ok(mut known) = IN_QUICK_ACCESS.lock() {
        *known = Some(
            places
                .quick_access
                .iter()
                .chain(&places.favorites)
                .filter(|place| place.pinned)
                .filter_map(|place| place.path.as_deref())
                .map(str::to_lowercase)
                .collect(),
        );
    }
    crate::jump_list::update(
        places
            .quick_access
            .iter()
            .filter(|place| place.pinned)
            .filter_map(|place| Some((place.name.clone(), place.path.clone()?)))
            .collect(),
    );
    places
}

// The paths pinned to Quick access or added to favorites, as of the last
// read of the places, in lowercase.
static IN_QUICK_ACCESS: std::sync::Mutex<Option<HashSet<String>>> = std::sync::Mutex::new(None);

/// Whether `path` is pinned to Quick access or a favorite, as far as the
/// sidebar knows. The Shell's menu for an item says "Unpin" or "Remove from
/// favorites" only when it is built from the item's Quick access entry, not
/// from its folder (`shell_menu`, issues #11 and #26).
pub(crate) fn in_quick_access(path: &str) -> bool {
    IN_QUICK_ACCESS
        .lock()
        .is_ok_and(|known| known.as_ref().is_some_and(|known| known.contains(&path.to_lowercase())))
}

/// The subfolders of `path`, sorted by name, for expanding a tree node.
#[allow(clippy::disallowed_methods)]
pub fn subfolders(path: &str, show_hidden: bool) -> Vec<Place> {
    let Ok(read) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    let mut folders: Vec<Place> = read
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| show_hidden || !platform::is_hidden(&entry.path()))
        .map(|entry| {
            let path = entry.path().to_string_lossy().into_owned();
            Place {
                name: entry.file_name().to_string_lossy().into_owned(),
                path: Some(path.clone()),
                parsing_name: path,
                pinned: false,
            }
        })
        .collect();
    folders.sort_by_key(|place| place.name.to_lowercase());
    folders
}

/// The computers network discovery finds, as the Network folder lists them.
/// Slow (discovery may take seconds), so it runs off the UI thread.
pub fn network_children() -> Vec<Place> {
    platform::network_children()
}

/// Opens a place that has no folder on disk (Recycle Bin, Network) in
/// Explorer, the only program that can show it.
pub fn open_in_explorer(parsing_name: &str) {
    let target = if parsing_name.starts_with("::") {
        format!("shell:{parsing_name}")
    } else {
        parsing_name.to_string()
    };
    crate::reveal::leave_next_explorer_window();
    if let Err(error) = std::process::Command::new("explorer.exe").arg(target).spawn() {
        tracing::warn!("could not open {parsing_name} in Explorer: {error}");
    }
}

/// The tree node that holds the drives, and the address a pane shows it at.
pub const THIS_PC: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";

/// What This PC is called when the Shell's own name has not been read yet.
pub const THIS_PC_NAME: &str = "This Machine";

/// Whether `address` is something inside This PC that is no folder on disk:
/// a phone, a camera, a media server. Its address is the Shell's parsing
/// name, This PC's CLSID and then the device's own (`\\?\usb#vid_…`).
pub fn is_device(address: &str) -> bool {
    address
        .get(..THIS_PC.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(THIS_PC))
        && address[THIS_PC.len()..].starts_with('\\')
        && address.len() > THIS_PC.len() + 1
}

/// This PC's contents for the listing: its drives and folders, and its
/// devices (phones), whose rows carry the Shell's parsing name for a path
/// (`device.rs`). Each opens here. Slow like `load` (the
/// Shell may touch network drives); called from the listing thread.
pub fn this_pc_entries() -> Vec<prime_files_services::fs::listing::FileEntryDto> {
    platform::this_pc()
        .into_iter()
        .filter_map(|place| {
            let path = match place.path {
                Some(path) => path,
                None if is_device(&place.parsing_name) => place.parsing_name,
                None => return None,
            };
            Some(prime_files_services::fs::listing::FileEntryDto {
                name: place.name,
                path,
                kind: "dir".to_string(),
                size: 0,
                modified: 0,
                created: 0,
                attributes: 0,
            })
        })
        .collect()
}

// How long a read of Quick access is shown before the next render reads it
// again: pinning in Explorer, or a folder becoming frequent, shows up without
// a restart, and the Shell is not asked on every frame.
const REFRESH_AFTER: Duration = Duration::from_secs(15);
/// How long a click on a place waits for the disk before saying so.
const SLOW_ANSWER: Duration = Duration::from_millis(400);

/// What the sidebar shows and which tree nodes are open.
pub struct SidebarState {
    pub places: Option<Places>,
    loading: bool,
    loaded_at: Option<Instant>,
    /// Open tree nodes, by parsing name. This PC starts open, as in Explorer.
    pub expanded: HashSet<String>,
    /// Subfolders read for open nodes, by path.
    pub children: HashMap<String, Vec<Place>>,
    /// The folder the tree was last opened down to, with `follow_folder`.
    followed: Option<String>,
    /// Paths whose subfolders are being read, so a render does not ask twice.
    reading: HashSet<String>,
    /// The sidebar's icons. Its own cache: the listing's is emptied on every
    /// change of folder, and these stay the same.
    pub icons: Thumbnails,
    /// A field open in the sidebar: a network address being added, or a
    /// tag being named.
    pub input: Option<SidebarInput>,
}

/// What a field open in the sidebar is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarInputPurpose {
    /// A network address to add to the places (`\\nas\edicao`, `smb://…`).
    NetworkPlace,
    /// A new name for tag `id`.
    RenameTag(u32),
    /// A name for the bookmark at `index` of group `group`.
    RenameBookmark { group: u32, index: usize },
    /// A new name for bookmark group `id`.
    RenameBookmarkGroup(u32),
}

/// A field open in the sidebar.
pub struct SidebarInput {
    pub purpose: SidebarInputPurpose,
    pub input: gpui::Entity<gpui_component::input::InputState>,
    // Drives Enter and Blur while the field is open; dropped with it.
    _subscription: gpui::Subscription,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            places: None,
            loading: false,
            loaded_at: None,
            expanded: HashSet::from([THIS_PC.to_string()]),
            children: HashMap::new(),
            followed: None,
            reading: HashSet::new(),
            icons: Thumbnails::default(),
            input: None,
        }
    }
}

impl SidebarState {
    /// Puts `places` in as if just read from the Shell, so a test draws the
    /// sidebar from them and not from this machine's.
    #[cfg(test)]
    pub(crate) fn set_places_for_test(&mut self, places: Places) {
        self.places = Some(places);
        self.loaded_at = Some(Instant::now());
    }

    #[cfg(test)]
    pub(crate) fn followed(&self) -> Option<&str> {
        self.followed.as_deref()
    }
}

impl ExplorerPane {
    /// Reads the places when they were never read or are stale.
    pub(crate) fn ensure_places(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.sidebar;
        let fresh = state.loaded_at.is_some_and(|at| at.elapsed() < REFRESH_AFTER);
        if state.loading || fresh {
            return;
        }
        state.loading = true;
        let read = cx.background_spawn(async move { load() });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let places = read.await;
            this.update(cx, |pane, cx| {
                #[cfg(target_os="linux")]
                let volumes_changed=pane.sidebar.places.as_ref().is_some_and(|old|old.drives!=places.drives);
                pane.sidebar.places = Some(places);
                pane.sidebar.loading = false;
                pane.sidebar.loaded_at = Some(Instant::now());
                #[cfg(target_os="linux")]
                if volumes_changed && pane.cwd.eq_ignore_ascii_case(THIS_PC){pane.reload(cx);}
                cx.notify();
                #[cfg(target_os="linux")]
                cx.spawn(async move |this:WeakEntity<Self>,cx| {
                    cx.background_executor().timer(REFRESH_AFTER).await;
                    this.update(cx,|pane,cx|{if pane.sidebar_visible{pane.refresh_places();cx.notify();}}).log_err();
                }).detach();
            })
            .log_err();
        })
        .detach();
    }

    /// Reads the places again on the next render, after something that may
    /// have changed them (unpinning from the context menu).
    pub(crate) fn refresh_places(&mut self) {
        self.sidebar.loaded_at = None;
    }

    /// [`refresh_places`](Self::refresh_places) after a Shell command, and
    /// again a moment later. Pinning and "Add to favorites" return before
    /// the Shell has updated Quick access (about 100 ms here): the read made
    /// at once found the old list, and the item showed up only on the next
    /// timed read, 15 s later (issue #25).
    pub(crate) fn refresh_places_after_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_places();
        cx.spawn_in(window, async move |this: WeakEntity<Self>, cx| {
            for wait in [400, 1500] {
                cx.background_executor().timer(Duration::from_millis(wait)).await;
                if this
                    .update(cx, |pane, cx| {
                        pane.refresh_places();
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }

    #[cfg(any(target_os="linux", windows))]
    pub(crate) fn unmount_volume(&mut self, volume:super::machine_nav::Volume, cx:&mut Context<Self>) {
        // Any current copy must settle first, even if the kernel would allow unmounting an idle destination.
        if super::super::prime_drop::transfer_busy(cx) || prime_files_services::fs::ops::transfers::any_active() {
            self.set_status(StatusLevel::Warning,"Wait for current transfers before ejecting.");
            cx.notify();return;
        }
        if super::same_path(&self.cwd,&volume.mount) || std::path::Path::new(&self.cwd).starts_with(&volume.mount) {
            self.set_status(StatusLevel::Warning,"Open a different location before ejecting this volume.");
            cx.notify();return;
        }
        let name=volume.name.clone();
        let task=cx.background_spawn(async move {super::machine_nav::unmount(&volume)});
        cx.spawn(async move|this:WeakEntity<Self>,cx| {
            let result=task.await;
            this.update(cx,|pane,cx| {
                match result {Ok(())=>pane.set_status(StatusLevel::Info,format!("{name} unmounted")),
                    Err(e)=>pane.set_status(StatusLevel::Error,format!("Could not unmount {name}: {e}"))}
                pane.refresh_places();cx.notify();
            }).log_err();
        }).detach();
    }

    /// Opens or closes a tree node, reading its subfolders the first time.
    pub(crate) fn toggle_place(&mut self, place: &Place, cx: &mut Context<Self>) {
        let key = place.parsing_name.clone();
        if !self.sidebar.expanded.insert(key.clone()) {
            self.sidebar.expanded.remove(&key);
            cx.notify();
            return;
        }
        cx.notify();
        if let Some(path) = place.path.clone() {
            self.read_subfolders(path, cx);
        }
    }

    // Reads the subfolders of `path` for the tree, off the UI thread.
    fn read_subfolders(&mut self, path: String, cx: &mut Context<Self>) {
        if !self.sidebar.reading.insert(path.clone()) {
            return;
        }
        let show_hidden = self.show_hidden;
        let read = cx.background_spawn({
            let path = path.clone();
            async move { subfolders(&path, show_hidden) }
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let folders = read.await;
            this.update(cx, |pane, cx| {
                pane.sidebar.reading.remove(&path);
                pane.sidebar.children.insert(path, folders);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Opens the tree down to the folder on screen, as Explorer's "Expand to
    /// open folder": This PC, the drive, then each folder on the way. A
    /// level not read yet is read, and the walk goes on when it arrives (the
    /// read notifies, and the next render calls this again). The names on
    /// the way are matched without case, so `d:\projetos` finds the tree's
    /// `D:\Projetos`.
    pub(crate) fn follow_current_folder(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.followed.as_deref() == Some(self.cwd.as_str()) {
            return;
        }
        let Some(drives) = self.sidebar.places.as_ref().map(|places| places.drives.clone()) else {
            return;
        };
        let cwd = self.cwd.clone();
        let Some(drive) = drives.iter().find(|drive| {
            drive
                .path
                .as_deref()
                .is_some_and(|root| cwd.get(..root.len()).is_some_and(|start| start.eq_ignore_ascii_case(root)))
        }) else {
            self.sidebar.followed = Some(cwd);
            return;
        };
        let Some(root) = drive.path.clone() else {
            return;
        };
        self.sidebar.expanded.insert(THIS_PC.to_string());
        let mut parent = drive.clone();
        let rest: Vec<String> = cwd
            .get(root.len()..)
            .unwrap_or_default()
            .split(['\\', '/'])
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect();
        // Every folder above the one on screen opens; that one shows,
        // selected, but stays closed, as in Explorer.
        for part in rest {
            self.sidebar.expanded.insert(parent.parsing_name.clone());
            let Some(path) = parent.path.clone() else {
                break;
            };
            let Some(children) = self.sidebar.children.get(&path) else {
                self.read_subfolders(path, cx);
                return;
            };
            match children.iter().find(|child| child.name.eq_ignore_ascii_case(&part)) {
                Some(child) => parent = child.clone(),
                None => break,
            }
        }
        self.sidebar.followed = Some(cwd);
    }

    /// Goes to a place: its folder here, This PC here as a list of its
    /// drives and folders, or Explorer for another virtual one.
    pub(crate) fn open_place(&mut self, place: &Place, window: &mut Window, cx: &mut Context<Self>) {
        match &place.path {
            // A favorite is a file: it opens in its program, as a click on it
            // in the Explorer's Home does. Entering it as a folder left an
            // empty listing with an error. Which one it is, the disk says,
            // off the UI thread: on a share that stopped answering the
            // question takes 21 s, and until 11/11/2026 the window froze for
            // it (`docs/PERFORMANCE.md`, pass 13).
            Some(path) => {
                let path = path.clone();
                let is_file = super::ask_disk::ask(cx, {
                    let path = path.clone();
                    move || std::path::Path::new(&path).is_file()
                });
                // A question that does not come back at once says so on
                // screen: until 13/11/2026 a click on a dead share showed
                // nothing at all for the 21 s.
                let answered = std::rc::Rc::new(std::cell::Cell::new(false));
                cx.spawn({
                    let answered = answered.clone();
                    async move |this: WeakEntity<Self>, cx| {
                        cx.background_executor().timer(SLOW_ANSWER).await;
                        if !answered.get() {
                            this.update(cx, |page, cx| {
                                page.set_status(StatusLevel::Info, t!("Abrindo…").to_string());
                                cx.notify();
                            })
                            .ok();
                        }
                    }
                })
                .detach();
                cx.spawn_in(window, async move |this: WeakEntity<Self>, cx| {
                    // Unknown (too many questions stuck): opened as a
                    // folder, whose read says what is wrong.
                    let is_file = is_file.await.unwrap_or(false);
                    answered.set(true);
                    this.update_in(cx, |page, window, cx| {
                        if is_file {
                            page.clear_status();
                            page.open_with_default_app(&path);
                            cx.notify();
                        } else {
                            page.change_dir(path, window, cx);
                        }
                    })
                    .log_err();
                })
                .detach();
            }
            None if place.parsing_name.eq_ignore_ascii_case(THIS_PC) => {
                self.change_dir(THIS_PC.to_string(), window, cx)
            }
            // Network opens here too: its computers, mapped drives and the
            // places added by hand (`network.rs`). Until 05/11/2026 it opened
            // Explorer, and shares were out of reach.
            None if place.parsing_name.eq_ignore_ascii_case(super::network::NETWORK) => {
                self.change_dir(super::network::NETWORK.to_string(), window, cx)
            }
            // The Recycle Bin opens here too (issue #4).
            None if super::recycle_bin::is_recycle_bin(&place.parsing_name) => {
                self.change_dir(super::recycle_bin::RECYCLE_BIN.to_string(), window, cx)
            }
            // A server or a share found on the network, or a phone.
            None if super::network::is_unc(&place.parsing_name) || is_device(&place.parsing_name) => {
                self.change_dir(place.parsing_name.clone(), window, cx)
            }
            None => open_in_explorer(&place.parsing_name),
        }
    }

    /// The address a place opens at in Prime Files (its folder, This PC,
    /// Network, a share, the Recycle Bin), for the middle click that opens it
    /// in a new tab (issue #14). `None` for one only the Explorer opens.
    ///
    /// Never touches the disk: the sidebar asks this of every row on every
    /// frame. Until 11/11/2026 it asked `is_file()` here, and a place on a
    /// share that stopped answering held each frame for the 21 s of the SMB
    /// timeout (a sleeping disk, the seconds of its spin-up): clicks in the
    /// file list waited, while Settings, with no sidebar, stayed smooth.
    /// Whether a path is a favorite file is the click's question
    /// (`open_place_in_new_tab`), asked off the UI thread.
    pub(crate) fn place_address(place: &Place) -> Option<String> {
        if let Some(path) = &place.path {
            return Some(path.clone());
        }
        let name = place.parsing_name.as_str();
        (name.eq_ignore_ascii_case(THIS_PC)
            || name.eq_ignore_ascii_case(super::network::NETWORK)
            || super::network::is_unc(name)
            || is_device(name)
            || super::recycle_bin::is_recycle_bin(name))
        .then(|| if super::recycle_bin::is_recycle_bin(name) { super::recycle_bin::RECYCLE_BIN.to_string() } else { name.to_string() })
    }

    /// The middle click on a place: its address in a new tab. A favorite is
    /// a file and has no tab to open; finding that out reads the disk, which
    /// may not answer for seconds, so it is read in the background.
    pub(crate) fn open_place_in_new_tab(&mut self, place: &Place, cx: &mut Context<Self>) {
        let Some(address) = Self::place_address(place) else {
            return;
        };
        if place.path.is_none() {
            self.open_path_in_new_tab(&address, true, true, cx);
            return;
        }
        let is_file = super::ask_disk::ask(cx, {
            let path = address.clone();
            move || std::path::Path::new(&path).is_file()
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            if is_file.await.unwrap_or(false) {
                return;
            }
            this.update(cx, |page, cx| page.open_path_in_new_tab(&address, true, true, cx))
                .log_err();
        })
        .detach();
    }

    /// Opens a field in the sidebar for `purpose`, holding `text` selected.
    pub(crate) fn begin_sidebar_input(
        &mut self,
        purpose: SidebarInputPurpose,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui::EntityInputHandler as _;
        use gpui_component::input::{InputEvent, InputState};
        let input = cx.new(|cx| {
            let state = InputState::new(window, cx);
            match purpose {
                SidebarInputPurpose::NetworkPlace => state.placeholder(prime_files_core::t!("\\\\servidor\\pasta ou smb://servidor/pasta")),
                SidebarInputPurpose::RenameTag(_)
                | SidebarInputPurpose::RenameBookmark { .. }
                | SidebarInputPurpose::RenameBookmarkGroup(_) => state,
            }
        });
        input.update(cx, |state, cx| {
            let length = text.encode_utf16().count();
            state.replace_and_mark_text_in_range(Some(0..0), &text, Some(0..length), window, cx);
            state.unmark_text(window, cx);
            state.focus(window, cx);
        });
        let subscription = cx.subscribe_in(&input, window, |this, _input, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => this.commit_sidebar_input(window, cx),
            InputEvent::Blur => this.cancel_sidebar_input(window, cx),
            _ => {}
        });
        self.sidebar.input = Some(SidebarInput { purpose, input, _subscription: subscription });
        cx.notify();
    }

    pub(crate) fn cancel_sidebar_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar.input.take().is_some() {
            cx.focus_self(window);
            cx.notify();
        }
    }

    // Enter in the sidebar's field: adds the network place and opens it, or
    // renames the tag.
    fn commit_sidebar_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.sidebar.input.take() else {
            return;
        };
        let text = field.input.read(cx).value().to_string();
        cx.focus_self(window);
        match field.purpose {
            SidebarInputPurpose::NetworkPlace => {
                if text.trim().is_empty() {
                    cx.notify();
                    return;
                }
                match super::network::NetworkPlaces::add(&text, cx) {
                    Some(address) => self.change_dir(address, window, cx),
                    None => {
                        self.set_status(
                            super::types::StatusLevel::Error,
                            prime_files_core::tf!("Não é um endereço de rede: {address}", address = text.trim()),
                        );
                    }
                }
            }
            SidebarInputPurpose::RenameTag(id) => super::tags::Tags::rename(id, text, cx),
            SidebarInputPurpose::RenameBookmark { group, index } => {
                super::bookmarks::Bookmarks::set_alias(group, index, text, cx)
            }
            SidebarInputPurpose::RenameBookmarkGroup(id) => super::bookmarks::Bookmarks::rename_group(id, text, cx),
        }
        cx.notify();
    }

    /// The name of where the pane is, when the address is not a folder's
    /// path: This PC's localized name, Network's, a server's or a tag's.
    pub(crate) fn location_name(&self, cx: &gpui::App) -> Option<String> {
        if self.cwd.eq_ignore_ascii_case(super::network::NETWORK) {
            let shell_name = self
                .sidebar
                .places
                .as_ref()
                .and_then(|places| places.other.iter().find(|place| place.parsing_name.eq_ignore_ascii_case(super::network::NETWORK)))
                .map(|place| place.name.clone());
            return Some(shell_name.unwrap_or_else(|| prime_files_core::i18n::tr(super::network::NETWORK_NAME).to_string()));
        }
        if super::network::is_server(&self.cwd) {
            return super::network::server_of(&self.cwd).map(str::to_string);
        }
        if let Some(id) = super::tags::tag_of_location(&self.cwd) {
            return Some(super::tags::Tags::get(id, cx).map(|tag| tag.name).unwrap_or_else(|| self.cwd.clone()));
        }
        if super::recycle_bin::is_recycle_bin(&self.cwd) {
            let shell_name = self
                .sidebar
                .places
                .as_ref()
                .and_then(|places| places.other.iter().find(|place| super::recycle_bin::is_recycle_bin(&place.parsing_name)))
                .map(|place| place.name.clone());
            return Some(shell_name.unwrap_or_else(|| prime_files_core::i18n::tr(super::recycle_bin::RECYCLE_BIN_NAME).to_string()));
        }
        if is_device(&self.cwd) {
            return Some(super::device::name(&self.cwd).unwrap_or_else(|| prime_files_core::t!("Aparelho").to_string()));
        }
        if !self.cwd.eq_ignore_ascii_case(THIS_PC) {
            return None;
        }
        let shell_name = self.sidebar.places.as_ref().and_then(|places| places.this_pc.as_ref()).map(|place| place.name.clone());
        Some(shell_name.unwrap_or_else(|| prime_files_core::i18n::tr(THIS_PC_NAME).to_string()))
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    //! Shell enumeration has no safe binding.

    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, GetFileAttributesW};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
    use windows::Win32::UI::Shell::PropertiesSystem::PSGetPropertyKeyFromName;
    use windows::Win32::UI::Shell::{
        BHID_EnumItems, IEnumShellItems, IShellItem, IShellItem2, SHCreateItemFromParsingName,
        SIGDN, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY,
    };
    use windows::core::{HSTRING, Interface, w};

    use super::{Place, Places};

    const QUICK_ACCESS: &str = "shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}";
    use super::THIS_PC;
    const NETWORK: &str = "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}";
    const LINUX: &str = "::{B2B4A4D1-2754-4140-A2EB-9A76D9D7CDC6}";

    pub fn load() -> Places {
        if let Err(error) = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok() {
            tracing::debug!("CoInitializeEx: {error}");
        }
        // A pinned file is a favorite: Quick access itself pins only folders.
        let (favorites, _shell_quick_access): (Vec<Place>, Vec<Place>) = children(QUICK_ACCESS)
            .into_iter()
            .filter_map(|item| place(&item))
            .partition(|place| {
                place.pinned && place.path.as_deref().is_some_and(|path| std::path::Path::new(path).is_file())
            });
        // This PC also lists the user folders and portable devices; the
        // drives are the ones whose path is a root, the devices the ones
        // with no path at all.
        let in_this_pc: Vec<Place> = children(THIS_PC).into_iter().filter_map(|item| place(&item)).collect();
        let devices = in_this_pc
            .iter()
            .filter(|place| place.path.is_none() && super::is_device(&place.parsing_name))
            .cloned()
            .collect();
        let mut drives: Vec<Place> = in_this_pc
            .into_iter()
            .filter(|place| place.path.as_deref().is_some_and(|path| path.ends_with(":\\")))
            .collect();
        if let Ok(system_drive) = std::env::var("SystemDrive") {
            drives.sort_by_key(|place| !place.path.as_deref().is_some_and(|p| p.trim_end_matches('\\').eq_ignore_ascii_case(&system_drive)));
        }
        let mut other = Vec::new();
        if let Some(network) = item(NETWORK).and_then(|item| place(&item)) {
            other.push(network);
        }
        // The navigation pane's Linux node, present only with WSL installed.
        if let Some(linux) = item(LINUX).and_then(|item| place(&item)) {
            other.push(linux);
        }
        let volumes = super::super::machine_nav::windows_volumes(&drives);
        let quick_access = super::default_shortcuts();
        Places {
            quick_access,
            favorites,
            this_pc: item(THIS_PC).and_then(|item| place(&item)),
            drives,
            volumes,
            devices,
            other,
            user_folders: user_folders(),
        }
    }

    fn user_folders() -> Vec<Place> {
        use windows::Win32::UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
            FOLDERID_Profile, FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderItem,
        };
        [
            FOLDERID_Profile,
            FOLDERID_Desktop,
            FOLDERID_Documents,
            FOLDERID_Downloads,
            FOLDERID_Pictures,
            FOLDERID_Music,
            FOLDERID_Videos,
        ]
        .iter()
        .filter_map(|id| unsafe { SHGetKnownFolderItem::<IShellItem>(id, KF_FLAG_DEFAULT, None) }.ok())
        .filter_map(|item| place(&item))
        .map(|place| Place { pinned: false, ..place })
        .collect()
    }

    pub fn this_pc() -> Vec<Place> {
        if let Err(error) = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok() {
            tracing::debug!("CoInitializeEx: {error}");
        }
        children(THIS_PC).into_iter().filter_map(|item| place(&item)).collect()
    }

    pub fn network_children() -> Vec<Place> {
        if let Err(error) = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok() {
            tracing::debug!("CoInitializeEx: {error}");
        }
        children(NETWORK).into_iter().filter_map(|item| place(&item)).collect()
    }

    fn item(parsing_name: &str) -> Option<IShellItem> {
        unsafe { SHCreateItemFromParsingName(&HSTRING::from(parsing_name), None) }.ok()
    }

    fn children(parsing_name: &str) -> Vec<IShellItem> {
        let Some(folder) = item(parsing_name) else {
            return Vec::new();
        };
        let Ok(enumerator) =
            (unsafe { folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) })
        else {
            return Vec::new();
        };
        let mut items = Vec::new();
        loop {
            let mut batch = [None];
            let mut fetched = 0;
            if unsafe { enumerator.Next(&mut batch, Some(&mut fetched)) }.is_err() || fetched == 0 {
                break;
            }
            items.extend(batch.into_iter().flatten());
        }
        items
    }

    fn place(item: &IShellItem) -> Option<Place> {
        Some(Place {
            name: display_name(item, SIGDN_NORMALDISPLAY)?,
            path: display_name(item, SIGDN_FILESYSPATH),
            parsing_name: display_name(item, SIGDN_DESKTOPABSOLUTEPARSING)?,
            pinned: is_pinned(item),
        })
    }

    fn display_name(item: &IShellItem, kind: SIGDN) -> Option<String> {
        let name = unsafe { item.GetDisplayName(kind) }.ok()?;
        let text = unsafe { name.to_string() }.ok();
        unsafe { CoTaskMemFree(Some(name.0 as *const _)) };
        text.filter(|text| !text.is_empty())
    }

    // Quick access marks pinned folders with this property; frequent ones
    // lack it or have it false.
    fn is_pinned(item: &IShellItem) -> bool {
        let Ok(item) = item.cast::<IShellItem2>() else {
            return false;
        };
        let mut key = Default::default();
        if unsafe { PSGetPropertyKeyFromName(w!("System.Home.IsPinned"), &mut key) }.is_err() {
            return false;
        }
        unsafe { item.GetBool(&key) }.is_ok_and(|pinned| pinned.as_bool())
    }

    pub fn is_hidden(path: &std::path::Path) -> bool {
        let attributes = unsafe { GetFileAttributesW(&HSTRING::from(path.as_os_str())) };
        attributes != u32::MAX && attributes & FILE_ATTRIBUTE_HIDDEN.0 != 0
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{Place, Places};

    pub fn load() -> Places {
        #[cfg(target_os="linux")]
        {
            let volumes = super::super::machine_nav::volumes();
            let drives = volumes.iter().map(|v| Place{name:v.name.clone(), path:Some(v.mount.clone()), parsing_name:v.mount.clone(), pinned:false}).collect();
            let quick_access = super::default_shortcuts();
            return Places{user_folders:quick_access.clone(),quick_access,drives,volumes,..Default::default()};
        }
        #[cfg(not(target_os="linux"))]
        Places::default()
    }

    pub fn this_pc() -> Vec<Place> {
        load().drives
    }

    pub fn network_children() -> Vec<Place> {
        Vec::new()
    }

    pub fn is_hidden(path: &std::path::Path) -> bool {
        path.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with('.'))
    }
}

#[cfg(test)]
mod tests {
    use super::{THIS_PC, is_device};

    // A phone over USB is named by This PC's CLSID and its device path; This
    // PC itself and the things that are folders are no devices.
    #[test]
    fn a_phone_in_this_pc_is_a_device() {
        let phone = format!(r"{THIS_PC}\\?\usb#vid_04e8&pid_6860#r58m#{{6ac27878-a6fa-4155-ba85-f98f491d4f33}}");
        assert!(is_device(&phone));
        assert!(is_device(&phone.to_lowercase()));
        assert!(!is_device(THIS_PC));
        assert!(!is_device(&format!(r"{THIS_PC}\")));
        assert!(!is_device(r"C:\Users"));
        assert!(!is_device(r"\\nas\edicao"));
        assert!(!is_device("::{645FF040-5081-101B-9F08-00AA002F954E}"));
    }

    // Reads the real machine's places; run by hand with `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn print_places() {
        let places = super::load();
        for place in places.quick_access.iter().chain(&places.drives).chain(&places.other) {
            println!("{place:?}");
        }
    }
}

#[cfg(test)]
mod open_place_tests {
    use gpui::{AppContext as _, TestAppContext, WindowHandle};
    use gpui_component::input::InputState;
    use gpui_component::resizable::ResizableState;
    use prime_files_services::fs::trash::Ledger as TrashLedger;

    use super::super::navigation::OPENED_WITH_DEFAULT_APP;
    use super::{ExplorerPane, Place};

    fn pane(cx: &mut TestAppContext) -> WindowHandle<ExplorerPane> {
        cx.update(gpui_component::init);
        cx.add_window(|window, cx| {
            let resizable = cx.new(|_| ResizableState::default());
            let search_input = cx.new(|cx| InputState::new(window, cx));
            ExplorerPane::new(resizable, search_input, None, TrashLedger::KeptByOs, cx.focus_handle())
        })
    }

    fn place(path: &std::path::Path) -> Place {
        let path = path.to_string_lossy().into_owned();
        Place { name: "lugar".into(), path: Some(path.clone()), parsing_name: path, pinned: true }
    }

    // Whether a place is a favorite file or a folder is the disk's to say,
    // and a share that stopped answering takes 21 s: the click returns at
    // once, and the file opens in its program, the folder here, after.
    #[gpui::test]
    async fn a_click_on_a_place_asks_the_disk_off_the_ui_thread(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("favorito.txt");
        std::fs::write(&file, "x").unwrap();
        let window = pane(cx);
        OPENED_WITH_DEFAULT_APP.with(|opened| opened.borrow_mut().clear());

        let opened_during_the_click = window
            .update(cx, |pane, window, cx| {
                pane.open_place(&place(&file), window, cx);
                OPENED_WITH_DEFAULT_APP.with(|opened| opened.borrow().len())
            })
            .unwrap();
        assert_eq!(opened_during_the_click, 0, "the disk was asked during the click");
        cx.run_until_parked();
        let opened = OPENED_WITH_DEFAULT_APP.with(|opened| opened.borrow().clone());
        assert_eq!(opened, vec![file.to_string_lossy().into_owned()]);

        window.update(cx, |pane, window, cx| pane.open_place(&place(dir.path()), window, cx)).unwrap();
        cx.run_until_parked();
        let cwd = window.read_with(cx, |pane, _| pane.cwd.clone()).unwrap();
        assert_eq!(cwd, dir.path().to_string_lossy());
    }
}
