use prime_files_core::{t, tf};
use std::sync::Mutex;

use gpui::{AppContext as _, AsyncWindowContext, Context, Pixels, Point, WeakEntity, Window};
use prime_files_core::config::{self, ThemeMode};
use prime_files_core::telemetry::LogErr;

use crate::explorer::commands::{OpenIn, interned, keys_of};
use prime_files_core::shortcuts::Action;
use super::ExplorerPane;
use super::grouping::GroupBy;
use super::types::{SortKey, StatusLevel, ViewMode};
use crate::shell_menu::{self, Choice, Entry, MenuItem, Request, Session, Target};

// Prime Files's own menu entries. The values are the menu ids, so they stay below
// the range the Shell's entries are numbered from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
enum Command {
    ViewList = 1,
    ViewGrid,
    ViewTree,
    ViewCompact,
    ToggleHidden,
    PrimeDrop,
    ThemeGlass,
    ThemeDark,
    ThemeLight,
    ThemeSystem,
    SortName,
    SortType,
    SortSize,
    SortModified,
    SortAscending,
    SortDescending,
    Refresh,
    Paste,
    NewFolder,
    GroupNone,
    GroupKind,
    GroupModified,
    GroupSize,
    FitColumn,
    FitAllColumns,
    ColumnName,
    ColumnType,
    ColumnSize,
    ColumnModified,
    Cut,
    Copy,
    Rename,
    Delete,
    MoreOptions,
    OpenCommandPrompt,
    OpenPowerShell,
    OpenWindowsTerminal,
    OpenFileExplorer,
    NewTag,
    RenameTag,
    DeleteTag,
    RemoveNetworkPlace,
    CopyPath,
    OpenInNewTab,
    Properties,
    Customize,
    UndoTrash,
    RestoreFromBin,
    PurgeFromBin,
    EmptyBin,
    RemoveFromTag,
    Redo,
    RemoveBookmark,
    MoveUp,
    MoveDown,
    NewBookmarkGroup,
    DeleteBookmarkGroup,
    ForgetRecent,
    ClearRecent,
    HideSection,
    NewGroupWithPlace,
    ConvertWithFilee,
    SortCreated,
    AnalyzeStorage,
    AnalyzeStorageHere,
    ColumnCreated,
    PasteResumable,
    ResumeCopy,
    ToggleExtensions,
    TogglePreview,
    OpenTerminalHere,
    ExtractHere,
    ExtractNamed,
    CompressZip,
}

impl Command {
    const ALL: [Command; 74] = [
        Command::ViewList,
        Command::ViewGrid,
        Command::ViewTree,
        Command::ViewCompact,
        Command::ToggleHidden,
        Command::PrimeDrop,
        Command::ThemeGlass,
        Command::ThemeDark,
        Command::ThemeLight,
        Command::ThemeSystem,
        Command::SortName,
        Command::SortType,
        Command::SortSize,
        Command::SortModified,
        Command::SortAscending,
        Command::SortDescending,
        Command::Refresh,
        Command::Paste,
        Command::NewFolder,
        Command::GroupNone,
        Command::GroupKind,
        Command::GroupModified,
        Command::GroupSize,
        Command::FitColumn,
        Command::FitAllColumns,
        Command::ColumnName,
        Command::ColumnType,
        Command::ColumnSize,
        Command::ColumnModified,
        Command::Cut,
        Command::Copy,
        Command::Rename,
        Command::Delete,
        Command::MoreOptions,
        Command::OpenCommandPrompt,
        Command::OpenPowerShell,
        Command::OpenWindowsTerminal,
        Command::OpenFileExplorer,
        Command::NewTag,
        Command::RenameTag,
        Command::DeleteTag,
        Command::RemoveNetworkPlace,
        Command::CopyPath,
        Command::OpenInNewTab,
        Command::Properties,
        Command::Customize,
        Command::UndoTrash,
        Command::Redo,
        Command::RestoreFromBin,
        Command::PurgeFromBin,
        Command::EmptyBin,
        Command::RemoveFromTag,
        Command::RemoveBookmark,
        Command::MoveUp,
        Command::MoveDown,
        Command::NewBookmarkGroup,
        Command::DeleteBookmarkGroup,
        Command::ForgetRecent,
        Command::ClearRecent,
        Command::HideSection,
        Command::NewGroupWithPlace,
        Command::ConvertWithFilee,
        Command::SortCreated,
        Command::AnalyzeStorage,
        Command::AnalyzeStorageHere,
        Command::ColumnCreated,
        Command::PasteResumable,
        Command::ResumeCopy,
        Command::ToggleExtensions,
        Command::TogglePreview,
        Command::OpenTerminalHere,
        Command::ExtractHere,
        Command::ExtractNamed,
        Command::CompressZip,
    ];

    fn from_id(id: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|command| *command as u32 == id)
    }
}

// The theme mode the config asks for, as last applied by the root view. The
// pane only needs it to tick the right entry, and `system` cannot be told
// apart from the palette it resolved to.
static THEME_MODE: Mutex<ThemeMode> = Mutex::new(ThemeMode::Dark);

/// Records the configured theme mode, for the menu's Theme entries.
pub(crate) fn note_theme_mode(mode: ThemeMode) {
    if let Ok(mut current) = THEME_MODE.lock() {
        *current = mode;
    }
}

fn theme_mode() -> ThemeMode {
    THEME_MODE.lock().map_or(ThemeMode::Dark, |mode| *mode)
}

// The file menu as `[menu]` arranges it, as last applied by the root view.
static MENU: Mutex<Option<config::Menu>> = Mutex::new(None);

/// Records how the file menu is arranged.
pub(crate) fn note_menu(menu: &config::Menu) {
    if let Ok(mut current) = MENU.lock() {
        *current = Some(menu.clone());
    }
}

fn menu_config() -> config::Menu {
    MENU.lock().ok().and_then(|menu| menu.clone()).unwrap_or_default()
}

/// The label and icon of an id `[menu]` may hold, for the menu and for the
/// settings page that arranges it. `None` for an id this build does not know.
pub(crate) fn menu_entry_info(id: &str) -> Option<(&'static str, &'static str)> {
    Some(match id {
        "cut" => (t!("Recortar"), "icons/scissors.svg"),
        "copy" => (t!("Copiar"), "icons/copy.svg"),
        "copy_path" => (t!("Copiar como caminho"), "icons/link.svg"),
        "rename" => (t!("Renomear"), "icons/pencil.svg"),
        "delete" => (t!("Excluir"), "icons/trash-2.svg"),
        "new_tab" => (t!("Abrir em nova aba"), "icons/plus.svg"),
        "properties" => (t!("Propriedades"), "icons/info.svg"),
        "tags" => (t!("Tags"), "icons/tag.svg"),
        "windows" => (t!("Itens do Windows"), "icons/app-window.svg"),
        "filee" => (t!("Converter com Filee"), "icons/refresh-cw.svg"),
        "storage" => (t!("Analisar espaço"), "icons/database.svg"),
        "more_options" => (t!("Mostrar mais opções"), "icons/ellipsis.svg"),
        "customize" => (t!("Personalizar este menu…"), "icons/settings.svg"),
        _ => return None,
    })
}

/// Which Shell verbs the explorer runs itself. Copy and Cut go through Prime Files's
/// clipboard, so its own Paste and the conflict dialog see them; Delete goes to
/// the recycle bin with Prime Files's undo; Rename edits inline. Open on a folder
/// navigates here instead of opening another window.
fn intercepted(target_is_one_folder: bool) -> &'static [&'static str] {
    if target_is_one_folder {
        &[
            "copy", "cut", "delete", "rename", "open", "explore", "opencontaining",
            "pintostartscreen", "unpinfromstart", "unpinfromstartscreen",
        ]
    } else {
        &[
            "copy", "cut", "delete", "rename", "opencontaining",
            "pintostartscreen", "unpinfromstart", "unpinfromstartscreen",
        ]
    }
}

/// The same for the folder the preview lists. Rename is not there at all,
/// and "Open file location" is the Shell's: there is no row here to reveal.
fn preview_intercepted(target_is_one_folder: bool) -> &'static [&'static str] {
    if target_is_one_folder {
        &["copy", "cut", "delete", "open", "explore"]
    } else {
        &["copy", "cut", "delete"]
    }
}

/// One of the icons in the row above a file's menu, as in Windows 11.
pub(crate) struct QuickAction {
    pub id: u32,
    pub icon: &'static str,
    pub label: &'static str,
}

/// What an open menu was opened for, which decides what its entries do.
#[derive(Clone)]
pub(crate) enum MenuPurpose {
    /// The listing: selected entries, or the folder's empty space.
    Listing {
        target: Target,
        one_folder: bool,
        extended: bool,
    },
    /// The folder the preview lists: the items picked in it, or its empty
    /// space. `folder` is that folder, whichever the target.
    Preview {
        target: Target,
        folder: String,
        one_folder: bool,
        extended: bool,
    },
    /// A place in the sidebar.
    Place(super::places::Place),
    /// The column headings; the column right-clicked, if any.
    Columns(Option<usize>),
    /// The funnel's kinds.
    Filter,
    Toolbar,
    /// A tag in the sidebar.
    Tag(u32),
    /// A network place added by hand.
    NetworkPlace(String),
    /// A bookmark in the sidebar: its group, its place there, its folder.
    Bookmark { group: u32, index: usize, path: String },
    /// A group of bookmarks.
    BookmarkGroup(u32),
    /// A folder of the recent ones.
    Recent(String),
    /// A built-in group of the sidebar, from its heading.
    Section(prime_files_core::config::SidebarSection),
}

/// A menu on screen: what it shows, where, and what runs its entries.
pub(crate) struct OpenMenu {
    pub items: Vec<MenuItem>,
    pub quick: Vec<QuickAction>,
    pub position: Point<Pixels>,
    /// The open submenu at each level, by index.
    pub open_path: Vec<usize>,
    session: Option<Session>,
    purpose: MenuPurpose,
}

// The filter menu's ids, past the commands' range.
const FIRST_KIND: u32 = 0x800;
// A tag's tick in a file's Tags submenu: this plus the tag's id, for the
// first TAG_IDS tags (the Shell's own entries start at 0x1000).
const FIRST_TAG: u32 = 0x900;
const TAG_IDS: u32 = 0x400;
// A group of bookmarks in a place's "Add to group": this plus the group's
// place in the list, below the tags' range.
const FIRST_BOOKMARK_GROUP: u32 = 0xD00;
const BOOKMARK_GROUP_IDS: u32 = 0x300;
// A colour in a tag's menu: this plus its place in `tags::COLORS`.
const FIRST_TAG_COLOR: u32 = 0x8F0;


// Only the Windows Shell requires an HWND. For native Prime menus on other
// platforms the request has Target::None and the Shell fallback is never
// called; zero is the existing Request's unused native-parent field.
fn menu_parent_handle(native:Option<i64>,windows:bool)->Option<i64> {
    if windows {native} else {Some(0)}
}
fn menu_window_handle(window:&Window)->Option<i64> {
    menu_parent_handle(crate::ipc::window_hwnd(window),cfg!(windows))
}

fn portable_entries(entries:Vec<Entry>,windows:bool)->Vec<Entry> {
    if windows {return entries;}
    entries.into_iter().filter_map(|entry|match entry {
        Entry::Command{id,..} if matches!(Command::from_id(id),
            Some(Command::MoreOptions|Command::OpenCommandPrompt|Command::OpenPowerShell|
                Command::OpenWindowsTerminal|Command::OpenFileExplorer))=>None,
        Entry::Submenu{label,entries,icon}=>{
            let entries=portable_entries(entries,false);
            (!entries.iter().all(|e|matches!(e,Entry::Separator))).then_some(Entry::Submenu{label,entries,icon})
        }
        other=>Some(other),
    }).collect()
}

impl ExplorerPane {
    /// Opens the right-click menu: for the row `row` (selecting it first if
    /// it is not part of the selection), or for the folder's empty space.
    pub(crate) fn open_context_menu(
        &mut self,
        row: Option<usize>,
        extended: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(row) = row
            && !self.is_selected(row)
        {
            self.select_single(row);
            cx.notify();
        }
        let Some(hwnd) = menu_window_handle(window) else {
            return;
        };
        let paths = if row.is_some() { self.selected_paths() } else { Vec::new() };
        let one_folder = match paths.as_slice() {
            [path] => self
                .filtered_entries
                .iter()
                .any(|entry| entry.kind == "dir" && &entry.path == path),
            _ => false,
        };
        let purpose = MenuPurpose::Listing {
            target: if paths.is_empty() {
                Target::Background(self.cwd.clone())
            } else {
                Target::Items(paths)
            },
            one_folder,
            extended,
        };
        // In the Recycle Bin a file's Windows entries would act on its copy
        // inside `$Recycle.Bin`; the Bin's own are what make sense there.
        if super::recycle_bin::is_recycle_bin(&self.cwd) {
            let own = if row.is_some() {
                vec![
                    Entry::command(Command::RestoreFromBin as u32, t!("Restaurar")).with_icon("icons/undo-2.svg"),
                    Entry::Separator,
                    Entry::command(Command::PurgeFromBin as u32, t!("Excluir para sempre")).with_icon("icons/trash-2.svg"),
                ]
            } else {
                vec![
                    Entry::command(Command::EmptyBin as u32, t!("Esvaziar a Lixeira")).with_icon("icons/trash-2.svg"),
                    Entry::command(Command::Refresh as u32, t!("Atualizar")).with_icon("icons/refresh-cw.svg"),
                ]
            };
            self.show_menu_with(purpose, Vec::new(), own, false, hwnd, window, cx);
            return;
        }
        if cfg!(windows) && menu_config().classic {
            self.show_classic_menu(purpose, window, cx);
            return;
        }
        let (before, own, windows) = self.listing_entries(&purpose, cx);
        self.show_menu_with(purpose, before, own, windows, hwnd, window, cx);
    }

    /// Opens the right-click menu of the folder the preview lists: for item
    /// `ix` of it (picking it first if it is not part of the pick), or for
    /// its empty space. The same menu as the listing's, acting there.
    pub(crate) fn open_preview_menu(
        &mut self,
        ix: Option<usize>,
        extended: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((folder, listing)) = self.preview_folder() else {
            return;
        };
        match ix {
            Some(ix) if !self.preview_listing_selection.contains(&listing, ix) => {
                self.preview_listing_selection.select_only(&listing, ix);
            }
            Some(_) => {}
            None => self.preview_listing_selection.clear(),
        }
        cx.notify();
        let Some(hwnd) = menu_window_handle(window) else {
            return;
        };
        let paths = self.preview_picked_paths();
        let one_folder = match (paths.as_slice(), ix.and_then(|ix| listing.items.get(ix))) {
            ([_], Some(item)) => item.is_dir,
            _ => false,
        };
        let target = if paths.is_empty() { Target::Background(folder.clone()) } else { Target::Items(paths) };
        let purpose = MenuPurpose::Preview { target: target.clone(), folder, one_folder, extended };
        if cfg!(windows) && menu_config().classic {
            self.show_classic_menu(purpose, window, cx);
            return;
        }
        let (before, own, windows) = match &target {
            Target::Items(_) => {
                let as_listing = MenuPurpose::Listing { target, one_folder, extended };
                let (mut before, own, windows) = self.listing_entries(&as_listing, cx);
                // "Remove from this tag" speaks of the open tag's list, not
                // of a folder previewed from it.
                if super::tags::tag_of_location(&self.cwd).is_some() && !before.is_empty() {
                    before.remove(0);
                }
                (before, own, windows)
            }
            _ => (Vec::new(), self.preview_background_entries(cx), true),
        };
        self.show_menu_with(purpose, before, own, windows, hwnd, window, cx);
    }

    // The entries on the empty space of the folder the preview lists. The
    // view and sort submenus are the listing's own, so they stay out.
    fn preview_background_entries(&self, cx: &mut Context<Self>) -> Vec<Entry> {
        vec![
            Entry::command(Command::Paste as u32, t!("Colar"))
                .with_shortcut(keys_of(Action::Paste))
                .enabled(self.can_paste(cx)),
            Entry::command(Command::Refresh as u32, t!("Atualizar")).with_icon("icons/refresh-cw.svg"),
            Entry::Separator,
            Entry::command(Command::OpenInNewTab as u32, t!("Abrir em nova aba")).with_icon("icons/plus.svg"),
            Entry::command(Command::CopyPath as u32, t!("Copiar como caminho"))
                .with_icon("icons/link.svg")
                .with_shortcut(keys_of(Action::CopyPath)),
            Entry::command(Command::Properties as u32, t!("Propriedades")).with_icon("icons/info.svg"),
            Entry::Separator,
            Entry::command(Command::MoreOptions as u32, t!("Mostrar mais opções"))
                .with_icon("icons/ellipsis.svg")
                .with_shortcut("Shift+F10"),
        ]
    }

    // What an entry of the preview's menu does: the listing's commands, on
    // the items picked in the preview's folder (or on that folder itself).
    fn apply_preview_choice(
        &mut self,
        target: Target,
        folder: String,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = match target {
            Target::Items(paths) => paths,
            _ => Vec::new(),
        };
        let or_folder = |paths: &[String]| if paths.is_empty() { vec![folder.clone()] } else { paths.to_vec() };
        match choice {
            Choice::Dismissed => {}
            Choice::Own(id) => match Command::from_id(id) {
                Some(Command::Cut) => self.set_clipboard_paths(super::file_ops::ClipMode::Cut, paths, cx),
                Some(Command::Copy) => self.set_clipboard_paths(super::file_ops::ClipMode::Copy, paths, cx),
                Some(Command::Delete) => self.trash_paths(paths, cx),
                Some(Command::Paste) => self.paste_into_folder(std::path::PathBuf::from(&folder), window, cx),
                Some(Command::Refresh) => self.refresh_preview_listing(cx),
                Some(Command::PrimeDrop) => crate::prime_drop::open(paths.into_iter().map(std::path::PathBuf::from).collect(), window, cx),
                Some(Command::CopyPath) => self.copy_as_text(or_folder(&paths), cx),
                Some(Command::Properties) => {
                    let paths = or_folder(&paths).into_iter().map(std::path::PathBuf::from).collect();
                    self.show_properties_of(paths, cx);
                }
                Some(Command::OpenInNewTab) => {
                    // Which are folders is asked off the window's thread,
                    // like a place opened with the middle button (pass 12).
                    let kinds = super::ask_disk::ask(cx, {
                        let paths = or_folder(&paths);
                        move || {
                            paths
                                .into_iter()
                                .map(|path| {
                                    let is_dir = std::path::Path::new(&path).is_dir();
                                    (path, is_dir)
                                })
                                .collect::<Vec<_>>()
                        }
                    });
                    cx.spawn(async move |this: WeakEntity<Self>, cx| {
                        let kinds = kinds.await.unwrap_or_default();
                        this.update(cx, |pane, cx| {
                            for (path, is_dir) in kinds {
                                pane.open_path_in_new_tab(&path, is_dir, false, cx);
                            }
                        })
                        .log_err();
                    })
                    .detach();
                }
                Some(Command::NewTag) => {
                    let name = t!("Nova tag").to_string();
                    super::tags::Tags::create(name.clone(), &paths, cx);
                    self.set_status(StatusLevel::Info, tf!("Tag {tag} criada", tag = name));
                }
                Some(Command::Customize) => self.run_command(Command::Customize, window, cx),
                Some(_) => {}
                None if (FIRST_TAG..FIRST_TAG + TAG_IDS).contains(&id) => {
                    super::tags::Tags::toggle(&paths, id - FIRST_TAG, cx);
                }
                None => {}
            },
            Choice::Verb(verb) => match verb.as_str() {
                "copy" => self.set_clipboard_paths(super::file_ops::ClipMode::Copy, paths, cx),
                "cut" => self.set_clipboard_paths(super::file_ops::ClipMode::Cut, paths, cx),
                "delete" => self.trash_paths(paths, cx),
                // A folder opens where it was clicked: in the preview.
                "open" | "explore" => {
                    if let Some(path) = paths.into_iter().next() {
                        self.preview_listing_selection.clear();
                        self.preview_into(path, window, cx);
                    }
                }
                _ => {}
            },
            Choice::Ran => {
                self.refresh_places_after_shell(window, cx);
                self.refresh_preview_listing(cx);
            }
        }
        cx.notify();
    }

    // Prime Files's entries for a listing menu, as (above the Windows entries,
    // below them, whether the Windows entries are shown at all): the view and
    // sort submenus on the folder's empty space; on files, what `[menu]`
    // lists, in its order.
    fn listing_entries(&self, purpose: &MenuPurpose, cx: &mut Context<Self>) -> (Vec<Entry>, Vec<Entry>, bool) {
        let more = Entry::command(Command::MoreOptions as u32, t!("Mostrar mais opções"))
            .with_icon("icons/ellipsis.svg")
            .with_shortcut("Shift+F10");
        match purpose {
            MenuPurpose::Listing { target: Target::Background(_), .. } => {
                let mut entries = self.background_entries(cx);
                entries.push(Entry::Separator);
                entries.push(more);
                (Vec::new(), entries, true)
            }
            MenuPurpose::Listing { target: Target::Items(paths), .. } => {
                let menu = menu_config();
                let mut before = vec![Entry::command(Command::PrimeDrop as u32, "Send via Prime Drop").with_icon("icons/folder-plus.svg")];
                #[cfg(any(target_os="linux", windows))]
                if paths.len()==1 && self.filtered_entries.iter().any(|entry|entry.kind=="dir"&&entry.path==paths[0]) {
                    before.push(Entry::command(Command::OpenTerminalHere as u32,"Open Terminal Here").with_icon("icons/square-terminal.svg"));
                }

                if archive_compressible(paths) && paths.iter().all(|path|self.filtered_entries.iter().any(|entry|entry.path==*path && matches!(entry.kind.as_str(),"file"|"dir"))) {
                    before.push(Entry::command(Command::CompressZip as u32,t!("Compactar para ZIP")).with_icon("icons/archive.svg"));
                }
                if paths.len()==1 && self.filtered_entries.iter().any(|entry|entry.kind=="file"&&entry.path==paths[0])
                    && archive_extractable(&paths[0]) {
                    let name=super::preview_listing::archive_folder_name(std::path::Path::new(&paths[0]));
                    before.push(Entry::command(Command::ExtractHere as u32,t!("Extrair aqui")).with_icon("icons/archive.svg"));
                    before.push(Entry::command(Command::ExtractNamed as u32,&tf!("Extrair para {folder}",folder=name)).with_icon("icons/folder-plus.svg"));
                }
                let mut after = Vec::new();
                let mut windows = false;
                for id in &menu.items {
                    let entry = match id.as_str() {
                        "windows" => {
                            windows = true;
                            continue;
                        }
                        "new_tab" => Entry::command(Command::OpenInNewTab as u32, t!("Abrir em nova aba"))
                            .with_icon("icons/plus.svg")
                            .with_shortcut(t!("Botão do meio")),
                        "copy_path" => Entry::command(Command::CopyPath as u32, t!("Copiar como caminho"))
                            .with_icon("icons/link.svg")
                            .with_shortcut(keys_of(Action::CopyPath)),
                        // Only with Filee installed (PR #54).
                        "filee" if super::filee::installed().is_some() => {
                            Entry::command(Command::ConvertWithFilee as u32, t!("Converter com Filee"))
                                .with_icon("icons/refresh-cw.svg")
                                .with_shortcut(keys_of(Action::ConvertWithFilee))
                        }
                        "properties" => Entry::command(Command::Properties as u32, t!("Propriedades"))
                            .with_icon("icons/info.svg"),
                        // A folder or drive on disk, alone: what the analysis reads.
                        "storage" if paths.len() == 1 && self.storage_target().is_some_and(|target| paths.iter().any(|path| super::same_path(path, &target))) => {
                            Entry::command(Command::AnalyzeStorage as u32, t!("Analisar espaço"))
                                .with_icon("icons/database.svg")
                                .with_shortcut(keys_of(Action::AnalyzeStorage))
                        }
                        "tags" => {
                            // Ticked when every selected item has it; a click
                            // puts it on all of them, or takes it off all.
                            let mut tags: Vec<Entry> = super::tags::Tags::all(cx)
                                .into_iter()
                                .filter(|tag| tag.id < TAG_IDS)
                                .map(|tag| {
                                    Entry::check(FIRST_TAG + tag.id, &tag.name, super::tags::Tags::all_have(paths, tag.id, cx))
                                })
                                .collect();
                            tags.push(Entry::Separator);
                            tags.push(Entry::command(Command::NewTag as u32, t!("Nova tag…")).with_icon("icons/plus.svg"));
                            Entry::submenu(t!("Tags"), tags).with_icon("icons/tag.svg")
                        }
                        "more_options" => more.clone(),
                        "customize" => Entry::command(Command::Customize as u32, t!("Personalizar este menu…"))
                            .with_icon("icons/settings.svg"),
                        _ => continue,
                    };
                    if windows {
                        after.push(entry);
                    } else {
                        before.push(entry);
                    }
                }
                // In a tag's list, what is in it can leave it, first thing:
                // Delete there would send the file itself to the Recycle Bin.
                if super::tags::tag_of_location(&self.cwd).is_some() {
                    before.insert(
                        0,
                        Entry::command(Command::RemoveFromTag as u32, t!("Remover desta tag")).with_icon("icons/tag.svg"),
                    );
                }
                (before, after, windows)
            }
            _ => (Vec::new(), vec![more], true),
        }
    }

    fn show_menu(
        &mut self,
        purpose: MenuPurpose,
        own: Vec<Entry>,
        hwnd: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_menu_with(purpose, Vec::new(), own, true, hwnd, window, cx);
    }

    // Reads the menu for `purpose` and opens it at the pointer. The Shell is
    // asked between updates, as its extensions may pump messages. Without
    // `windows` it is not asked at all: the menu is only Prime Files's.
    #[allow(clippy::too_many_arguments)]
    fn show_menu_with(
        &mut self,
        purpose: MenuPurpose,
        before: Vec<Entry>,
        own: Vec<Entry>,
        windows: bool,
        hwnd: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position = window.mouse_position();
        let windows=windows&&cfg!(windows);
        let before=portable_entries(before,cfg!(windows));
        let own=portable_entries(own,cfg!(windows));
        let menu = menu_config();
        let own_labels: Vec<String> = before
            .iter()
            .chain(own.iter())
            .filter_map(|entry| entry.label().map(str::to_string))
            .collect();
        // A Windows verb leaves the list only while the row above has it: take
        // Cut out of the row and Windows' Cut comes back.
        let shell_hidden: Vec<&'static str> = std::iter::once("paste")
            .chain(["cut", "copy", "rename", "delete"].into_iter().filter(|verb| menu.quick.iter().any(|id| id == verb)))
            // Windows 11 has its own "Copy as path"; ours stands for it.
            .chain(
                (menu.quick.iter().chain(menu.items.iter()).any(|id| id == "copy_path")).then_some("copyaspath"),
            )
            .collect();
        // The preview's folder has no field to rename in: Rename stays out of
        // its menu altogether, the Shell's and the row's.
        let preview_hidden: Vec<&'static str> =
            shell_hidden.iter().copied().chain(std::iter::once("rename")).collect();
        let in_preview = matches!(purpose, MenuPurpose::Preview { .. });
        // The Recycle Bin's items take only its own entries: the row's Cut,
        // Copy, Rename and Delete would act on their copies in `$Recycle.Bin`.
        let in_recycle_bin = super::recycle_bin::is_recycle_bin(&self.cwd);
        cx.spawn_in(
            window,
            async move |this: WeakEntity<Self>, cx: &mut AsyncWindowContext| {
                let (target, own_first, extended, intercept, hide, quick) = match &purpose {
                    MenuPurpose::Listing { target, one_folder, extended } => {
                        let files = matches!(target, Target::Items(_));
                        (
                            target.clone(),
                            !files,
                            *extended,
                            intercepted(*one_folder).to_vec(),
                            // Paste is Prime Files's own; on files the ones in the
                            // row above replace the Shell's.
                            if files { &shell_hidden[..] } else { &["paste"][..] },
                            files && !in_recycle_bin,
                        )
                    }
                    MenuPurpose::Preview { target, one_folder, extended, .. } => {
                        let files = matches!(target, Target::Items(_));
                        (
                            target.clone(),
                            !files,
                            *extended,
                            preview_intercepted(*one_folder).to_vec(),
                            if files { &preview_hidden[..] } else { &["paste"][..] },
                            files,
                        )
                    }
                    MenuPurpose::Place(place) => (
                        Target::Items(vec![place.parsing_name.clone()]),
                        false,
                        false,
                        if place.path.is_some() { vec!["open", "explore"] } else { Vec::new() },
                        &[][..],
                        false,
                    ),
                    MenuPurpose::Columns(_)
                    | MenuPurpose::Filter
                    | MenuPurpose::Toolbar
                    | MenuPurpose::Tag(_)
                    | MenuPurpose::NetworkPlace(_)
                    | MenuPurpose::Bookmark { .. }
                    | MenuPurpose::BookmarkGroup(_)
                    | MenuPurpose::Recent(_)
                    | MenuPurpose::Section(_) => {
                        (Target::None, true, false, Vec::new(), &[][..], false)
                    }
                };
                let target = if windows { target } else { Target::None };
                let mut prepared = shell_menu::prepare(&Request {
                    hwnd: hwnd as isize,
                    target: &target,
                    own: &own,
                    before: &before,
                    own_first,
                    extended,
                    dark: true,
                    intercept: &intercept,
                    hide,
                });
                // Windows entries the person hid, by the label the menu shows.
                for item in &mut prepared.items {
                    item.from_windows = is_windows_entry(item, &own_labels);
                }
                prepared
                    .items
                    .retain(|item| !(item.from_windows && menu.hidden.iter().any(|hidden| *hidden == item.label)));
                let items = shell_menu::tidy(prepared.items);
                this.update(cx, |pane, cx| {
                    pane.context_menu = Some(OpenMenu {
                        items,
                        quick: if quick {
                            let mut row = quick_actions(&menu.quick);
                            row.retain(|action| !(in_preview && action.id == Command::Rename as u32));
                            row
                        } else {
                            Vec::new()
                        },
                        position,
                        open_path: Vec::new(),
                        session: Some(prepared.session),
                        purpose,
                    });
                    cx.notify();
                })
                .log_err();
            },
        )
        .detach();
    }

    /// Closes the open menu without choosing.
    pub(crate) fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    /// The pointer is over entry `index` of `level`: its submenu opens, and
    /// any deeper one closes.
    pub(crate) fn hover_menu_entry(&mut self, level: usize, index: usize, submenu: bool, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.as_mut() else {
            return;
        };
        let wanted: Vec<usize> = menu
            .open_path
            .iter()
            .take(level)
            .copied()
            .chain(submenu.then_some(index))
            .collect();
        if menu.open_path != wanted {
            if submenu {
                fill_pending(menu, &wanted);
            }
            menu.open_path = wanted;
            cx.notify();
        }
    }

    /// Hides a Windows entry of the open menu, now and in every menu after:
    /// its label goes to `[menu] hidden`, which Settings › Menu lists to
    /// bring it back.
    pub(crate) fn hide_menu_entry(&mut self, label: String, cx: &mut Context<Self>) {
        if let Some(menu) = self.context_menu.as_mut() {
            menu.items.retain(|item| !(item.from_windows && item.label == label));
            menu.items = shell_menu::tidy(std::mem::take(&mut menu.items));
            menu.open_path.clear();
        }
        let mut hidden = menu_config().hidden;
        if !hidden.contains(&label) {
            hidden.push(label.clone());
        }
        // Applied here at once; the watcher brings the file's copy back.
        if let Ok(mut current) = MENU.lock() {
            let mut menu = current.clone().unwrap_or_default();
            menu.hidden = hidden.clone();
            *current = Some(menu);
        }
        let quoted: Vec<String> =
            hidden.iter().map(|label| format!("\"{}\"", label.replace('\\', "\\\\").replace('"', "\\\""))).collect();
        self.write_config("menu", "hidden", format!("[{}]", quoted.join(", ")), cx);
        self.set_status(StatusLevel::Info, tf!("\"{label}\" escondido do menu. Volte com ele em Configurações › Menu.", label = label));
        cx.notify();
    }

    /// Runs entry `id` of the open menu and closes it.
    pub(crate) fn choose_menu_item(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        cx.notify();
        if id == Command::MoreOptions as u32 {
            self.show_classic_menu(menu.purpose, window, cx);
            return;
        }
        let purpose = menu.purpose;
        let Some(session) = menu.session else {
            self.apply_choice(purpose, Choice::Own(id), window, cx);
            return;
        };
        // A Shell command may open its own dialogs: it runs between updates.
        cx.spawn_in(
            window,
            async move |this: WeakEntity<Self>, cx: &mut AsyncWindowContext| {
                let choice = shell_menu::run(session, id);
                this.update_in(cx, |pane, window, cx| pane.apply_choice(purpose, choice, window, cx))
                    .log_err();
            },
        )
        .detach();
    }

    // What an entry does, by what the menu was opened for.
    fn apply_choice(&mut self, purpose: MenuPurpose, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        match purpose {
            MenuPurpose::Listing { target, one_folder, .. } => {
                #[cfg(any(target_os="linux", windows))]
                if matches!(choice,Choice::Own(id) if Command::from_id(id)==Some(Command::OpenTerminalHere)) {
                    let folder=match &target{Target::Background(path)=>Some(path.clone()),Target::Items(paths) if one_folder&&paths.len()==1=>paths.first().cloned(),_=>None};
                    if let Some(path)=folder{self.open_native_terminal(path,cx);}return;
                }
                if matches!(choice,Choice::Own(id) if Command::from_id(id)==Some(Command::CopyPath)) {
                    if let Target::Background(path)=target {self.copy_as_text(vec![path],cx);return;}
                }
                if let Choice::Own(id)=choice {
                    if Command::from_id(id)==Some(Command::CompressZip) {
                        if let Target::Items(paths)=target {self.compress_to_zip(paths,cx);}
                        return;
                    }
                    if let Some(command @ (Command::ExtractHere|Command::ExtractNamed))=Command::from_id(id) {
                        if let Target::Items(paths)=target {
                            if let [path]=paths.as_slice() {
                                self.extract_archive(path.clone(),command==Command::ExtractNamed,window,cx);
                            }
                        }
                        return;
                    }
                }
                self.apply_menu_choice(choice, window, cx);
            },
            MenuPurpose::Toolbar => {if let Choice::Own(id)=choice {if let Some(command)=Command::from_id(id){self.run_command(command,window,cx);}}}
            MenuPurpose::Preview { target, folder, .. } => self.apply_preview_choice(target, folder, choice, window, cx),
            MenuPurpose::Place(place) => {
                match choice {
                    Choice::Verb(_) => self.open_place(&place, window, cx),
                    // Unpinning, renaming or deleting changes the list.
                    Choice::Ran => self.refresh_places_after_shell(window, cx),
                    Choice::Own(id) if Command::from_id(id) == Some(Command::NewGroupWithPlace) => {
                        self.new_bookmark_group(Some(place), window, cx);
                    }
                    Choice::Own(id) => {
                        let groups = super::bookmarks::Bookmarks::groups(cx);
                        if let Some(group) = id
                            .checked_sub(FIRST_BOOKMARK_GROUP)
                            .filter(|index| *index < BOOKMARK_GROUP_IDS)
                            .and_then(|index| groups.get(index as usize))
                            && !super::bookmarks::Bookmarks::add_place(group.id, &place, None, cx)
                        {
                            self.set_status(
                                StatusLevel::Info,
                                tf!("Já está em {group}", group = group.name.clone()),
                            );
                        }
                    }
                    Choice::Dismissed => {}
                }
                cx.notify();
            }
            MenuPurpose::Section(section) => {
                if let Choice::Own(id) = choice {
                    let mut sections = super::places::look().sections;
                    let position = sections.iter().position(|kept| *kept == section);
                    match (Command::from_id(id), position) {
                        (Some(Command::MoveUp), Some(at)) if at > 0 => {
                            sections.swap(at, at - 1);
                            self.write_sidebar_sections(&sections, cx);
                        }
                        (Some(Command::MoveDown), Some(at)) if at + 1 < sections.len() => {
                            sections.swap(at, at + 1);
                            self.write_sidebar_sections(&sections, cx);
                        }
                        (Some(Command::HideSection), Some(at)) => {
                            sections.remove(at);
                            self.write_sidebar_sections(&sections, cx);
                        }
                        (Some(Command::NewBookmarkGroup), _) => self.new_bookmark_group(None, window, cx),
                        _ => {}
                    }
                }
                cx.notify();
            }
            MenuPurpose::Columns(column) => {
                if let Choice::Own(id) = choice {
                    match Command::from_id(id) {
                        Some(Command::FitColumn) => {
                            if let Some(column) = column {
                                self.fit_column(column);
                            }
                        }
                        Some(Command::FitAllColumns) => (0..5).for_each(|column| self.fit_column(column)),
                        Some(Command::ColumnType) => self.toggle_column(1),
                        Some(Command::ColumnSize) => self.toggle_column(2),
                        Some(Command::ColumnModified) => self.toggle_column(3),
                        Some(Command::ColumnCreated) => self.toggle_column(4),
                        _ => {}
                    }
                    self.remember_folder_view(cx);
                }
                cx.notify();
            }
            MenuPurpose::Tag(tag) => {
                if let Choice::Own(id) = choice {
                    match Command::from_id(id) {
                        Some(Command::RenameTag) => {
                            let name = super::tags::Tags::get(tag, cx).map(|tag| tag.name).unwrap_or_default();
                            self.begin_sidebar_input(super::places::SidebarInputPurpose::RenameTag(tag), name, window, cx);
                        }
                        Some(Command::DeleteTag) => {
                            super::tags::Tags::delete(tag, cx);
                            if super::tags::tag_of_location(&self.cwd) == Some(tag) {
                                self.go_back(window, cx);
                            }
                        }
                        _ => {
                            if let Some((color, _)) = id
                                .checked_sub(FIRST_TAG_COLOR)
                                .and_then(|index| super::tags::COLORS.get(index as usize))
                            {
                                super::tags::Tags::recolor(tag, *color, cx);
                            }
                        }
                    }
                }
                cx.notify();
            }
            MenuPurpose::NetworkPlace(address) => {
                if let Choice::Own(id) = choice
                    && Command::from_id(id) == Some(Command::RemoveNetworkPlace)
                {
                    super::network::NetworkPlaces::remove(&address, cx);
                }
                cx.notify();
            }
            MenuPurpose::Bookmark { group, index, path } => {
                use super::bookmarks::Bookmarks;
                if let Choice::Own(id) = choice {
                    match Command::from_id(id) {
                        Some(Command::OpenInNewTab) => self.open_path_in_new_tab(&path, true, true, cx),
                        Some(Command::Rename) => {
                            let name = Bookmarks::group(group, cx)
                                .and_then(|group| group.items.get(index).map(|item| item.name()))
                                .unwrap_or_default();
                            self.begin_sidebar_input(
                                super::places::SidebarInputPurpose::RenameBookmark { group, index },
                                name,
                                window,
                                cx,
                            );
                        }
                        Some(Command::MoveUp) => Bookmarks::move_item(group, &path, true, cx),
                        Some(Command::MoveDown) => Bookmarks::move_item(group, &path, false, cx),
                        Some(Command::RemoveBookmark) => Bookmarks::remove(group, &path, cx),
                        _ => {}
                    }
                }
                cx.notify();
            }
            MenuPurpose::BookmarkGroup(group) => {
                use super::bookmarks::Bookmarks;
                if let Choice::Own(id) = choice {
                    match Command::from_id(id) {
                        Some(Command::Rename) => {
                            let name = Bookmarks::group(group, cx).map(|group| group.name).unwrap_or_default();
                            self.begin_sidebar_input(super::places::SidebarInputPurpose::RenameBookmarkGroup(group), name, window, cx);
                        }
                        Some(Command::NewBookmarkGroup) => {
                            let name = t!("Novo grupo").to_string();
                            let created = Bookmarks::create_group(name.clone(), cx);
                            self.begin_sidebar_input(super::places::SidebarInputPurpose::RenameBookmarkGroup(created), name, window, cx);
                        }
                        Some(Command::MoveUp) => Bookmarks::move_group(group, true, cx),
                        Some(Command::MoveDown) => Bookmarks::move_group(group, false, cx),
                        Some(Command::DeleteBookmarkGroup) => Bookmarks::delete_group(group, cx),
                        _ => {}
                    }
                }
                cx.notify();
            }
            MenuPurpose::Recent(path) => {
                use super::bookmarks::Bookmarks;
                if let Choice::Own(id) = choice {
                    match Command::from_id(id) {
                        Some(Command::OpenInNewTab) => self.open_path_in_new_tab(&path, true, true, cx),
                        Some(Command::ForgetRecent) => Bookmarks::forget_recent(&path, cx),
                        Some(Command::ClearRecent) => Bookmarks::clear_recent(cx),
                        _ => {}
                    }
                }
                cx.notify();
            }
            MenuPurpose::Filter => {
                use super::filter::KindFilter;
                if let Choice::Own(id) = choice
                    && let Some(kind) = id
                        .checked_sub(FIRST_KIND)
                        .and_then(|index| KindFilter::ALL.get(index as usize).copied())
                {
                    self.set_kind_filter(kind, cx);
                }
            }
        }
    }

    // "Show more options": the classic Windows menu, with every entry an
    // extension draws itself, as Windows 11 keeps it.
    fn show_classic_menu(&mut self, purpose: MenuPurpose, window: &mut Window, cx: &mut Context<Self>) {
        if !cfg!(windows) {return;}
        let Some(hwnd) = menu_window_handle(window) else {
            return;
        };
        let (target, one_folder, extended, in_preview) = match purpose.clone() {
            MenuPurpose::Listing { target, one_folder, extended } => (target, one_folder, extended, false),
            MenuPurpose::Preview { target, one_folder, extended, .. } => (target, one_folder, extended, true),
            _ => return,
        };
        let own = match &target {
            Target::Background(_) if in_preview => {
                let mut entries = self.preview_background_entries(cx);
                // "Show more options" is this very menu.
                entries.truncate(entries.len().saturating_sub(2));
                entries
            }
            Target::Background(_) => self.background_entries(cx),
            _ => Vec::new(),
        };
        let intercept = if in_preview { preview_intercepted(one_folder) } else { intercepted(one_folder) };
        let dark = prime_files_ui::theme::theme::is_dark();
        cx.spawn_in(
            window,
            async move |this: WeakEntity<Self>, cx: &mut AsyncWindowContext| {
                let choice = shell_menu::show(&Request {
                    hwnd: hwnd as isize,
                    target: &target,
                    own: &own,
                    before: &[],
                    own_first: matches!(target, Target::Background(_)),
                    extended,
                    dark,
                    intercept,
                    hide: if in_preview { &["paste", "rename"] } else { &["paste"] },
                });
                this.update_in(cx, |pane, window, cx| pane.apply_choice(purpose, choice, window, cx))
                    .log_err();
            },
        )
        .detach();
    }

    /// The Windows menu for a sidebar place: Unpin from Quick access, Open
    /// in new window, Properties and the rest, as in Explorer's pane.
    pub(crate) fn open_place_menu(
        &mut self,
        place: super::places::Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = menu_window_handle(window) else {
            return;
        };
        // After Windows' own entries: put the place in a group of the
        // sidebar, as One Commander's favorites hold any location.
        let mut groups: Vec<Entry> = super::bookmarks::Bookmarks::groups(cx)
            .iter()
            .take(BOOKMARK_GROUP_IDS as usize)
            .enumerate()
            .map(|(index, group)| Entry::command(FIRST_BOOKMARK_GROUP + index as u32, &group.name))
            .collect();
        if !groups.is_empty() {
            groups.push(Entry::Separator);
        }
        groups.push(Entry::command(Command::NewGroupWithPlace as u32, t!("Novo grupo")).with_icon("icons/folder-plus.svg"));
        let own = vec![Entry::submenu(t!("Adicionar ao grupo"), groups).with_icon("icons/star.svg")];
        self.show_menu(MenuPurpose::Place(place), own, hwnd, window, cx);
    }

    /// A built-in group's menu, from its heading's "⋯" or right click:
    /// move it among the others, hide it, or start a group of one's own.
    pub(crate) fn open_section_menu(
        &mut self,
        section: prime_files_core::config::SidebarSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = menu_window_handle(window) else {
            return;
        };
        let sections = super::places::look().sections;
        let position = sections.iter().position(|kept| *kept == section).unwrap_or(0);
        let own = vec![
            Entry::command(Command::MoveUp as u32, t!("Mover para cima")).with_icon("icons/chevron-up.svg").enabled(position > 0),
            Entry::command(Command::MoveDown as u32, t!("Mover para baixo"))
                .with_icon("icons/chevron-down.svg")
                .enabled(position + 1 < sections.len()),
            Entry::command(Command::NewBookmarkGroup as u32, t!("Novo grupo")).with_icon("icons/folder-plus.svg"),
            Entry::Separator,
            Entry::command(Command::HideSection as u32, t!("Esconder grupo")).with_icon("icons/minus.svg"),
        ];
        self.show_menu(MenuPurpose::Section(section), own, hwnd, window, cx);
    }

    /// Writes the sidebar's groups in this order to the config, which the
    /// reload then draws.
    pub(crate) fn write_sidebar_sections(&mut self, sections: &[prime_files_core::config::SidebarSection], cx: &mut Context<Self>) {
        let quoted: Vec<String> = sections.iter().map(|section| format!("\"{}\"", section.as_str())).collect();
        self.write_config("sidebar", "sections", format!("[{}]", quoted.join(", ")), cx);
    }

    /// A tag's menu in the sidebar: rename, colour, delete.
    pub(crate) fn open_tag_menu(&mut self, tag: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hwnd) = menu_window_handle(window) else {
            return;
        };
        let current = super::tags::Tags::get(tag, cx).map(|tag| tag.color);
        let colors = super::tags::COLORS
            .iter()
            .enumerate()
            .map(|(index, (color, name))| {
                Entry::radio(FIRST_TAG_COLOR + index as u32, prime_files_core::i18n::tr(name), current == Some(*color))
            })
            .collect();
        let own = vec![
            Entry::command(Command::RenameTag as u32, t!("Renomear")).with_icon("icons/pencil.svg"),
            Entry::submenu(t!("Cor"), colors).with_icon("icons/palette-2.svg"),
            Entry::Separator,
            Entry::command(Command::DeleteTag as u32, t!("Excluir tag")).with_icon("icons/trash-2.svg"),
        ];
        self.show_menu(MenuPurpose::Tag(tag), own, hwnd, window, cx);
    }

    /// A network place's menu in the sidebar.
    pub(crate) fn open_network_place_menu(&mut self, address: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hwnd) = menu_window_handle(window) else {
            return;
        };
        let own = vec![
            Entry::command(Command::RemoveNetworkPlace as u32, t!("Remover dos locais de rede")).with_icon("icons/trash-2.svg"),
        ];
        self.show_menu(MenuPurpose::NetworkPlace(address), own, hwnd, window, cx);
    }

    /// A bookmark's menu in the sidebar.
    pub(crate) fn open_bookmark_menu(
        &mut self,
        group: u32,
        index: usize,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = menu_window_handle(window) else {
            return;
        };
        let count = super::bookmarks::Bookmarks::group(group, cx).map(|group| group.items.len()).unwrap_or(0);
        let own = vec![
            Entry::command(Command::OpenInNewTab as u32, t!("Abrir em nova aba")).with_icon("icons/plus.svg"),
            Entry::command(Command::Rename as u32, t!("Renomear")).with_icon("icons/pencil.svg"),
            Entry::command(Command::MoveUp as u32, t!("Mover para cima")).with_icon("icons/chevron-up.svg").enabled(index > 0),
            Entry::command(Command::MoveDown as u32, t!("Mover para baixo"))
                .with_icon("icons/chevron-down.svg")
                .enabled(index + 1 < count),
            Entry::Separator,
            Entry::command(Command::RemoveBookmark as u32, t!("Remover dos marcadores")).with_icon("icons/trash-2.svg"),
        ];
        self.show_menu(MenuPurpose::Bookmark { group, index, path }, own, hwnd, window, cx);
    }

    /// A bookmark group's menu, from its heading.
    pub(crate) fn open_bookmark_group_menu(&mut self, group: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hwnd) = menu_window_handle(window) else {
            return;
        };
        let groups = super::bookmarks::Bookmarks::groups(cx);
        let position = groups.iter().position(|kept| kept.id == group).unwrap_or(0);
        let own = vec![
            Entry::command(Command::Rename as u32, t!("Renomear")).with_icon("icons/pencil.svg"),
            Entry::command(Command::NewBookmarkGroup as u32, t!("Novo grupo")).with_icon("icons/folder-plus.svg"),
            Entry::command(Command::MoveUp as u32, t!("Mover para cima")).with_icon("icons/chevron-up.svg").enabled(position > 0),
            Entry::command(Command::MoveDown as u32, t!("Mover para baixo"))
                .with_icon("icons/chevron-down.svg")
                .enabled(position + 1 < groups.len()),
            Entry::Separator,
            Entry::command(Command::DeleteBookmarkGroup as u32, t!("Excluir grupo"))
                .with_icon("icons/trash-2.svg")
                // The last group stays: it is where a dropped folder goes.
                .enabled(groups.len() > 1),
        ];
        self.show_menu(MenuPurpose::BookmarkGroup(group), own, hwnd, window, cx);
    }

    /// A recent folder's menu.
    pub(crate) fn open_recent_menu(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hwnd) = menu_window_handle(window) else {
            return;
        };
        let own = vec![
            Entry::command(Command::OpenInNewTab as u32, t!("Abrir em nova aba")).with_icon("icons/plus.svg"),
            Entry::Separator,
            Entry::command(Command::ForgetRecent as u32, t!("Remover do histórico")).with_icon("icons/minus.svg"),
            Entry::command(Command::ClearRecent as u32, t!("Limpar histórico")).with_icon("icons/trash-2.svg"),
        ];
        self.show_menu(MenuPurpose::Recent(path), own, hwnd, window, cx);
    }

    /// The column header's menu, as Explorer's: fit one column or all, and
    /// which columns to show. `column` is the one right-clicked, if any.
    pub(crate) fn open_column_menu(
        &mut self,
        column: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = menu_window_handle(window) else {
            return;
        };
        let own = vec![
            Entry::command(Command::FitColumn as u32, t!("Ajustar coluna ao conteúdo"))
                .with_icon("icons/columns.svg")
                .enabled(column.is_some_and(|column| self.column_visible(column))),
            Entry::command(Command::FitAllColumns as u32, t!("Ajustar todas as colunas ao conteúdo"))
                .with_icon("icons/table.svg"),
            Entry::Separator,
            Entry::check(Command::ColumnName as u32, t!("Nome"), true).enabled(false),
            Entry::check(Command::ColumnType as u32, t!("Tipo"), self.column_visible(1)),
            Entry::check(Command::ColumnSize as u32, t!("Tamanho"), self.column_visible(2)),
            Entry::check(
                Command::ColumnModified as u32,
                t!("Data de modificação"),
                self.column_visible(3),
            ),
            Entry::check(Command::ColumnCreated as u32, t!("Data de criação"), self.column_visible(4)),
        ];
        self.show_menu(MenuPurpose::Columns(column), own, hwnd, window, cx);
    }

    /// The bottom bar's filter menu: one entry per kind, the current one
    /// ticked; picking one shows only that kind.
    pub(crate) fn open_toolbar_menu(&mut self,sort:bool,window:&mut Window,cx:&mut Context<Self>) {
        let Some(hwnd)=menu_window_handle(window) else{return};
        let own=if sort {
            vec![Entry::radio(Command::SortName as u32,t!("Nome"),self.sort_key==SortKey::Name),
                Entry::radio(Command::SortType as u32,t!("Tipo"),self.sort_key==SortKey::Type),
                Entry::radio(Command::SortSize as u32,t!("Tamanho"),self.sort_key==SortKey::Size),
                Entry::radio(Command::SortModified as u32,t!("Data de modificação"),self.sort_key==SortKey::Modified),
                Entry::radio(Command::SortCreated as u32,t!("Data de criação"),self.sort_key==SortKey::Created),
                Entry::Separator,Entry::radio(Command::SortAscending as u32,t!("Crescente"),self.sort_asc),
                Entry::radio(Command::SortDescending as u32,t!("Decrescente"),!self.sort_asc)]
        }else{
            vec![Entry::radio(Command::ViewGrid as u32,t!("Ícones"),self.view_mode==ViewMode::Grid),
                Entry::radio(Command::ViewCompact as u32,t!("Lista"),self.view_mode==ViewMode::Compact),
                Entry::radio(Command::ViewList as u32,t!("Detalhes"),self.view_mode==ViewMode::List),
                Entry::radio(Command::ViewTree as u32,t!("Árvore"),self.view_mode==ViewMode::Tree),
                Entry::Separator,Entry::check(Command::ToggleHidden as u32,t!("Itens ocultos"),self.show_hidden),
                Entry::check(Command::ToggleExtensions as u32,"File name extensions",self.show_extensions),
                Entry::check(Command::TogglePreview as u32,"Preview pane",self.preview_visible)]
        };
        self.show_menu_with(MenuPurpose::Toolbar,Vec::new(),own,false,hwnd,window,cx);
    }

    pub(crate) fn open_filter_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use super::filter::KindFilter;
        let Some(hwnd) = menu_window_handle(window) else {
            return;
        };
        let current = self.kind_filter;
        let mut own: Vec<Entry> = Vec::new();
        for (index, kind) in KindFilter::ALL.into_iter().enumerate() {
            let icon = match kind {
                KindFilter::All => "icons/layout-dashboard.svg",
                KindFilter::Folders => "icons/folder.svg",
                KindFilter::Files => "icons/file.svg",
                KindFilter::Images => "icons/image.svg",
                KindFilter::Videos => "icons/film.svg",
                KindFilter::Audio => "icons/music.svg",
                KindFilter::Documents => "icons/file-text.svg",
                KindFilter::Archives => "icons/archive.svg",
                KindFilter::Programs => "icons/app-window.svg",
            };
            own.push(
                Entry::check(FIRST_KIND + index as u32, kind.menu_label(), kind == current)
                    .with_icon(icon),
            );
            // "Tudo", then folders and files, then the kinds of file.
            if matches!(kind, KindFilter::All | KindFilter::Files) {
                own.push(Entry::Separator);
            }
        }
        self.show_menu(MenuPurpose::Filter, own, hwnd, window, cx);
    }

    fn background_entries(&self, cx: &mut Context<Self>) -> Vec<Entry> {
        let theme = theme_mode();
        let sort = |command, label, key| Entry::radio(command as u32, label, self.sort_key == key);
        let group = |command, label, by| Entry::radio(command as u32, label, self.group_by == by);
        let mut entries = vec![
            Entry::submenu(
                t!("Exibir"),
                vec![
                    Entry::radio(
                        Command::ViewGrid as u32,
                        t!("Ícones"),
                        self.view_mode == ViewMode::Grid,
                    ),
                    Entry::radio(
                        Command::ViewCompact as u32,
                        t!("Lista"),
                        self.view_mode == ViewMode::Compact,
                    ),
                    Entry::radio(
                        Command::ViewTree as u32,
                        t!("Árvore"),
                        self.view_mode == ViewMode::Tree,
                    ),
                    Entry::radio(
                        Command::ViewList as u32,
                        t!("Detalhes"),
                        self.view_mode == ViewMode::List,
                    ),
                    Entry::Separator,
                    Entry::check(Command::ToggleHidden as u32, t!("Itens ocultos"), self.show_hidden),
                    Entry::Separator,
                    Entry::submenu(
                        t!("Tema"),
                        vec![
                            Entry::radio(Command::ThemeGlass as u32, "Prime Glass", theme == ThemeMode::Glass),
                            Entry::radio(
                                Command::ThemeDark as u32,
                                t!("Escuro"),
                                theme == ThemeMode::Dark,
                            ),
                            Entry::radio(
                                Command::ThemeLight as u32,
                                t!("Claro"),
                                theme == ThemeMode::Light,
                            ),
                            Entry::radio(
                                Command::ThemeSystem as u32,
                                t!("Igual ao Windows"),
                                theme == ThemeMode::System,
                            ),
                        ],
                    )
                    .with_icon("icons/palette-2.svg"),
                ],
            )
            .with_icon("icons/eye.svg"),
            Entry::submenu(
                t!("Classificar por"),
                vec![
                    sort(Command::SortName, t!("Nome"), SortKey::Name),
                    sort(Command::SortType, t!("Tipo"), SortKey::Type),
                    sort(Command::SortSize, t!("Tamanho"), SortKey::Size),
                    sort(Command::SortModified, t!("Data de modificação"), SortKey::Modified),
                    sort(Command::SortCreated, t!("Data de criação"), SortKey::Created),
                    Entry::Separator,
                    Entry::radio(Command::SortAscending as u32, t!("Crescente"), self.sort_asc),
                    Entry::radio(Command::SortDescending as u32, t!("Decrescente"), !self.sort_asc),
                ],
            )
            .with_icon("icons/arrow-up-down.svg"),
            Entry::submenu(
                t!("Agrupar por"),
                vec![
                    group(Command::GroupNone, t!("Nenhum"), GroupBy::None),
                    Entry::Separator,
                    group(Command::GroupKind, t!("Tipo"), GroupBy::Kind),
                    group(Command::GroupModified, t!("Data de modificação"), GroupBy::Modified),
                    group(Command::GroupSize, t!("Tamanho"), GroupBy::Size),
                ],
            )
            .with_icon("icons/layers.svg"),
            Entry::command(Command::Refresh as u32, t!("Atualizar"))
                .with_icon("icons/refresh-cw.svg")
                .with_shortcut(keys_of(Action::Refresh)),
            Entry::command(
                Command::UndoTrash as u32,
                match self.undo_kind() {
                    Some(super::file_ops::UndoKind::Moved) => t!("Desfazer mover"),
                    Some(super::file_ops::UndoKind::Copied) => t!("Desfazer cópia"),
                    Some(super::file_ops::UndoKind::Renamed) => t!("Desfazer renomear"),
                    Some(super::file_ops::UndoKind::Created) => t!("Desfazer nova pasta"),
                    Some(super::file_ops::UndoKind::Trashed) | None => t!("Desfazer exclusão"),
                },
            )
                .with_icon("icons/undo-2.svg")
                .with_shortcut(keys_of(Action::Undo))
                .enabled(self.can_undo_trash()),
            Entry::command(Command::Redo as u32, t!("Refazer"))
                .with_icon("icons/redo-2.svg")
                .with_shortcut(keys_of(Action::Redo))
                .enabled(self.can_redo()),
            Entry::Separator,
            Entry::command(Command::Paste as u32, t!("Colar"))
                .with_icon("icons/clipboard.svg")
                .with_shortcut(keys_of(Action::Paste))
                .enabled(self.can_paste(cx)),
            Entry::command(Command::NewFolder as u32, t!("Nova pasta"))
                .with_icon("icons/folder-plus.svg")
                .with_shortcut(keys_of(Action::NewFolder)),
            Entry::Separator,
            Entry::submenu(t!("Abrir esta pasta no"), {
                let mut programs = vec![
                    Entry::command(Command::OpenCommandPrompt as u32, t!("Prompt de Comando"))
                        .with_icon("icons/square-terminal.svg")
                        .with_shortcut(keys_of(Action::OpenCommandPrompt)),
                    Entry::command(Command::OpenPowerShell as u32, "PowerShell")
                        .with_icon("icons/square-terminal.svg")
                        .with_shortcut(keys_of(Action::OpenPowerShell)),
                ];
                if crate::explorer::commands::has_windows_terminal() {
                    programs.push(
                        Entry::command(Command::OpenWindowsTerminal as u32, "Windows Terminal")
                            .with_icon("icons/app-terminal.svg"),
                    );
                }
                programs.push(
                    Entry::command(Command::OpenFileExplorer as u32, t!("Explorador do Windows"))
                        .with_icon("icons/folder-open.svg")
                        .with_shortcut(keys_of(Action::OpenFileExplorer)),
                );
                programs
            })
            .with_icon("icons/external-link.svg"),
        ];
        #[cfg(any(target_os="linux", windows))]
        if std::path::Path::new(&self.cwd).is_absolute() {
            entries.push(Entry::command(Command::OpenTerminalHere as u32,"Open Terminal Here").with_icon("icons/square-terminal.svg"));
            entries.push(Entry::command(Command::CopyPath as u32,t!("Copiar como caminho")).with_icon("icons/link.svg"));
        }
        #[cfg(target_os = "linux")]
        if self.copy_store.is_some() && std::path::Path::new(&self.cwd).is_absolute() {
            entries.push(Entry::Separator);
            entries.push(Entry::command(Command::PasteResumable as u32,t!("Colar com retomada"))
                .with_icon("icons/clipboard.svg").enabled(self.can_paste(cx)));
            entries.push(Entry::command(Command::ResumeCopy as u32,t!("Retomar cópia interrompida"))
                .with_icon("icons/clipboard.svg"));
        }
        if super::view::storage::on_disk(&self.cwd) {
            entries.push(
                Entry::command(Command::AnalyzeStorageHere as u32, t!("Analisar o espaço desta pasta"))
                    .with_icon("icons/database.svg")
                    .with_shortcut(keys_of(Action::AnalyzeStorage)),
            );
        }
        entries
    }

    fn apply_menu_choice(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        match choice {
            Choice::Dismissed => {}
            Choice::Own(id) => {
                if let Some(command) = Command::from_id(id) {
                    self.run_command(command, window, cx);
                } else if (FIRST_TAG..FIRST_TAG + TAG_IDS).contains(&id) {
                    let tag = id - FIRST_TAG;
                    let paths = self.selected_paths();
                    super::tags::Tags::toggle(&paths, tag, cx);
                }
            }
            Choice::Verb(verb) => match verb.as_str() {
                "copy" => self.copy_selection(cx),
                "cut" => self.cut_selection(cx),
                "delete" => self.trash_selection(cx),
                "rename" => {
                    if let Some(row) = self.active_row() {
                        self.rename_at(row, window, cx);
                    }
                }
                "open" | "explore" => {
                    let folder = self
                        .selected_paths()
                        .into_iter()
                        .next()
                        .and_then(|path| {
                            self.filtered_entries.iter().find(|entry| entry.path == path).map(|entry| (**entry).clone())
                        });
                    if let Some(folder) = folder {
                        self.activate_entry(folder, window, cx);
                    }
                }
                "opencontaining" => self.open_item_location(window, cx),
                pin if crate::shell_menu::is_start_pin_verb(pin) => self.run_start_pin(pin.to_string(), cx),
                _ => {}
            },
            // The Shell may have created, moved or deleted something ("New",
            // "Send to", an archiver); the listing is read again either way.
            // Pinning to Quick access changes the sidebar as well as the
            // folder's own menu.
            Choice::Ran => {
                self.refresh_places_after_shell(window, cx);
                self.reload(cx);
            }
        }
        cx.notify();
    }

    // Pin to (or unpin from) Start, run inside explorer.exe, the only
    // process Windows lets pin (issue #55).
    fn run_start_pin(&mut self, verb: String, cx: &mut Context<Self>) {
        let Some(path) = self.selected_paths().into_iter().next() else {
            return;
        };
        let run = cx.background_spawn(async move { crate::shell_menu::run_verb_in_explorer(&path, &verb) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = run.await {
                tracing::warn!("could not pin to Start: {error}");
                this.update(cx, |pane, cx| {
                    pane.set_status(StatusLevel::Error, tf!("Não foi possível fixar no Iniciar: {error}", error = error));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    // "Open file location" run by the Shell starts the Explorer's own reveal,
    // which came back here with the folder but not the file (issue #35).
    // Done here, a shortcut's target is selected in this tab.
    fn open_item_location(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.selected_paths().into_iter().next() else {
            return;
        };
        // Reading the shortcut and asking whether its target is there are
        // disk work: a target on a share that stopped answering held the
        // window until 12/11/2026 (docs/PERFORMANCE.md, pass 19).
        let found = cx.background_spawn(async move {
            let target = crate::shell_menu::shortcut_target(&item).unwrap_or(item);
            let target_path = std::path::Path::new(&target);
            let folder = target_path
                .parent()
                .filter(|_| target_path.exists())
                .map(|folder| folder.to_string_lossy().into_owned());
            (target, folder)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (target, folder) = found.await;
            this.update_in(cx, |pane, window, cx| {
                let Some(folder) = folder else {
                    pane.set_status(StatusLevel::Error, t!("O destino do atalho não existe mais").to_string());
                    cx.notify();
                    return;
                };
                if !super::same_path(&pane.cwd, &folder) {
                    pane.change_dir(folder, window, cx);
                }
                pane.ensure_loaded(cx);
                pane.reveal(&target);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    fn run_command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::ViewList => self.set_view_mode(ViewMode::List, cx),
            Command::ViewGrid => self.set_view_mode(ViewMode::Grid, cx),
            Command::ViewTree => self.set_view_mode(ViewMode::Tree, cx),
            Command::ViewCompact => self.set_view_mode(ViewMode::Compact, cx),
            // Written to the config like the theme, so it lasts; the reload
            // that follows is what applies it.
            Command::ToggleHidden => {
                let value = if self.show_hidden { "false" } else { "true" };
                self.write_config("ui", "show_hidden", value.to_string(), cx);
            }
            Command::ToggleExtensions => self.write_config("ui","show_extensions",(!self.show_extensions).to_string(),cx),
            Command::OpenTerminalHere => {
                #[cfg(any(target_os="linux", windows))]
                self.open_native_terminal(self.cwd.clone(),cx);
            }
            Command::CompressZip => self.compress_to_zip(self.selected_paths(),cx),
            Command::ExtractHere | Command::ExtractNamed => {
                if let [path]=self.selected_paths().as_slice() {
                    self.extract_archive(path.clone(),command==Command::ExtractNamed,window,cx);
                }
            }
            Command::TogglePreview => {self.preview_visible=!self.preview_visible;super::view::panels::remember_preview_shown(self.preview_visible,cx);cx.notify();},
            Command::PrimeDrop => crate::prime_drop::open(self.selected_paths().into_iter().map(std::path::PathBuf::from).collect(), window, cx),
            Command::ThemeGlass => self.write_config("theme", "mode", "\"glass\"".into(), cx),
            Command::ThemeDark => self.write_config("theme", "mode", "\"dark\"".into(), cx),
            Command::ThemeLight => self.write_config("theme", "mode", "\"light\"".into(), cx),
            Command::ThemeSystem => self.write_config("theme", "mode", "\"system\"".into(), cx),
            Command::SortName => self.set_sort(SortKey::Name, self.sort_asc, cx),
            Command::SortType => self.set_sort(SortKey::Type, self.sort_asc, cx),
            Command::SortSize => self.set_sort(SortKey::Size, self.sort_asc, cx),
            Command::SortModified => self.set_sort(SortKey::Modified, self.sort_asc, cx),
            Command::SortCreated => self.set_sort(SortKey::Created, self.sort_asc, cx),
            Command::AnalyzeStorage => self.analyze_storage_here(cx),
            Command::AnalyzeStorageHere => {
                let here = self.cwd.clone();
                self.analyze_storage(here, cx);
            }
            Command::SortAscending => self.set_sort(self.sort_key, true, cx),
            Command::SortDescending => self.set_sort(self.sort_key, false, cx),
            Command::Refresh => self.reload(cx),
            Command::Paste => self.paste_into_cwd(window, cx),
            Command::PasteResumable => {
                #[cfg(target_os = "linux")]
                self.paste_resumable_here(cx);
            }
            Command::ResumeCopy => {
                #[cfg(target_os = "linux")]
                self.resume_copy_here(cx);
            }
            Command::NewFolder => self.create_new_folder(window, cx),
            Command::GroupNone => self.set_group_by(GroupBy::None, cx),
            Command::GroupKind => self.set_group_by(GroupBy::Kind, cx),
            Command::GroupModified => self.set_group_by(GroupBy::Modified, cx),
            Command::GroupSize => self.set_group_by(GroupBy::Size, cx),
            Command::Cut => self.cut_selection(cx),
            Command::Copy => self.copy_selection(cx),
            Command::Delete => self.trash_selection(cx),
            Command::Rename => {
                if let Some(row) = self.active_row() {
                    self.rename_at(row, window, cx);
                }
            }
            Command::NewTag => {
                // Made, put on the selection, and named in the sidebar.
                let paths = self.selected_paths();
                let name = t!("Nova tag").to_string();
                let id = super::tags::Tags::create(name.clone(), &paths, cx);
                // With the tags out of the sidebar there is no field to
                // name it in: it keeps the name, renamed from its menu later.
                if super::tags::in_sidebar() {
                    self.sidebar_visible = true;
                    self.begin_sidebar_input(super::places::SidebarInputPurpose::RenameTag(id), name, window, cx);
                } else {
                    self.set_status(super::types::StatusLevel::Info, prime_files_core::tf!("Tag {tag} criada", tag = name));
                }
            }
            Command::RemoveFromTag => {
                if let Some(tag) = super::tags::tag_of_location(&self.cwd) {
                    let paths = self.selected_paths();
                    super::tags::Tags::remove(&paths, tag, cx);
                    // The tag's list is the list of what has it.
                    self.reload(cx);
                }
            }
            Command::FitColumn
            | Command::FitAllColumns
            | Command::ColumnName
            | Command::ColumnType
            | Command::ColumnSize
            | Command::ColumnModified
            | Command::ColumnCreated
            | Command::RenameTag
            | Command::DeleteTag
            | Command::RemoveNetworkPlace
            | Command::RemoveBookmark
            | Command::MoveUp
            | Command::MoveDown
            | Command::NewBookmarkGroup
            | Command::DeleteBookmarkGroup
            | Command::ForgetRecent
            | Command::ClearRecent
            | Command::HideSection
            | Command::NewGroupWithPlace
            | Command::MoreOptions => {}
            Command::CopyPath => self.copy_paths_as_text(cx),
            Command::ConvertWithFilee => self.convert_selection_with_filee(cx),
            Command::UndoTrash => self.undo_trash(cx),
            Command::Redo => self.redo(cx),
            Command::RestoreFromBin => self.restore_from_recycle_bin(cx),
            Command::PurgeFromBin => self.purge_from_recycle_bin(cx),
            Command::EmptyBin => self.empty_recycle_bin(cx),
            Command::OpenInNewTab => self.open_selection_in_new_tab(cx),
            Command::Properties => self.show_selection_properties(cx),
            Command::Customize => window.dispatch_action(
                prime_files_ui::components::layout::unified_toolbar::AccountMenuAction::boxed(
                    prime_files_ui::components::layout::unified_toolbar::AccountMenuCommand::Menu,
                ),
                cx,
            ),
            Command::OpenCommandPrompt => self.open_in(OpenIn::CommandPrompt, cx),
            Command::OpenPowerShell => self.open_in(OpenIn::PowerShell, cx),
            Command::OpenWindowsTerminal => self.open_in(OpenIn::WindowsTerminal, cx),
            Command::OpenFileExplorer => self.open_in(OpenIn::FileExplorer, cx),
        }
    }

    pub(super) fn write_config(&mut self, section: &'static str, key: &'static str, value: String, cx: &mut Context<Self>) {
        let path = config::paths::config_file();
        let write = cx.background_spawn(async move { config::set_value(&path, section, key, &value) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            if let Err(error) = write.await {
                this.update(cx, |pane, cx| {
                    pane.set_status(
                        StatusLevel::Error,
                        tf!("Não foi possível salvar {section}.{key}: {error}", section = section, key = key, error = error),
                    );
                    cx.notify();
                })
                .log_err();
            }
        })
        .detach();
    }
}

// "Copiar (Ctrl+C)", with whatever keys the command has now.
fn labelled(label: &str, action: Action) -> &'static str {
    interned(prime_files_core::shortcuts::with_keys(label, action))
}

// The row on top of a file's menu, in the order `[menu] quick` lists it.
fn quick_actions(ids: &[String]) -> Vec<QuickAction> {
    ids.iter()
        .filter_map(|id| {
            let (_, icon) = menu_entry_info(id)?;
            let (command, label) = match id.as_str() {
                "cut" => (Command::Cut, labelled(t!("Recortar"), Action::Cut)),
                "copy" => (Command::Copy, labelled(t!("Copiar"), Action::Copy)),
                "copy_path" => (Command::CopyPath, labelled(t!("Copiar como caminho"), Action::CopyPath)),
                "rename" => (Command::Rename, labelled(t!("Renomear"), Action::Rename)),
                "delete" => (Command::Delete, labelled(t!("Excluir"), Action::Trash)),
                "new_tab" => (Command::OpenInNewTab, t!("Abrir em nova aba")),
                "properties" => (Command::Properties, t!("Propriedades")),
                _ => return None,
            };
            Some(QuickAction { id: command as u32, icon, label })
        })
        .collect()
}

// Reads the Shell submenu at `path` if it has not been yet, leaving out the
// Windows entries the person hid.
fn fill_pending(menu: &mut OpenMenu, path: &[usize]) {
    let Some((&last, parents)) = path.split_last() else {
        return;
    };
    let mut items = &mut menu.items;
    for &index in parents {
        match items.get_mut(index).map(|item| &mut item.kind) {
            Some(shell_menu::ItemKind::Submenu(children)) => items = children,
            _ => return,
        }
    }
    let Some(item) = items.get_mut(last) else {
        return;
    };
    let shell_menu::ItemKind::Pending { menu: handle, position } = item.kind else {
        return;
    };
    let Some(session) = menu.session.as_ref() else {
        return;
    };
    let hidden = menu_config().hidden;
    let mut children = shell_menu::fill_submenu(session, handle, position);
    for child in &mut children {
        child.from_windows = !matches!(child.kind, shell_menu::ItemKind::Separator);
    }
    children.retain(|child| !(child.from_windows && hidden.iter().any(|label| *label == child.label)));
    item.kind = shell_menu::ItemKind::Submenu(shell_menu::tidy(children));
}

// Whether a drawn entry came from Windows (or a program's Shell extension)
// rather than from Prime Files: those are the ones a person may hide. Submenus
// carry no id, so Prime Files's own are told apart by their labels.
fn is_windows_entry(item: &MenuItem, own_labels: &[String]) -> bool {
    match item.kind {
        shell_menu::ItemKind::Separator => false,
        shell_menu::ItemKind::Submenu(_) => !own_labels.iter().any(|label| *label == item.label),
        shell_menu::ItemKind::Pending { .. } => true,
        _ => item.id >= 0x1000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_menu_does_not_require_a_windows_handle_or_offer_shell_only_commands() {
        assert_eq!(menu_parent_handle(None,false),Some(0));
        assert_eq!(menu_parent_handle(None,true),None);
        assert_eq!(menu_parent_handle(Some(42),true),Some(42));
        let rows=vec![Entry::command(Command::PasteResumable as u32,"Paste with resume"),
            Entry::command(Command::MoreOptions as u32,"Classic"),
            Entry::submenu("Windows programs",vec![Entry::command(Command::OpenPowerShell as u32,"PowerShell")])];
        assert_eq!(portable_entries(rows.clone(),true).len(),3);
        let portable=portable_entries(rows,false);
        assert_eq!(portable.len(),1);
        assert_eq!(portable[0].label(),Some("Paste with resume"));
    }

    #[test]
    fn command_ids_round_trip_and_stay_below_the_shell_range() {
        for command in Command::ALL {
            assert_eq!(Command::from_id(command as u32), Some(command));
            assert!((command as u32) < 0x1000);
        }
        assert_eq!(Command::from_id(0), None);
    }
}


fn archive_compressible(paths:&[String])->bool {
    let sources=paths.iter().map(std::path::PathBuf::from).collect::<Vec<_>>();
    super::archive_create::selection_parent(&sources).is_some()
}
fn archive_extractable(path:&str)->bool {
    std::path::Path::new(path).is_absolute() &&
        (std::path::Path::new(path).extension().is_some_and(|ext|ext.eq_ignore_ascii_case("zip"))
        || super::preview_listing::is_other_archive(path))
}
impl ExplorerPane {
    fn compress_to_zip(&mut self,paths:Vec<String>,cx:&mut Context<Self>) {
        if !archive_compressible(&paths) {return;}
        self.set_status(StatusLevel::Info,t!("Compactando para ZIP…"));
        let sources=paths.into_iter().map(std::path::PathBuf::from).collect::<Vec<_>>();
        self.run_compression_op(t!("Compactação concluída").to_string(),cx,move||{
            let mut report=super::file_ops::OpReport::default();
            let landed=match super::preview_listing::compress_selected_to_zip(&sources) {
                Ok(path)=>vec![path],
                Err(error)=>{
                    if error=="Compression cancelled" {report.cancelled_one();} else {report.failed(error);}
                    Vec::new()
                }
            };
            (report,landed)
        });
        cx.notify();
    }
    fn extract_archive(&mut self,path:String,named:bool,window:&mut Window,cx:&mut Context<Self>) {
        self.extract_archive_attempt(path,named,None,window,cx);
    }

    fn extract_archive_attempt(
        &mut self,path:String,named:bool,secret:Option<zeroize::Zeroizing<Vec<u8>>>,
        window:&mut Window,cx:&mut Context<Self>,
    ) {
        if !archive_extractable(&path) {return;}
        self.set_status(StatusLevel::Info,t!("Extraindo arquivo compactado…"));
        let quiet=self.begin_own_operation();
        let archive=path.clone();
        let encrypted=secret.is_some();
        let done=std::rc::Rc::new(std::cell::Cell::new(false));
        if encrypted {
            let done=done.clone();
            cx.spawn(async move |this:WeakEntity<Self>,cx:&mut gpui::AsyncApp| {
                while !done.get() {
                    cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
                    if done.get() {break;}
                    if this.update(cx,|_,cx|cx.notify()).is_err(){break;}
                }
            }).detach();
        }
        let task=cx.background_spawn(async move {
            super::preview_listing::extract_archive_with_password(
                std::path::Path::new(&archive),named,secret.as_deref().map(|bytes|bytes.as_slice()),
            )
        });
        cx.spawn_in(window,async move |this,cx| {
            let result=task.await;
            done.set(true);
            this.update_in(cx,|pane,window,cx| {
                drop(quiet);
                pane.reload(cx);
                pane.refresh_preview_listing(cx);
                match result {
                    Err(error) if error==super::archive_password::REQUIRED || error==super::archive_password::REJECTED => {
                        let retry=error==super::archive_password::REJECTED;
                        pane.prompt_archive_password(path,named,retry,window,cx);
                    }
                    other=>{
                        let mut report=super::file_ops::OpReport::default();
                        if let Err(error)=other {
                            if error=="Extraction cancelled"{report.cancelled_one();}else{report.failed(error);}
                        }
                        let (level,text)=report.footer(1,t!("Extração concluída"));
                        pane.set_status(level,text);
                    }
                }
                cx.notify();
            }).log_err();
        }).detach();
        cx.notify();
    }

    fn prompt_archive_password(
        &mut self,path:String,named:bool,retry:bool,window:&mut Window,cx:&mut Context<Self>,
    ) {
        use gpui::{ParentElement as _, Styled as _};
        use gpui_component::{Sizable as _,WindowExt as _};
        use gpui_component::input::{Input,InputState};
        use gpui_component::dialog::DialogButtonProps;
        let input=cx.new(|cx|InputState::new(window,cx).masked(true).placeholder(t!("Senha do arquivo")));
        let weak=cx.entity().downgrade();
        let submitted=std::rc::Rc::new(std::cell::Cell::new(false));
        self.set_status(StatusLevel::Info,t!("Senha do arquivo necessária"));
        window.open_dialog(cx,move |dialog,_window,_cx| {
            let read_input=input.clone();
            let clear_input=input.clone();
            let submit= submitted.clone();
            let closed=submitted.clone();
            let launch=weak.clone();
            let cancel=weak.clone();
            let path=path.clone();
            dialog.confirm()
                .title(t!("Senha do arquivo necessária"))
                .button_props(DialogButtonProps::default().ok_text(t!("Extrair")))
                .child(
                    // Keep the field in a definite, full-width column. A wrapped
                    // retry message must not leave the percentage-sized editor
                    // with only its intrinsic padding width.
                    gpui::div().w_full().flex().flex_col().gap_2()
                        .child(if retry {t!("Senha incorreta ou arquivo criptografado danificado. Tente novamente.")}else{t!("Digite a senha para extrair o arquivo.")})
                        .child(Input::new(&input).small().w_full().min_w(gpui::px(240.0)).flex_shrink_0())
                )
                .on_ok(move |_,window,cx| {
                    let value=read_input.read(cx).value();
                    // A fresh dialog per attempt; no persistent input, no
                    // log or command argument. Clear widget before starting
                    // the worker, which drops the zeroized password bytes.
                    let secret=zeroize::Zeroizing::new(value.as_bytes().to_vec());
                    drop(value);
                    read_input.update(cx,|input,cx|input.set_value("",window,cx));
                    submit.set(true);
                    launch.update(cx,|pane,cx|pane.extract_archive_attempt(
                        path.clone(),named,Some(secret),window,cx
                    )).log_err();
                    true
                })
                .on_close(move |_,window,cx| {
                    clear_input.update(cx,|input,cx|input.set_value("",window,cx));
                    if !closed.get() {
                        cancel.update(cx,|pane,cx|{
                            pane.set_status(StatusLevel::Info,t!("Extração cancelada"));
                            cx.notify();
                        }).log_err();
                    }
                })
        });
        cx.notify();
    }
}
