//! What the explorer's shortcuts run, and the "open this folder in another
//! program" commands of the header's menu.
//!
//! The key handler in `view.rs` asks `prime_files_core::shortcuts` which command a
//! key press means and hands it here; the keys themselves live in the
//! shortcut table and `[keybindings]`, never in this file.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{AppContext, Context, Window};
use prime_files_core::shortcuts::Action;
use prime_files_core::telemetry::LogErr;
use prime_files_core::tf;

use super::ExplorerPane;
use super::types::StatusLevel;

/// A program the header's menu opens the folder in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenIn {
    CommandPrompt,
    PowerShell,
    WindowsTerminal,
    FileExplorer,
    #[cfg(target_os="linux")]
    NativeTerminal,
}

impl ExplorerPane {
    /// Runs the command a shortcut stands for. Returns false for the ones
    /// the page answers through gpui's actions (tabs, panes), so the key
    /// goes on to them.
    pub(crate) fn run_shortcut(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // In the Recycle Bin, Delete would send the items' own files to the
        // Bin again, and Shift+Delete leave the Bin's records behind; both go
        // through its menu, as Restore does.
        if super::recycle_bin::is_recycle_bin(&self.cwd)
            && matches!(action, Action::Trash | Action::DeletePermanently | Action::Rename | Action::Cut | Action::Paste)
        {
            self.set_status(
                super::types::StatusLevel::Info,
                prime_files_core::t!("Na Lixeira, use o botão direito: Restaurar ou Excluir para sempre.").to_string(),
            );
            cx.notify();
            return true;
        }
        // The zoom keys zoom the analysis, not the listing behind it.
        if let Some(storage) = self.storage.clone()
            && matches!(action, Action::ZoomIn | Action::ZoomOut | Action::ZoomReset)
        {
            storage.update(cx, |storage, cx| storage.zoom_key(action, cx));
            return true;
        }
        // Delete sends the analysis's selected row away instead.
        if let Some(storage) = self.storage.clone()
            && action == Action::Trash
        {
            storage.update(cx, |storage, cx| storage.delete_selected(cx));
            return true;
        }
        // Over the storage analysis the selection is the hidden listing's:
        // copying, renaming or deleting it would touch files nobody sees.
        if self.storage.is_some()
            && matches!(
                action,
                Action::Copy
                    | Action::CopyPath
                    | Action::ConvertWithFilee
                    | Action::Cut
                    | Action::Paste
                    | Action::Rename
                    | Action::Trash
                    | Action::Undo
                    | Action::Redo
                    | Action::DeletePermanently
                    | Action::NewFolder
                    | Action::SelectAll
                    | Action::Properties
                    | Action::Tag1
                    | Action::Tag2
                    | Action::Tag3
                    | Action::Tag4
                    | Action::Tag5
                    | Action::Tag6
                    | Action::Tag7
                    | Action::TagsClear
            )
        {
            return true;
        }
        if self.run_preview_shortcut(action, window, cx) {
            return true;
        }
        match action {
            Action::Copy => self.copy_selection(cx),
            Action::CopyPath => self.copy_paths_as_text(cx),
            Action::ConvertWithFilee => self.convert_selection_with_filee(cx),
            Action::Cut => self.cut_selection(cx),
            Action::Paste => self.paste_into_cwd(window, cx),
            Action::Rename => {
                if let Some(index) = self.active_row() {
                    self.rename_at(index, window, cx);
                }
            }
            Action::Refresh => {
                self.forget_folder_covers();
                self.reload(cx)
            }
            Action::Trash => self.trash_selection(cx),
            Action::Undo => self.undo_trash(cx),
            Action::Redo => self.redo(cx),
            Action::DeletePermanently => self.request_permanent_delete(window, cx),
            Action::NewFolder => self.create_new_folder(window, cx),
            Action::GoUp => self.go_up(window, cx),
            Action::Back => self.go_back(window, cx),
            Action::Forward => self.go_forward(window, cx),
            Action::Properties => self.show_selection_properties(cx),
            Action::EditPath => self.begin_path_edit(window, cx),
            Action::SelectAll => {
                self.select_all();
                cx.notify();
            }
            Action::SearchSubfolders => self.set_quick_recursive(true, window, cx),
            Action::SearchEverything => {
                let on = !self.everything_on();
                self.set_everything(on, cx);
                self.focus_quick_input(None, window, cx);
            }
            Action::SearchIndex => self.toggle_search(window, cx),
            Action::FilterBar => self.toggle_filter_bar(cx),
            Action::AnalyzeStorage => self.analyze_storage_here(cx),
            Action::ZoomIn => {
                self.zoom_to(super::zoom::step(self.zoom_target, super::zoom::STEP), cx);
                self.flash_zoom_menu(cx);
            }
            Action::ZoomOut => {
                self.zoom_to(super::zoom::step(self.zoom_target, -super::zoom::STEP), cx);
                self.flash_zoom_menu(cx);
            }
            Action::ZoomReset => {
                self.zoom_to(super::zoom::DEFAULT_GRID, cx);
                self.flash_zoom_menu(cx);
            }
            Action::OpenCommandPrompt => self.open_in(OpenIn::CommandPrompt, cx),
            Action::OpenPowerShell => self.open_in(OpenIn::PowerShell, cx),
            Action::OpenFileExplorer => self.open_in(OpenIn::FileExplorer, cx),
            Action::Tag1
            | Action::Tag2
            | Action::Tag3
            | Action::Tag4
            | Action::Tag5
            | Action::Tag6
            | Action::Tag7 => {
                let paths = self.selected_paths();
                let tag = action.tag_index().and_then(|index| super::tags::Tags::nth(index, cx));
                match tag {
                    Some(tag) if !paths.is_empty() => {
                        let on = !super::tags::Tags::all_have(&paths, tag.id, cx);
                        super::tags::Tags::toggle(&paths, tag.id, cx);
                        let text = if on {
                            prime_files_core::tf!("Tag {tag} posta", tag = tag.name)
                        } else {
                            prime_files_core::tf!("Tag {tag} tirada", tag = tag.name)
                        };
                        self.set_status(super::types::StatusLevel::Info, text);
                    }
                    Some(_) => {}
                    None => self.set_status(
                        super::types::StatusLevel::Info,
                        prime_files_core::t!("Não há tag nessa posição").to_string(),
                    ),
                }
                cx.notify();
            }
            Action::TagsClear => {
                let paths = self.selected_paths();
                if !paths.is_empty() {
                    super::tags::Tags::clear(&paths, cx);
                    self.set_status(super::types::StatusLevel::Info, prime_files_core::t!("Tags tiradas").to_string());
                    cx.notify();
                }
            }
            Action::NewTab
            | Action::DuplicateTab
            | Action::GoTo
            | Action::CloseTab
            | Action::SplitVertical
            | Action::SplitHorizontal
            | Action::FocusPane1
            | Action::FocusPane2
            | Action::NextPane
            | Action::PreviousPane
            | Action::ToggleSidebar
            | Action::ToggleTerminal => return false,
        }
        true
    }

    /// Shows the zoom menu for a moment after the zoom changed by wheel or
    /// key, so the slider says where it went, as File Pilot does. A menu
    /// opened by a click stays until a click elsewhere; one shown this way
    /// goes away by itself unless the mouse is on it.
    pub(crate) fn flash_zoom_menu(&mut self, cx: &mut Context<Self>) {
        if self.zoom_menu_open && self.zoom_menu_flash.is_none() {
            return;
        }
        self.zoom_menu_open = true;
        // Replacing the task drops the previous timer: the menu stays while
        // the wheel keeps turning.
        self.zoom_menu_flash = Some(cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
            cx.background_executor().timer(Duration::from_millis(1300)).await;
            this.update(cx, |pane, cx| {
                if pane.zoom_menu_hovered || pane.zoom_dragging {
                    // Taken over by the mouse: it closes like a clicked menu.
                    pane.zoom_menu_flash = None;
                    return;
                }
                pane.zoom_menu_open = false;
                pane.zoom_menu_flash = None;
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }

    /// The folder on screen as a place a program can start in: This PC has
    /// none, so programs other than Explorer start in the home folder.
    ///
    /// Told by the address, not by the disk: the folder is on screen, and
    /// asking `is_dir()` of one on a share that stopped answering froze the
    /// window for 21 s (`docs/PERFORMANCE.md`, pass 13). This PC, Network,
    /// a tag and the other shell places are no path, nor is a server's list
    /// of shares.
    fn folder_for_programs(&self) -> PathBuf {
        let cwd = PathBuf::from(&self.cwd);
        if cwd.is_absolute() && !super::network::is_server(&self.cwd) {
            cwd
        } else {
            #[cfg(windows)]
            {std::env::var_os("USERPROFILE").map_or_else(|| PathBuf::from("C:\\"), PathBuf::from)}
            #[cfg(not(windows))]
            {dirs::home_dir().unwrap_or_else(||PathBuf::from("/"))}
        }
    }

    /// The main terminal control opens the OS terminal in the current folder.
    /// Virtual locations use the same home-folder resolution as Open in.
    #[cfg(any(target_os="linux", windows))]
    pub(crate) fn open_current_native_terminal(&mut self, cx:&mut Context<Self>) {
        let folder=self.folder_for_programs();
        self.open_native_terminal(folder.to_string_lossy().into_owned(),cx);
    }

    #[cfg(target_os="linux")]
    pub(crate) fn open_native_terminal(&mut self, path:String,cx:&mut Context<Self>) {
        self.open_in_menu=false;
        let task=cx.background_spawn(async move {
            let directory=std::path::Path::new(&path);
            if !directory.is_absolute() || !directory.is_dir(){return Err("Not a local folder".to_string());}
            let emulator=std::fs::canonicalize("/usr/bin/x-terminal-emulator").ok()
                .and_then(|p|p.file_name().map(|n|n.to_string_lossy().into_owned())).unwrap_or_default();
            let plan=super::machine_nav::terminal_launch(directory,&emulator).ok_or("Invalid terminal directory".to_string())?;
            std::process::Command::new(plan.program).args(plan.args).current_dir(plan.directory).spawn().map(drop).map_err(|e|e.to_string())
        });
        cx.spawn(async move|this,cx|{
            let outcome=task.await;
            this.update(cx,|pane,cx| {
                if let Err(e)=outcome{pane.set_status(StatusLevel::Error,format!("Could not open terminal: {e}"));}
                cx.notify();
            }).log_err();
        }).detach();
    }

    #[cfg(windows)]
    pub(crate) fn open_native_terminal(&mut self,path:String,cx:&mut Context<Self>) {
        self.open_in_menu=false;
        let task=cx.background_spawn(async move {
            let folder=std::path::Path::new(&path);
            if !folder.is_absolute() || !folder.is_dir() {return Err("Not a local folder".to_string());}
            if has_windows_terminal() {
                if let Some(alias)=std::env::var_os("LOCALAPPDATA").map(|p|PathBuf::from(p).join("Microsoft").join("WindowsApps").join("wt.exe")) {
                    if std::process::Command::new(alias).arg("-d").arg(folder).current_dir(folder).spawn().is_ok() {return Ok(());}
                }
            }
            let cmd=std::env::var_os("SystemRoot").map(|p|PathBuf::from(p).join("System32").join("cmd.exe")).ok_or("SystemRoot unavailable".to_string())?;
            console(std::process::Command::new(cmd).arg("/K"),folder).map_err(|e|e.to_string())
        });
        cx.spawn(async move|this,cx|{
            let outcome=task.await;
            this.update(cx,|pane,cx|{
                if let Err(e)=outcome {pane.set_status(StatusLevel::Error,format!("Could not open terminal: {e}"));}
                cx.notify();
            }).log_err();
        }).detach();
    }

    /// Opens the folder on screen in `program`, in a window of its own.
    pub(crate) fn open_in(&mut self, program: OpenIn, cx: &mut Context<Self>) {
        self.open_in_menu = false;
        let folder = self.folder_for_programs();
        let outcome = match program {
            OpenIn::FileExplorer => {
                // Explorer takes This PC by its shell name too.
                let target = if self.cwd.starts_with("::") {
                    std::ffi::OsString::from(&self.cwd)
                } else {
                    folder.as_os_str().to_owned()
                };
                crate::reveal::leave_next_explorer_window();
                #[cfg(windows)]
                {std::process::Command::new("explorer.exe").arg(target).spawn().map(drop)}
                #[cfg(not(windows))]
                {std::process::Command::new("xdg-open").arg(target).spawn().map(drop)}
            }
            OpenIn::CommandPrompt => console(std::process::Command::new("cmd.exe").arg("/K"), &folder),
            OpenIn::PowerShell => {
                let mut command = std::process::Command::new(powershell());
                command.args(["-NoExit", "-NoLogo"]);
                console(&mut command, &folder)
            }
            OpenIn::WindowsTerminal => std::process::Command::new("wt.exe").arg("-d").arg(&folder).spawn().map(drop),
            #[cfg(target_os="linux")]
            OpenIn::NativeTerminal => {self.open_native_terminal(folder.to_string_lossy().into_owned(),cx); return;}

        };
        if let Err(error) = outcome {
            self.set_status(StatusLevel::Error, tf!("Não foi possível abrir o programa: {error}", error = error));
        }
        cx.notify();
    }
}

// Starts a console program in a console window of its own: Prime Files has
// none to lend it.
fn console(command: &mut std::process::Command, folder: &std::path::Path) -> std::io::Result<()> {
    command.current_dir(folder);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        command.creation_flags(CREATE_NEW_CONSOLE);
    }
    command.spawn().map(drop)
}

/// PowerShell 7 when installed, Windows PowerShell otherwise, as the
/// terminal panel picks.
fn powershell() -> PathBuf {
    let installed = std::env::var_os("ProgramFiles")
        .map(|folder| PathBuf::from(folder).join("PowerShell").join("7").join("pwsh.exe"))
        .filter(|path| path.is_file());
    installed.unwrap_or_else(|| PathBuf::from("powershell.exe"))
}

/// A `&'static str` for text built at run time, for the menus whose
/// entries hold static text. Each distinct text is kept once: a handful of
/// labels and key names, however often the menus open.
pub(crate) fn interned(text: String) -> &'static str {
    static SEEN: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(kept) = seen.iter().find(|kept| **kept == text) {
        return kept;
    }
    let kept: &'static str = Box::leak(text.into_boxed_str());
    seen.push(kept);
    kept
}

/// The keys of `action`, as a menu entry shows them; empty when it has none.
pub(crate) fn keys_of(action: Action) -> &'static str {
    prime_files_core::shortcuts::display(action).map_or("", interned)
}

/// Whether Windows Terminal is there to offer.
pub(crate) fn has_windows_terminal() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| {
        std::env::var_os("LOCALAPPDATA")
            .map(|folder| PathBuf::from(folder).join("Microsoft").join("WindowsApps").join("wt.exe"))
            .is_some_and(|path| path.exists())
    })
}

/// How long a revealed file glows.
const GLOW: std::time::Duration = std::time::Duration::from_millis(3000);

impl ExplorerPane {
    /// Whether a revealed file is still glowing, so the listing keeps drawing
    /// frames; forgets it once the glow is over.
    pub(crate) fn tick_reveal_glow(&mut self) -> bool {
        match &self.reveal_highlight {
            Some((_, since)) if since.elapsed() < GLOW => true,
            Some(_) => {
                self.reveal_highlight = None;
                false
            }
            None => false,
        }
    }

    /// A glow over the entry for `path` when it is the file just revealed:
    /// an outline and a wash in the accent colour that pulse twice and fade.
    /// Drawn over the entry without taking its clicks.
    pub(crate) fn reveal_glow(&self, path: &str) -> Option<gpui::AnyElement> {
        use gpui::{Hsla, IntoElement as _, Styled as _, div, px, rgb};
        let (revealed, since) = self.reveal_highlight.as_ref()?;
        if !super::same_path(revealed, path) {
            return None;
        }
        let t = since.elapsed().as_secs_f32() / GLOW.as_secs_f32();
        if t >= 1.0 {
            return None;
        }
        // Three pulses on a fade: bright at once, gone by the end. Strong
        // enough to read over the selection, which is the accent already.
        let pulse = 0.5 + 0.5 * (t * std::f32::consts::TAU * 3.0).cos();
        let strength = (1.0 - t).powf(1.2) * pulse;
        let mut wash: Hsla = rgb(prime_files_ui::theme::theme::accent()).into();
        let mut outline: Hsla = rgb(prime_files_ui::theme::theme::accent_hover()).into();
        wash.a = 0.5 * strength;
        outline.a = strength.min(1.0);
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .rounded(px(6.0))
                .bg(wash)
                .border_3()
                .border_color(outline)
                .into_any_element(),
        )
    }
}
