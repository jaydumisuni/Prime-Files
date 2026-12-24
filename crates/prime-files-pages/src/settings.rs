//! The settings page: the parts of `config.toml` that make sense to change
//! with the mouse, plus the shortcut list and the file itself.
//!
//! The page never applies a setting on its own. Every choice is written to
//! `config.toml` (keeping the user's comments, see `config::set_value`) and
//! the hot-reload watcher applies it as if the file had been edited by hand,
//! so there is one path from a setting to the window and the file stays the
//! single source of truth. The root hands the page each config it applies.
//!
//! Every section is built as data (groups of rows: name, explanation,
//! control) before it is drawn. That is what lets the search field at the top
//! show matching rows from every section at once, and what keeps the layout
//! decisions — side list or tabs on top, control beside or under its text —
//! in one place that follows the window's width.
//!
//! The sections are one long column, not pages: scrolling down runs from one
//! into the next, and the side list lights up the one under the top of the
//! view. Picking a section there glides the column to it.

use gpui::{
    AnyElement, Context, Div, ElementId, Entity, FocusHandle, KeyDownEvent, Render, SharedString, Stateful, Window,
    div, prelude::*, px, rgb,
};
use gpui_component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_component::input::{Input, InputState};
use gpui_component::{Icon, Sizable as _};
use prime_files_core::config::{self, Config, DockSide, NewTabMode, OpenFromOtherApps, SortOrder, SplitDirection, ThemeMode};
use prime_files_core::i18n::{self, Lang, tr};
use prime_files_core::telemetry::LogErr;
use prime_files_core::shortcuts::{self, Action, Chord};
use prime_files_core::{k, t, tf};
use prime_files_ui::theme::theme;

// The live previews: layout, compact mode, the file menu, sounds on hover.
#[path = "settings_preview.rs"]
pub(crate) mod preview;

/// The sections of the settings page, in the order the side list shows them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingsSection {
    /// Language, tabs and panes.
    General,
    /// Theme, accent colour and how the listing moves.
    Appearance,
    /// Compact mode: hiding the bars.
    Compact,
    /// The sidebar: its style, groups and how it looks.
    Sidebar,
    /// What a folder shows and in which order.
    Files,
    /// The file menu: what it shows and in which order.
    Menu,
    /// Sounds and videos: hover playback, preview, waveforms.
    Media,
    /// The whole-computer search.
    Search,
    /// Opening folders from Windows and other programs here.
    Integrations,
    /// The keyboard shortcuts, for reference.
    Shortcuts,
    /// Version, updates and the config file itself.
    About,
}

impl SettingsSection {
    /// Every section, in the side list's order.
    const ALL: [Self; 11] = [
        Self::General,
        Self::Appearance,
        Self::Compact,
        Self::Sidebar,
        Self::Files,
        Self::Menu,
        Self::Media,
        Self::Search,
        Self::Integrations,
        Self::Shortcuts,
        Self::About,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::General => t!("Geral"),
            Self::Appearance => t!("Aparência"),
            Self::Compact => t!("Modo compacto"),
            Self::Sidebar => t!("Barra lateral"),
            Self::Files => t!("Arquivos e pastas"),
            Self::Menu => t!("Menu do botão direito"),
            Self::Media => t!("Mídia"),
            Self::Search => t!("Busca"),
            Self::Integrations => t!("Integração com o Windows"),
            Self::Shortcuts => t!("Atalhos"),
            Self::About => t!("Sobre"),
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::General => t!("Idioma, abas e painéis."),
            Self::Appearance => t!("Tema, cores e como a lista se move."),
            Self::Compact => t!("Esconda as barras e deixe só os arquivos na tela."),
            Self::Sidebar => t!("O estilo da barra lateral, o que ela lista e como aparece."),
            Self::Files => t!("O que aparece em cada pasta e em que ordem."),
            Self::Menu => t!("Escolha o que aparece ao clicar com o botão direito num arquivo, e em que ordem."),
            Self::Media => t!("Áudio e vídeo: ouvir passando o mouse, tocar no visualizador e ver a forma de onda."),
            Self::Search => t!("Encontrar qualquer arquivo do computador pelo nome."),
            Self::Integrations => t!("Abrir no Prime Files as pastas do Windows e de outros programas."),
            Self::Shortcuts => t!("Mude as teclas de cada comando do explorador."),
            Self::About => t!("Versão, atualizações e o arquivo de configuração."),
        }
    }

    // SVGs in prime-files-ui's assets: an `IconName` without its file logs an
    // error on every frame.
    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::General => "icons/settings.svg",
            Self::Appearance => "icons/palette.svg",
            Self::Compact => "icons/layout-dashboard.svg",
            Self::Sidebar => "icons/list-tree.svg",
            Self::Files => "icons/folder-open.svg",
            Self::Menu => "icons/menu-square.svg",
            Self::Media => "icons/music.svg",
            Self::Search => "icons/search.svg",
            Self::Integrations => "icons/app-window.svg",
            Self::Shortcuts => "icons/case-sensitive.svg",
            Self::About => "icons/info.svg",
        }
    }
}

// Portuguese names for the accents `theme::NAMED_ACCENTS` knows, same order.
pub(crate) const ACCENT_LABELS: &[&str] = &[
    "Prime",
    k!("Laranja"),
    k!("Amarelo"),
    k!("Lima"),
    k!("Verde"),
    k!("Verde-água"),
    k!("Ciano"),
    k!("Azul"),
    k!("Índigo"),
    k!("Roxo"),
    k!("Magenta"),
    k!("Rosa"),
    k!("Vermelho"),
    k!("Marrom"),
    k!("Cinza"),
];

// Keys that are not commands of the shortcut table: typing filters, Enter
// opens, the wheel zooms. Listed beside the editable ones so the page still
// tells everything the explorer answers to.
const FIXED_KEYS: &[(&str, &str)] = &[
    (k!("Qualquer letra"), k!("Filtrar a pasta atual")),
    ("Enter", k!("Abrir no programa padrão")),
    ("Esc", k!("Limpar a seleção ou o filtro")),
    (k!("Ctrl+roda do mouse"), k!("Zoom contínuo")),
    ("Ctrl+K", k!("Abrir o lançador")),
    (k!("Espaço"), k!("Visualização rápida")),
    (k!("Botões laterais do mouse"), k!("Voltar e avançar")),
];

// What picking an option of a control does.
#[derive(Clone)]
enum Pick {
    // Writes the value (already in TOML form) to `[section] key`.
    Config(&'static str, &'static str, SharedString),
    // Takes folders over from Explorer, or gives them back.
    DefaultExplorer(bool),
    // Makes Listary open folders here, or in Explorer again.
    Listary(bool),
    // Waits for the next key press to become this command's shortcut.
    RecordShortcut(Action),
    // Waits for the next key press to become the quick search's shortcut.
    RecordQuickShortcut,
    // Leaves the command without a shortcut.
    ClearShortcut(Action),
    // Gives the command its built-in keys back.
    ResetShortcut(Action),
    // Gives every command its built-in keys back.
    ResetAllShortcuts,
    // Starts Prime Files minimized at sign-in, or stops it.
    StartWithWindows(bool),
    // Writes a whole file-menu arrangement: its row of icons and its items.
    MenuPreset(Vec<&'static str>, Vec<&'static str>),
    // Takes `[section] key` out of the file, so what it falls back to
    // applies (a sidebar part goes back to its style's).
    Unset(&'static str, &'static str),
    // Picks a sidebar style and takes the parts set by hand out, so the
    // style shows whole.
    SidebarStyle(config::SidebarStyle),
}

// One setting: its name, what it does, and the control that changes it.
struct Row {
    label: &'static str,
    hint: Option<SharedString>,
    control: AnyElement,
    // Writes the default back; `Some` only while the value differs from it.
    reset: Option<Pick>,
    // The control is laid out under the text even when there is room beside
    // it: a row of colours or of many chips reads badly squeezed to the side.
    wide: bool,
    // The whole story, behind a "?" by the name: the row itself keeps one
    // short line (the owner wants little text in view).
    more: Option<SharedString>,
}

impl Row {
    fn new(label: &'static str, hint: Option<SharedString>, control: impl IntoElement) -> Self {
        Self { label, hint, control: control.into_any_element(), reset: None, wide: false, more: None }
    }

    fn hint(label: &'static str, hint: impl Into<SharedString>, control: impl IntoElement) -> Self {
        Self::new(label, Some(hint.into()), control)
    }

    fn wide(mut self) -> Self {
        self.wide = true;
        self
    }

    fn more(mut self, text: impl Into<SharedString>) -> Self {
        self.more = Some(text.into());
        self
    }

    // A reset that takes `[section] key` out of the file, offered while it
    // is `set` there.
    fn unset(mut self, (section, key): (&'static str, &'static str), set: bool) -> Self {
        if set {
            self.reset = Some(Pick::Unset(section, key));
        }
        self
    }

    // A reset to `default` (TOML) for `[section] key`, offered when `current`
    // is not already it.
    fn reset(mut self, (section, key): (&'static str, &'static str), is_default: bool, default: &'static str) -> Self {
        if !is_default {
            self.reset = Some(Pick::Config(section, key, SharedString::from(default)));
        }
        self
    }
}

// The "?" by a row's name: its explanation, wrapped, while the pointer is on it.
fn more_mark(label: &'static str, text: SharedString) -> Stateful<Div> {
    div()
        .id(ElementId::Name(SharedString::from(format!("more-{label}"))))
        .size(px(16.0))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(rgb(theme::border()))
        .text_size(px(10.0))
        .text_color(rgb(theme::muted()))
        .hover(|style| style.text_color(rgb(theme::fg())).border_color(rgb(theme::fg_secondary())))
        .child("?")
        .tooltip(move |window, cx| {
            let text = text.clone();
            gpui_component::tooltip::Tooltip::element(move |_, _| {
                div().max_w(px(340.0)).py(px(4.0)).text_xs().line_height(px(17.0)).child(text.clone())
            })
            .build(window, cx)
        })
}

// A card of rows under an optional heading.
struct Group {
    title: Option<&'static str>,
    rows: Vec<Row>,
    // Drawn beside the rows (above them in a narrow window): a preview
    // that follows every row of the group, as the sidebar's.
    aside: Option<AnyElement>,
}

impl Group {
    fn new(rows: Vec<Row>) -> Self {
        Self { title: None, rows, aside: None }
    }

    fn titled(title: &'static str, rows: Vec<Row>) -> Self {
        Self { title: Some(title), rows, aside: None }
    }

    fn aside(mut self, element: impl IntoElement) -> Self {
        self.aside = Some(element.into_any_element());
        self
    }
}

/// The settings page.
pub struct SettingsPage {
    section: SettingsSection,
    // The config last applied by the root; what every control reads.
    config: Config,
    glass_slider: Entity<gpui_component::slider::SliderState>,
    glass_save: Option<gpui::Task<()>>,
    // The outcome of the last file operation, and whether it was an error.
    status: Option<(String, bool)>,
    // "Restaurar padrão" asks for a second click before replacing the file.
    confirm_reset: bool,
    // Whether folders open in Prime Files; `None` until the registry has answered.
    default_explorer: Option<bool>,
    // Whether Prime Files starts at sign-in; `None` until the registry answered.
    starts_with_windows: Option<bool>,
    // What Listary opens folders with; `None` until its file has been read.
    listary: Option<crate::listary::State>,
    updater: Entity<crate::updater::Updater>,
    // The search field, made on the first render (it needs a `Window`).
    search: Option<Entity<InputState>>,
    // The "any colour" pickers beside the named accents: Appearance's and
    // the home card's. Two, since a picker anchors its popup to where it was
    // last drawn, and both are on the column at once.
    accent_pickers: Option<[Entity<ColorPickerState>; 2]>,
    // The accent the pickers were last set to. Compared every frame
    // against the pickers' own value, a colour that does not come back
    // exactly from the picker set it again on each frame, and each set
    // drew the page again: the page redrew without end and dragged
    // (07/11/2026).
    accent_synced: Option<String>,
    // Takes the key presses that record a shortcut.
    focus_handle: FocusHandle,
    // The command whose new keys are being waited for.
    recording: Option<Action>,
    // Waiting for the quick search's shortcut (`[launcher] hotkey`).
    recording_quick: bool,
    // The sidebar's width, which its right edge drags, and the drag under
    // way: where it started and the width then.
    nav_width: f32,
    // The sidebar as it is, beside the options that change it.
    sidebar_preview: Entity<preview::SidebarPreview>,
    // The sidebar group whose own options are open under its row.
    open_group: Option<config::SidebarSection>,
    nav_drag: Option<(f32, f32)>,
    // The column's scroll. Its children are the status line, then the blocks
    // of every section in `SettingsSection::ALL` order (heading, group
    // titles, rows; see `section_blocks`), then a spacer. A block's place is
    // read from the bounds gpui keeps for each child.
    scroll: gpui::ScrollHandle,
    // The column on its way somewhere: a section picked, or wheel notches.
    glide: Option<Glide>,
    // The width and block count of the last frame's column, when it showed
    // the sections: the bounds gpui kept are only good for that layout.
    drawn: Option<(gpui::Pixels, usize)>,
    // The child index of each section's heading, as of the last frame.
    section_starts: Vec<usize>,
    // Whether the column has room for the home's three cards side by side.
    home_wide: bool,
    // The previews' own state (`settings_preview.rs`).
    compact_demo: preview::CompactDemo,
    menu_test: preview::MenuTest,
    hover_demo: preview::HoverDemo,
    // The window's size, for placing the test menu.
    viewport: gpui::Size<gpui::Pixels>,
    // The column's width inside its padding, for previews that fit their
    // content to it.
    column_width: f32,
}

// One child of the scrolled column: what it shows and the space above it.
struct Block {
    pad: f32,
    body: Div,
}

// Where the column is gliding to, with the explorer's ease
// (`ui.scroll_smoothness`): a wheel's notches step three lines at a time,
// which on this long column read as jumps.
struct Glide {
    // A section picked in the side list or on a home card: its place is read
    // again every frame, and the side list shows it as current until the
    // column arrives, rather than flicking through every section on the way.
    // `None` for the wheel, which glides to `target`.
    section: Option<SettingsSection>,
    target: gpui::Pixels,
    // The offset the last frame set: anything else moving the column (the
    // scrollbar, a touchpad) ends the glide rather than fight it.
    last_set: Option<gpui::Pixels>,
    last_tick: Option<std::time::Instant>,
}

/// The glide's time constant, in seconds, as the listing's: up to 0.16 s.
fn glide_time(smoothness: u32) -> f32 {
    smoothness.min(100) as f32 * 0.0016
}

/// How far below the top of the view a section's start may be and still be
/// the current one: a heading just scrolled into view already counts.
const CURRENT_MARGIN: f32 = 96.0;

impl SettingsPage {
    /// Creates a new settings page on its first section.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let updater = crate::updater::updater(cx);
        cx.observe(&updater, |_page, _updater, cx| cx.notify()).detach();
        // The search section shows the index's count while it is walked.
        cx.observe_global::<crate::explorer::everything::Everything>(|_page, cx| cx.notify()).detach();
        let settings = cx.entity().downgrade();
        let sidebar_preview = cx.new(|_| preview::SidebarPreview::new(settings));
        // The list of groups marks the one under the pointer in the preview.
        cx.observe(&sidebar_preview, |_page, _preview, cx| cx.notify()).detach();
        let mut page = Self {
            section: SettingsSection::General,
            config: Config::default(),
            glass_slider: Self::make_glass_slider(45,cx),
            glass_save: None,
            status: None,
            confirm_reset: false,
            default_explorer: None,
            starts_with_windows: None,
            listary: None,
            updater,
            search: None,
            accent_pickers: None,
            accent_synced: None,
            focus_handle: cx.focus_handle(),
            scroll: gpui::ScrollHandle::new(),
            glide: None,
            drawn: None,
            section_starts: Vec::new(),
            home_wide: true,
            compact_demo: Default::default(),
            menu_test: Default::default(),
            hover_demo: Default::default(),
            viewport: gpui::Size::default(),
            column_width: 900.0,
            recording: None,
            recording_quick: false,
            nav_width: load_nav_width(),
            nav_drag: None,
            open_group: None,
            sidebar_preview,
        };
        page.refresh_default_explorer(cx);
        page.refresh_listary(cx);
        page
    }

    /// The preview of the sidebar draws the one of `pane`.
    pub(crate) fn follow_pane(&mut self, pane: &Entity<crate::explorer::ExplorerPane>, cx: &mut Context<Self>) {
        self.sidebar_preview.update(cx, |preview, cx| preview.follow(pane, cx));
    }

    // Asks the registry, off the UI thread: each question is a `reg.exe` run.
    fn refresh_default_explorer(&mut self, cx: &mut Context<Self>) {
        let query = cx.background_spawn(async {
            // The taskbar's File Explorer button, for copies made the default
            // before 0.3.5 took it over (issue #4).
            if let Err(error) = crate::default_explorer::repair() {
                tracing::warn!("could not take over the taskbar's File Explorer: {error}");
            }
            (crate::default_explorer::is_default(), crate::default_explorer::starts_with_windows())
        });
        cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
            let (is_default, starts) = query.await;
            this.update(cx, |page, cx| {
                page.default_explorer = Some(is_default);
                page.starts_with_windows = Some(starts);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    fn set_default_explorer(&mut self, enable: bool, cx: &mut Context<Self>) {
        // The running binary, so the entries point wherever it was built.
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                self.status = Some((tf!("Não foi possível achar o executável do Prime Files: {error}", error = error), true));
                cx.notify();
                return;
            }
        };
        let change = cx.background_spawn(async move {
            if enable {
                crate::default_explorer::enable(&exe)
            } else {
                crate::default_explorer::disable()
            }
        });
        cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
            let outcome = change.await;
            this.update(cx, |page, cx| {
                page.status = Some(match outcome {
                    Ok(()) if enable => (t!("Pastas, drives e Win+E agora abrem no Prime Files.").to_string(), false),
                    Ok(()) => (t!("Pastas voltaram a abrir no Explorador do Windows.").to_string(), false),
                    Err(error) => (tf!("Não foi possível mudar o registro: {error}", error = error), true),
                });
                page.refresh_default_explorer(cx);
            })
            .log_err();
        })
        .detach();
    }

    fn set_start_with_windows(&mut self, enable: bool, cx: &mut Context<Self>) {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                self.status = Some((tf!("Não foi possível achar o executável do Prime Files: {error}", error = error), true));
                cx.notify();
                return;
            }
        };
        let change = cx.background_spawn(async move { crate::default_explorer::set_starts_with_windows(&exe, enable) });
        cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
            let outcome = change.await;
            this.update(cx, |page, cx| {
                if let Err(error) = outcome {
                    page.status = Some((tf!("Não foi possível mudar o registro: {error}", error = error), true));
                }
                page.refresh_default_explorer(cx);
            })
            .log_err();
        })
        .detach();
    }

    fn refresh_listary(&mut self, cx: &mut Context<Self>) {
        let query = cx.background_spawn(async { crate::listary::state() });
        cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
            let state = query.await;
            this.update(cx, |page, cx| {
                page.listary = Some(state);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    fn set_listary(&mut self, enable: bool, cx: &mut Context<Self>) {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                self.status = Some((tf!("Não foi possível achar o executável do Prime Files: {error}", error = error), true));
                cx.notify();
                return;
            }
        };
        // Closing and restarting Listary takes a few seconds.
        self.status = Some((t!("Mudando o Listary…").to_string(), false));
        cx.notify();
        let change = cx.background_spawn(async move {
            if enable {
                crate::listary::enable(&exe)
            } else {
                crate::listary::disable()
            }
        });
        cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
            let outcome = change.await;
            this.update(cx, |page, cx| {
                page.status = Some(match outcome {
                    Ok(()) if enable => (t!("O Listary agora abre pastas no Prime Files.").to_string(), false),
                    Ok(()) => (t!("O Listary voltou a abrir pastas no Explorador.").to_string(), false),
                    Err(error) => (tf!("Não foi possível mudar o Listary: {error}", error = error), true),
                });
                page.refresh_listary(cx);
            })
            .log_err();
        })
        .detach();
    }

    fn pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        match pick {
            Pick::Config(section, key, value) => self.write(section, key, value.to_string(), cx),
            Pick::DefaultExplorer(enable) => self.set_default_explorer(enable, cx),
            Pick::Listary(enable) => self.set_listary(enable, cx),
            Pick::RecordShortcut(action) => {
                self.recording = if self.recording == Some(action) { None } else { Some(action) };
                self.recording_quick = false;
                cx.notify();
            }
            Pick::RecordQuickShortcut => {
                self.recording_quick = !self.recording_quick;
                self.recording = None;
                cx.notify();
            }
            Pick::ClearShortcut(action) => {
                self.recording = None;
                self.edit_keybindings(vec![(shortcuts::info_of(action).id, Some(String::new()))], None, cx);
            }
            Pick::ResetShortcut(action) => {
                self.recording = None;
                self.edit_keybindings(vec![(shortcuts::info_of(action).id, None)], None, cx);
            }
            Pick::StartWithWindows(enable) => self.set_start_with_windows(enable, cx),
            Pick::MenuPreset(quick, items) => {
                let quick: Vec<String> = quick.iter().map(|id| id.to_string()).collect();
                let items: Vec<String> = items.iter().map(|id| id.to_string()).collect();
                // One after the other: each write reads and rewrites the file.
                let path = config::paths::config_file();
                let write = cx.background_spawn(async move {
                    config::set_value(&path, "menu", "quick", &toml_list(&quick))?;
                    config::set_value(&path, "menu", "items", &toml_list(&items))
                });
                cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
                    if let Err(error) = write.await {
                        this.update(cx, |page, cx| {
                            page.status = Some((tf!("Não foi possível salvar {section}.{key}: {error}", section = "menu", key = "items", error = error), true));
                            cx.notify();
                        })
                        .log_err();
                    }
                })
                .detach();
            }
            Pick::Unset(section, key) => {
                let path = config::paths::config_file();
                let write = cx.background_spawn(async move { config::remove_value(&path, section, key) });
                self.report_write(write, section, key, cx);
            }
            Pick::SidebarStyle(style) => {
                let path = config::paths::config_file();
                // One after the other: each write reads and rewrites the file.
                let write = cx.background_spawn(async move {
                    config::set_value(&path, "sidebar", "style", &format!("\"{}\"", style.as_str()))?;
                    for key in config::Sidebar::OVERRIDES {
                        config::remove_value(&path, "sidebar", key)?;
                    }
                    for section in config::SidebarSection::ALL {
                        for key in config::SidebarGroup::OVERRIDES {
                            config::remove_value(&path, section.table(), key)?;
                        }
                    }
                    Ok(())
                });
                self.report_write(write, "sidebar", "style", cx);
            }
            Pick::ResetAllShortcuts => {
                self.recording = None;
                let edits = shortcuts::ACTIONS.iter().map(|info| (info.id, None)).collect();
                self.edit_keybindings(edits, Some(t!("Todos os atalhos voltaram ao padrão.").to_string()), cx);
            }
        }
    }

    // Writes `[keybindings]` changes one after the other in a single task:
    // each is a read and rewrite of the file, and two at once would lose one.
    // `None` removes the line, so the built-in keys apply again.
    fn edit_keybindings(
        &mut self,
        edits: Vec<(&'static str, Option<String>)>,
        done: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let path = config::paths::config_file();
        let write = cx.background_spawn(async move {
            for (id, value) in edits {
                match value {
                    // A TOML string: `ctrl-\` needs its backslash escaped.
                    Some(keys) => {
                        let quoted = format!("\"{}\"", keys.replace('\\', "\\\\").replace('"', "\\\""));
                        config::set_value(&path, "keybindings", id, &quoted)?
                    }
                    None => config::remove_value(&path, "keybindings", id)?,
                }
            }
            std::io::Result::Ok(())
        });
        cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
            let outcome = write.await;
            this.update(cx, |page, cx| {
                match outcome {
                    Ok(()) => {
                        if let Some(done) = done {
                            page.status = Some((done, false));
                        }
                    }
                    Err(error) => {
                        page.status = Some((tf!("Não foi possível salvar os atalhos: {error}", error = error), true));
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    // A key pressed while a command waits for its shortcut. Modifiers alone
    // wait for the rest; Esc gives up.
    fn record_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.recording_quick {
            self.record_quick_key(event, cx);
            return;
        }
        let Some(action) = self.recording else {
            return;
        };
        cx.stop_propagation();
        let keystroke = &event.keystroke;
        let key = keystroke.key.to_lowercase();
        if shortcuts::MODIFIER_KEYS.contains(&key.as_str()) {
            return;
        }
        let modifiers = keystroke.modifiers;
        if key == "escape" && !(modifiers.control || modifiers.alt || modifiers.shift) {
            self.recording = None;
            cx.notify();
            return;
        }
        let chord = Chord {
            ctrl: modifiers.control || modifiers.platform,
            alt: modifiers.alt,
            shift: modifiers.shift,
            key,
        };
        if chord.is_typing_key() {
            self.status = Some((t!("Letras, números e símbolos precisam de Ctrl ou Alt: sozinhos, eles digitam no filtro.").to_string(), true));
            cx.notify();
            return;
        }
        self.recording = None;
        let taken = shortcuts::conflicts(&self.config.keybindings.bindings, &chord, action);
        let mut edits: Vec<(&'static str, Option<String>)> =
            taken.iter().map(|other| (shortcuts::info_of(*other).id, Some(String::new()))).collect();
        edits.push((shortcuts::info_of(action).id, Some(chord.to_config())));
        let mut message = tf!(
            "{keys} agora: {command}.",
            keys = chord.display(),
            command = tr(shortcuts::info_of(action).label)
        );
        if !taken.is_empty() {
            let others: Vec<&str> = taken.iter().map(|other| tr(shortcuts::info_of(*other).label)).collect();
            message.push(' ');
            message.push_str(&tf!("Tirado de: {commands}.", commands = others.join(", ")));
        }
        self.edit_keybindings(edits, Some(message), cx);
    }

    /// Scrolls the column to `section`: the side list, the home cards and
    /// the menu entries that lead to one directly.
    pub fn show_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.section = section;
        self.glide = Some(Glide { section: Some(section), target: px(0.0), last_set: None, last_tick: None });
        self.confirm_reset = false;
        cx.notify();
    }

    // Takes a mouse wheel's `delta` into the glide. False when smoothing is
    // off, so gpui scrolls in steps as before.
    fn smooth_wheel(&mut self, delta: gpui::Pixels, cx: &mut Context<Self>) -> bool {
        if glide_time(self.config.ui.scroll_smoothness) <= 0.0 {
            return false;
        }
        let current = self.scroll.offset().y;
        // Notches in a row add up: each one moves on from where the last
        // was headed, not from where the column is now.
        let (from, last_tick) = match &self.glide {
            Some(glide) if glide.section.is_none() && glide.last_set == Some(current) => {
                (glide.target, glide.last_tick)
            }
            _ => (current, None),
        };
        let max = self.scroll.max_offset().height;
        let target = (from + delta).clamp(-max, px(0.0));
        self.glide = Some(Glide { section: None, target, last_set: Some(current), last_tick });
        cx.notify();
        true
    }

    // Moves the column one frame along the glide; called on every render.
    fn tick_glide(&mut self, window: &mut Window) {
        let Some((section, wheel_target, last_set, last_tick)) =
            self.glide.as_ref().map(|glide| (glide.section, glide.target, glide.last_set, glide.last_tick))
        else {
            return;
        };
        let offset = self.scroll.offset();
        if last_set.is_some_and(|last| last != offset.y) {
            self.glide = None;
            return;
        }
        let max = self.scroll.max_offset().height;
        let target = match section {
            None => wheel_target.clamp(-max, px(0.0)),
            Some(section) => {
                let child = self
                    .section_child(section)
                    .and_then(|ix| self.scroll.bounds_for_item(ix))
                    .filter(|_| self.drawn.is_some());
                let Some(child) = child else {
                    // No place measured yet: the page was never drawn, or
                    // the last frame showed search results. The first
                    // section is the top; any other waits for a frame of
                    // the column to measure where it is.
                    if section == SettingsSection::ALL[0] {
                        self.scroll.set_offset(gpui::point(px(0.0), px(0.0)));
                        self.glide = None;
                    } else {
                        window.request_animation_frame();
                    }
                    return;
                };
                (self.scroll.bounds().top() - child.top()).clamp(-max, px(0.0))
            }
        };
        let now = std::time::Instant::now();
        let dt = last_tick.map_or(1.0 / 60.0, |last| (now - last).as_secs_f32()).min(0.1);
        let tau = glide_time(self.config.ui.scroll_smoothness);
        let y = if tau <= 0.0 {
            target
        } else {
            let y = offset.y + (target - offset.y) * (1.0 - (-dt / tau).exp());
            if (target - y).abs() < px(0.5) { target } else { y }
        };
        self.scroll.set_offset(gpui::point(offset.x, y));
        if let Some(glide) = self.glide.as_mut() {
            glide.last_set = Some(y);
            glide.last_tick = Some(now);
        }
        if y == target {
            self.glide = None;
            window.refresh();
        } else {
            window.request_animation_frame();
        }
    }

    pub(crate) fn home_wide(&self) -> bool {
        self.home_wide
    }

    // The child index of `section`'s heading, as of the last frame.
    fn section_child(&self, section: SettingsSection) -> Option<usize> {
        let ix = SettingsSection::ALL.iter().position(|s| *s == section)?;
        self.section_starts.get(ix).copied()
    }

    // For each block, the height to leave in its place instead of drawing it:
    // those away from the view. Laying out and painting every row of the ten
    // sections took 85-100 ms a frame (07/11/2026), and whole sections near
    // the view still 25-40 ms (Atalhos alone is some forty rows), so the
    // wheel and the glides moved at ten to thirty frames a second. Rows are
    // what costs: with only them left out a frame took the 16.7 ms of the
    // screen. Building them stays cheap (under a millisecond for all).
    // The heights kept are last frame's, so the column and its scrollbar
    // keep their length.
    fn kept_heights(&mut self, count: usize) -> Vec<Option<gpui::Pixels>> {
        let mut kept = vec![None; count];
        let view = self.scroll.bounds();
        let layout = (view.size.width, count);
        // Nothing measured yet, search results last frame, another width
        // (heights change with it) or another set of rows: draw all once.
        let reuse = view.size.height > px(0.0)
            && self.drawn == Some(layout)
            && self.scroll.bounds_for_item(count).is_some();
        self.drawn = Some(layout);
        if !reuse {
            return kept;
        }
        // The view in the children's coordinates, with half a screen of
        // margin each way, so a turn of the wheel never shows a gap.
        let top = view.top() - self.scroll.offset().y;
        let margin = view.size.height * 0.5;
        let (from, to) = (top - margin, top + view.size.height + margin);
        for (ix, kept) in kept.iter_mut().enumerate() {
            let Some(bounds) = self.scroll.bounds_for_item(ix + 1) else { return vec![None; count] };
            if bounds.bottom() < from || bounds.top() > to {
                *kept = Some(bounds.size.height);
            }
        }
        kept
    }

    // The section whose start is at (or just above) the top of the view.
    fn current_section(&self) -> SettingsSection {
        if let Some(section) = self.glide.as_ref().and_then(|glide| glide.section) {
            return section;
        }
        if self.drawn.is_none() {
            return self.section;
        }
        let view_top = self.scroll.bounds().top() - self.scroll.offset().y + px(CURRENT_MARGIN);
        let mut current = self.section;
        for section in SettingsSection::ALL {
            match self.section_child(section).and_then(|ix| self.scroll.bounds_for_item(ix)) {
                Some(bounds) if bounds.top() <= view_top => current = section,
                Some(_) => break,
                // Bounds of another layout (search results): keep the last.
                None => return self.section,
            }
        }
        current
    }

    /// Takes the config the window now runs on, so the controls show it.
    fn make_glass_slider(value:u8,cx:&mut Context<Self>)->Entity<gpui_component::slider::SliderState> {
        use gpui_component::slider::{SliderState,SliderEvent,SliderValue};
        let slider=cx.new(|_|SliderState::new().min(0.).max(85.).step(5.).default_value(f32::from(value)));
        cx.subscribe(&slider,|page,_,event:&SliderEvent,cx|{
            if let SliderEvent::Change(SliderValue::Single(v))=event {
                let percent=v.round().clamp(0.,85.) as u8;
                // Keep live drag feedback cheap, save only the settled value.
                theme::set_glass_transparency(percent);cx.refresh_windows();
                page.glass_save=Some(cx.spawn(async move|this:gpui::WeakEntity<Self>,cx|{
                    cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                    this.update(cx,|page,cx|{
                        page.write("theme","glass_transparency",percent.to_string(),cx);
                        page.glass_save=None;
                    }).log_err();
                }));
            }
        }).detach();
        slider
    }

    pub fn set_config(&mut self, config: Config, cx: &mut Context<Self>) {
        if self.glass_save.is_none() && self.glass_slider.read(cx).value()!=gpui_component::slider::SliderValue::Single(f32::from(config.theme.glass_transparency)) {
            self.glass_slider=Self::make_glass_slider(config.theme.glass_transparency,cx);
        }
        self.config = config;
        cx.notify();
    }

    // Writes one value; the watcher brings it back through `set_config`.
    // Says in the status line when a write of `[section] key` failed.
    fn report_write(
        &mut self,
        write: gpui::Task<std::io::Result<()>>,
        section: &'static str,
        key: &'static str,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
            if let Err(error) = write.await {
                this.update(cx, |page, cx| {
                    page.status = Some((tf!("Não foi possível salvar {section}.{key}: {error}", section = section, key = key, error = error), true));
                    cx.notify();
                })
                .log_err();
            }
        })
        .detach();
    }

    fn write(&mut self, section: &'static str, key: &'static str, value: String, cx: &mut Context<Self>) {
        let path = config::paths::config_file();
        let write = cx.background_spawn(async move { config::set_value(&path, section, key, &value) });
        cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
            if let Err(error) = write.await {
                this.update(cx, |page, cx| {
                    page.status = Some((tf!("Não foi possível salvar {section}.{key}: {error}", section = section, key = key, error = error), true));
                    cx.notify();
                })
                .log_err();
            }
        })
        .detach();
    }

    fn open_config_file(&mut self, cx: &mut Context<Self>) {
        let path = config::paths::config_file();
        // A first run may not have written it yet, and there is nothing to
        // open until it exists.
        if let Err(error) = config::ensure_exists(&path) {
            self.status = Some((tf!("Não foi possível criar {path}: {error}", path = path.display(), error = error), true));
            cx.notify();
            return;
        }
        // `explorer.exe <file>` hands it to whatever program `.toml` is
        // associated with, the same way a double click in the listing does.
        if let Err(error) = std::process::Command::new("explorer.exe").arg(&path).spawn() {
            self.status = Some((tf!("Não foi possível abrir {path}: {error}", path = path.display(), error = error), true));
            cx.notify();
        }
    }

    fn show_config_folder(&mut self, cx: &mut Context<Self>) {
        let path = config::paths::config_file();
        let mut command = std::process::Command::new("explorer.exe");
        if path.exists() {
            command.arg(format!("/select,{}", path.display()));
        } else {
            command.arg(config::paths::config_dir());
        }
        if let Err(error) = command.spawn() {
            self.status = Some((tf!("Não foi possível abrir a pasta: {error}", error = error), true));
            cx.notify();
        }
    }

    fn reset_config(&mut self, cx: &mut Context<Self>) {
        if !self.confirm_reset {
            self.confirm_reset = true;
            cx.notify();
            return;
        }
        self.confirm_reset = false;
        let path = config::paths::config_file();
        let reset = cx.background_spawn(async move { config::reset(&path) });
        cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
            let outcome = reset.await;
            this.update(cx, |page, cx| {
                page.status = Some(match outcome {
                    Ok(Some(backup)) => (
                        tf!("Configurações restauradas. A versão anterior ficou em {path}", path = backup.display()),
                        false,
                    ),
                    Ok(None) => (t!("Configurações restauradas.").to_string(), false),
                    Err(error) => (tf!("Não foi possível restaurar: {error}", error = error), true),
                });
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    // ---------------------------------------------------------------------
    // What the first section's top (`settings_home`) reaches

    pub(crate) fn config(&self) -> &Config {
        &self.config
    }

    pub(crate) fn updater_status(&self, cx: &gpui::App) -> crate::updater::Status {
        self.updater.read(cx).status.clone()
    }

    pub(crate) fn check_updates(&mut self, cx: &mut Context<Self>) {
        self.updater.update(cx, |updater, cx| updater.check(cx));
    }

    pub(crate) fn install_update(&mut self, cx: &mut Context<Self>) {
        self.updater.update(cx, |updater, cx| updater.install_now(cx));
    }

    /// Writes `value` (TOML) to `[section] key`.
    pub(crate) fn write_config(&mut self, section: &'static str, key: &'static str, value: &str, cx: &mut Context<Self>) {
        self.write(section, key, value.to_string(), cx);
    }

    /// The switch that makes Prime Files the default file manager, or the
    /// wait while the registry is asked.
    pub(crate) fn default_explorer_switch(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.default_explorer {
            Some(is_default) => {
                self.switch_pick("home-default-explorer", is_default, Pick::DefaultExplorer(!is_default), cx).into_any_element()
            }
            None => checking().into_any_element(),
        }
    }

    // ---------------------------------------------------------------------
    // The sections, as data

    fn groups(&self, section: SettingsSection, cx: &mut Context<Self>) -> Vec<Group> {
        match section {
            SettingsSection::General => self.general(cx),
            SettingsSection::Appearance => self.appearance(cx),
            SettingsSection::Compact => self.compact(cx),
            SettingsSection::Sidebar => vec![self.sidebar_group(cx)],
            SettingsSection::Files => self.files(cx),
            SettingsSection::Menu => self.menu(cx),
            SettingsSection::Media => self.media(cx),
            SettingsSection::Search => self.search_section(cx),
            SettingsSection::Integrations => self.integrations(cx),
            SettingsSection::Shortcuts => self.shortcuts(cx),
            SettingsSection::About => self.about(cx),
        }
    }

    fn general(&self, cx: &mut Context<Self>) -> Vec<Group> {
        let explorer = &self.config.explorer;
        let layout = &self.config.layout;
        vec![
            Group::new(vec![self.language_row(cx)]),
            Group::titled(
                t!("Abas e painéis"),
                vec![
                    Row::hint(
                        t!("Ctrl+T e o + abrem"),
                        t!("Uma pasta de uma vez, ou a caixa que pergunta o caminho e busca no computador. Shift+clique no + e Ctrl+Shift+T abrem sempre a caixa."),
                        self.config_choice(
                            "new-tab-mode",
                            &[
                                (
                                    t!("Numa pasta"),
                                    self.config.ui.new_tab_mode == NewTabMode::Folder,
                                    "\"folder\"",
                                ),
                                (
                                    t!("Na caixa de busca"),
                                    self.config.ui.new_tab_mode == NewTabMode::Box,
                                    "\"box\"",
                                ),
                            ],
                            ("ui", "new_tab_mode"),
                            cx,
                        ),
                    )
                    .reset(("ui", "new_tab_mode"), self.config.ui.new_tab_mode == NewTabMode::Box, "\"box\""),
                    Row::hint(
                        t!("Reabrir as abas ao iniciar"),
                        t!("Volta com as abas da última vez. Vale na próxima vez que o Prime Files abrir."),
                        self.switch("restore-tabs", explorer.restore_tabs, ("explorer", "restore_tabs"), cx),
                    )
                    .reset(("explorer", "restore_tabs"), explorer.restore_tabs, "true"),
                    Row::hint(
                        t!("Divisão de painéis"),
                        t!("Para onde Ctrl+\\ divide a janela."),
                        self.config_choice(
                            "split-direction",
                            &[
                                (t!("Lado a lado"), explorer.split_direction == SplitDirection::Vertical, "\"vertical\""),
                                (t!("Em cima e embaixo"), explorer.split_direction == SplitDirection::Horizontal, "\"horizontal\""),
                            ],
                            ("explorer", "split_direction"),
                            cx,
                        ),
                    )
                    .reset(("explorer", "split_direction"), explorer.split_direction == SplitDirection::Vertical, "\"vertical\""),
                    // Said the other way round from the key: the switch is
                    // on when the new tab comes to the front, the default.
                    Row::hint(
                        t!("Ir para a aba nova"),
                        t!("O botão do meio abre a pasta numa aba nova e já mostra ela. Desligado, a aba abre atrás da atual, como num navegador."),
                        self.switch_pick(
                            "front-tabs",
                            !explorer.background_tabs,
                            Pick::Config(
                                "explorer",
                                "background_tabs",
                                SharedString::from(if explorer.background_tabs { "false" } else { "true" }),
                            ),
                            cx,
                        ),
                    )
                    .reset(("explorer", "background_tabs"), !explorer.background_tabs, "false"),
                    Row::hint(
                        t!("Pastas abertas de outros programas"),
                        t!("Onde abre uma pasta mandada pela Área de Trabalho, pelo Win+E ou por outro programa."),
                        self.config_choice(
                            "open-from-other-apps",
                            &[
                                (t!("Nova aba"), explorer.open_from_other_apps == OpenFromOtherApps::NewTab, "\"new-tab\""),
                                (t!("Aba atual"), explorer.open_from_other_apps == OpenFromOtherApps::CurrentTab, "\"current-tab\""),
                                (t!("Nova janela"), explorer.open_from_other_apps == OpenFromOtherApps::NewWindow, "\"new-window\""),
                            ],
                            ("explorer", "open_from_other_apps"),
                            cx,
                        ),
                    )
                    .reset(
                        ("explorer", "open_from_other_apps"),
                        explorer.open_from_other_apps == OpenFromOtherApps::NewTab,
                        "\"new-tab\"",
                    ),
                    Row::hint(
                        t!("Painéis sincronizados"),
                        t!("Navegar num painel leva o outro para a mesma pasta."),
                        self.switch("synced-panes", explorer.synced_panes, ("explorer", "synced_panes"), cx),
                    )
                    .reset(("explorer", "synced_panes"), !explorer.synced_panes, "false"),
                ],
            ),
            Group::titled(
                t!("Layout"),
                vec![
                    Row::hint(t!("Prévia"), t!("Muda na hora conforme as opções abaixo."), self.layout_preview()).wide(),
                    self.dock_row("sidebar", "dock-sidebar", t!("Barra lateral"), layout.sidebar, DockSide::Left, cx),
                    self.dock_row("preview", "dock-preview", t!("Visualizador"), layout.preview, DockSide::Right, cx),
                    self.dock_row("terminal", "dock-terminal", t!("Terminal"), layout.terminal, DockSide::Bottom, cx),
                    Row::hint(
                        t!("Barra de comandos"),
                        t!("Uma fileira de botões sob o caminho, como no Explorador do Windows 11: nova pasta, recortar, copiar, colar, renomear, excluir."),
                        self.switch("command-bar", self.config.ui.command_bar, ("ui", "command_bar"), cx),
                    )
                    .reset(("ui", "command_bar"), !self.config.ui.command_bar, "false"),
                    Row::hint(
                        t!("Ícone de pasta nas abas"),
                        t!("Mostra o ícone de pasta antes do nome de cada aba, como no Explorador."),
                        self.switch("tab-icons", self.config.ui.tab_icons, ("ui", "tab_icons"), cx),
                    )
                    .reset(("ui", "tab_icons"), !self.config.ui.tab_icons, "false"),
                    Row::hint(
                        t!("Abas verticais"),
                        t!("As abas numa coluna à esquerda, como no Zen. Estreita, mostra só os ícones."),
                        self.switch("vertical-tabs", layout.vertical_tabs, ("layout", "vertical_tabs"), cx),
                    )
                    .reset(("layout", "vertical_tabs"), !layout.vertical_tabs, "false"),
                    Row::hint(
                        t!("Alça para mover painéis"),
                        t!("Uma alça no meio da borda de cada painel, para arrastá-lo até outro lado."),
                        self.switch("move-grips", layout.move_grips, ("layout", "move_grips"), cx),
                    )
                    .reset(("layout", "move_grips"), !layout.move_grips, "false"),
                ],
            ),
        ]
    }

    // `[sidebar]`: the style, then each of its parts, which a reset gives
    // back to the style.
    fn sidebar_group(&self, cx: &mut Context<Self>) -> Group {
        use config::{DriveLabel, DriveUsage, SidebarDensity, SidebarStyle};
        let sidebar = &self.config.sidebar;
        let look = sidebar.look();
        let styles: Vec<(&'static str, bool, Pick)> = SidebarStyle::ALL
            .iter()
            .map(|&style| {
                let name = match style {
                    SidebarStyle::Explorer => t!("Explorador"),
                    SidebarStyle::FilePilot => "File Pilot",
                    SidebarStyle::OneCommander => "One Commander",
                    SidebarStyle::Finder => "Finder",
                    SidebarStyle::Classic => t!("Clássico"),
                    SidebarStyle::Minimal => t!("Só ícones"),
                };
                (name, sidebar.style == style, Pick::SidebarStyle(style))
            })
            .collect();
        let part = |key: &'static str| ("sidebar", key);
        Group::new(
            vec![
                Row::hint(
                    t!("Estilo"),
                    t!("Copia a barra lateral de outro explorador. As opções abaixo mudam uma parte de cada vez."),
                    self.chips("sidebar-style", &styles, false, cx),
                )
                .wide()
                .more(t!("Explorador: Acesso rápido e Este Computador em árvore. File Pilot: recentes, marcadores, discos com o uso e suas pastas. One Commander: discos, grupos de marcadores e as pastas visitadas. Finder: suas pastas, marcadores, discos e tags. Clássico: marcadores sobre uma árvore com linhas, como no Directory Opus. Só ícones: uma faixa estreita.")),
                Row::hint(
                    t!("Grupos"),
                    t!("O que a barra lista, de cima para baixo. Arraste para mudar a ordem; a engrenagem muda só aquele grupo."),
                    self.sections_editor(&look.sections, cx),
                )
                .wide()
                .unset(part("sections"), sidebar.sections.is_some()),
                // Here, with what the sidebar lists (the owner looked for it
                // here, 08/11/2026); the key stays in `[layout]`.
                Row::hint(
                    t!("Tags na barra lateral"),
                    t!("O grupo de tags embaixo dos lugares. Desligado, as tags continuam nos arquivos e no menu do botão direito."),
                    self.switch("sidebar-tags", self.config.layout.sidebar_tags, ("layout", "sidebar_tags"), cx),
                )
                .reset(("layout", "sidebar_tags"), self.config.layout.sidebar_tags, "true"),
                Row::hint(
                    t!("Grupos em cartões"),
                    t!("Cada grupo num cartão, como no One Commander."),
                    self.switch("sidebar-cards", look.cards, part("cards"), cx),
                )
                .unset(part("cards"), sidebar.cards.is_some()),
                Row::hint(
                    t!("Discos em árvore"),
                    t!("Os discos abrem nas suas pastas. Desligado, são atalhos."),
                    self.switch("sidebar-tree", look.tree, part("tree"), cx),
                )
                .unset(part("tree"), sidebar.tree.is_some()),
                Row::hint(
                    t!("Linhas da árvore"),
                    t!("Uma linha descendo em cada nível."),
                    self.switch("sidebar-tree-lines", look.tree_lines, part("tree_lines"), cx),
                )
                .unset(part("tree_lines"), sidebar.tree_lines.is_some()),
                Row::hint(
                    t!("Abrir até a pasta atual"),
                    t!("A árvore se abre sozinha até a pasta na tela, como no Explorador."),
                    self.switch("sidebar-follow", look.follow_folder, part("follow_folder"), cx),
                )
                .unset(part("follow_folder"), sidebar.follow_folder.is_some()),
                Row::hint(
                    t!("Títulos dos grupos"),
                    t!("Cada grupo com o nome em cima; um clique no nome recolhe o grupo."),
                    self.switch("sidebar-headers", look.headers, part("headers"), cx),
                )
                .unset(part("headers"), sidebar.headers.is_some()),
                Row::hint(
                    t!("Uso dos discos"),
                    t!("Uma barra de quanto cada disco está cheio."),
                    self.config_choice(
                        "sidebar-drive-usage",
                        &[
                            (t!("Nenhum"), look.drive_usage == DriveUsage::None, "\"none\""),
                            (t!("Ao lado"), look.drive_usage == DriveUsage::Beside, "\"beside\""),
                            (t!("Embaixo"), look.drive_usage == DriveUsage::Below, "\"below\""),
                        ],
                        part("drive_usage"),
                        cx,
                    ),
                )
                .unset(part("drive_usage"), sidebar.drive_usage.is_some()),
                Row::hint(
                    t!("Nome dos discos"),
                    t!("Como o Explorador, a letra antes ou só a letra."),
                    self.config_choice(
                        "sidebar-drive-label",
                        &[
                            (t!("Disco (C:)"), look.drive_label == DriveLabel::Name, "\"name\""),
                            (t!("C: Disco"), look.drive_label == DriveLabel::LetterFirst, "\"letter-first\""),
                            ("C:", look.drive_label == DriveLabel::Letter, "\"letter\""),
                        ],
                        part("drive_label"),
                        cx,
                    ),
                )
                .unset(part("drive_label"), sidebar.drive_label.is_some()),
                Row::hint(
                    t!("Altura das linhas"),
                    t!("Mais itens na tela ou mais espaço para clicar."),
                    self.config_choice(
                        "sidebar-density",
                        &[
                            (t!("Compacta"), look.density == SidebarDensity::Compact, "\"compact\""),
                            (t!("Normal"), look.density == SidebarDensity::Normal, "\"normal\""),
                            (t!("Confortável"), look.density == SidebarDensity::Comfortable, "\"comfortable\""),
                        ],
                        part("density"),
                        cx,
                    ),
                )
                .unset(part("density"), sidebar.density.is_some()),
                Row::hint(
                    t!("Só ícones"),
                    t!("Uma faixa estreita; o nome aparece ao parar o mouse em cima."),
                    self.switch("sidebar-icons-only", look.icons_only, part("icons_only"), cx),
                )
                .unset(part("icons_only"), sidebar.icons_only.is_some()),
                Row::hint(
                    t!("Pastas recentes"),
                    t!("Quantas o grupo Recentes mostra."),
                    self.config_choice(
                        "sidebar-recent-count",
                        &[
                            ("5", look.recent_count == 5, "5"),
                            ("10", look.recent_count == 10, "10"),
                            ("20", look.recent_count == 20, "20"),
                            ("50", look.recent_count == 50, "50"),
                        ],
                        part("recent_count"),
                        cx,
                    ),
                )
                .unset(part("recent_count"), sidebar.recent_count.is_some()),
            ],
        )
        .aside(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .when(sidebar_is_band(), |this| this.w(px(self.column_width)))
                .child(div().text_xs().text_color(rgb(theme::muted())).child(t!("Prévia")))
                .child(self.sidebar_preview.clone()),
        )
    }

    // The groups the sidebar lists, as a list: those on, in their order,
    // each carried by its grip to another's place; under them, those off,
    // each one click from going on at the end. Chips in a row (before
    // 10/11/2026) did not say the order, cut names at narrow widths and
    // wrapped one group alone onto a second line.
    fn sections_editor(&self, order: &[prime_files_core::config::SidebarSection], cx: &mut Context<Self>) -> Div {
        use prime_files_core::config::SidebarSection;
        let off: Vec<SidebarSection> =
            SidebarSection::ALL.iter().copied().filter(|section| !order.contains(section)).collect();
        let row_base = |id: &'static str, section: SidebarSection| {
            div()
                .id(ElementId::NamedInteger(id.into(), section as u64))
                .h(px(32.0))
                .flex_shrink_0()
                .px(px(6.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .rounded(px(6.0))
        };
        let icon_button = |id: &'static str, section: SidebarSection, path: &'static str, tip: &'static str| {
            div()
                .id(ElementId::NamedInteger(id.into(), section as u64))
                .size(px(24.0))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .cursor_pointer()
                .text_color(rgb(theme::muted()))
                .hover(|style| style.bg(rgb(theme::bg_hover())).text_color(rgb(theme::fg())))
                .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip).build(window, cx))
                .child(Icon::new(Icon::empty()).path(path).size_3())
        };
        let name_text = |name: &'static str, color: u32| {
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_sm()
                .text_color(rgb(color))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(name)
        };

        let look = self.config.sidebar.look();
        let hovered = self.sidebar_preview.read(cx).hovered;
        let on_rows: Vec<AnyElement> = order.iter().enumerate().map(|(position, &section)| {
            let open = self.open_group == Some(section);
            let customized = look.group(section) != Default::default();
            let options = open.then(|| self.section_options(section, cx));
            let name = section_name(section);
            let drop_order = order.to_vec();
            let remove_order: Vec<SidebarSection> = order.iter().copied().filter(|kept| *kept != section).collect();
            let row = row_base("sidebar-section-on", section)
                .bg(rgb(theme::bg_secondary()))
                .border_1()
                .border_color(rgb(theme::border()))
                .cursor(gpui::CursorStyle::OpenHand)
                .hover(|style| style.border_color(rgb(theme::gray_500())))
                // Pointed at, here or in the preview: both show which it is.
                .when(hovered == Some(section), |this| {
                    this.bg(rgb(theme::accent_subtle())).border_color(rgb(theme::accent()))
                })
                .on_drag(SectionDrag { section, name }, |drag, _, _, cx| cx.new(|_| drag.clone()))
                // The line over the row says where the group lands.
                .drag_over::<SectionDrag>(|style, _, _, _| style.border_color(rgb(theme::accent())).bg(rgb(theme::accent_subtle())))
                .on_drop(cx.listener(move |page, drag: &SectionDrag, _, cx| {
                    page.pick(sections_pick(&moved_section(&drop_order, drag.section, section)), cx);
                }))
                .child(
                    Icon::new(Icon::empty())
                        .path("icons/grip-vertical.svg")
                        .size_4()
                        .text_color(rgb(theme::muted())),
                )
                .child(
                    div()
                        .w(px(16.0))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(rgb(theme::muted()))
                        .child(format!("{}", position + 1)),
                )
                .child(name_text(name, theme::fg()))
                .child(
                    icon_button("sidebar-section-options", section, "icons/settings.svg", t!("Configurar grupo"))
                        .when(open, |this| this.bg(rgb(theme::bg_hover())).text_color(rgb(theme::fg())))
                        // Accented while the group has settings of its own.
                        .when(customized, |this| this.text_color(rgb(theme::accent())))
                        .on_click(cx.listener(move |page, _, _, cx| {
                            page.open_group = if open { None } else { Some(section) };
                            cx.notify();
                        })),
                )
                .child(
                    icon_button("sidebar-section-remove", section, "icons/minus.svg", t!("Tirar da barra"))
                        .on_click(cx.listener(move |page, _, _, cx| page.pick(sections_pick(&remove_order), cx))),
                );
            div()
                .id(ElementId::NamedInteger("sidebar-section-whole".into(), section as u64))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .on_hover(cx.listener(move |page, over: &bool, _, cx| {
                    page.sidebar_preview.update(cx, |preview, cx| preview.hover(section, *over, cx));
                }))
                .child(row)
                .children(options)
                .into_any_element()
        }).collect();
        let off_rows = off.iter().map(|&section| {
            let name = section_name(section);
            let mut added = order.to_vec();
            added.push(section);
            row_base("sidebar-section-off", section)
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new(t!("Pôr na barra")).build(window, cx))
                .on_click(cx.listener(move |page, _, _, cx| page.pick(sections_pick(&added), cx)))
                .child(div().w(px(16.0)).flex().flex_shrink_0().justify_center().text_color(rgb(theme::muted())).child(
                    Icon::new(gpui_component::IconName::Plus).size_3(),
                ))
                .child(div().w(px(16.0)).flex_shrink_0())
                .child(name_text(name, theme::fg_secondary()))
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .children(on_rows)
            .when(!off.is_empty(), |this| {
                this.child(
                    div()
                        .pt(px(8.0))
                        .pb(px(2.0))
                        .px(px(6.0))
                        .text_xs()
                        .text_color(rgb(theme::muted()))
                        .child(t!("Fora da barra")),
                )
                .children(off_rows)
            })
    }

    // A group's own options, under its row: each left as the sidebar's or
    // set for this group alone. Only those the group has a use for.
    fn section_options(&self, section: config::SidebarSection, cx: &mut Context<Self>) -> Div {
        use config::{DriveLabel, DriveUsage, QuickOrder, QuickShow, SidebarDensity, SidebarSection};
        let look = self.config.sidebar.look();
        let own = look.group(section);
        let table = section.table();
        let follow = t!("Como a barra");
        let shown = t!("Ligado");
        let toggle = |value: Option<bool>| {
            vec![(t!("Ligado"), value == Some(true), "true"), (t!("Desligado"), value == Some(false), "false")]
        };
        // For what shows unless turned off: "Ligado" is the key left out.
        let hide = |value: Option<bool>| vec![(t!("Desligado"), value == Some(false), "false")];

        // (label, the choice that leaves the key out, the others, key)
        type Line = (&'static str, &'static str, Vec<(&'static str, bool, &'static str)>, &'static str);
        let mut lines: Vec<Line> = Vec::new();
        match section {
            SidebarSection::QuickAccess | SidebarSection::Favorites | SidebarSection::UserFolders => {
                let limits = vec![
                    ("5", own.limit == Some(5), "5"),
                    ("10", own.limit == Some(10), "10"),
                    ("20", own.limit == Some(20), "20"),
                ];
                lines.push((t!("Máximo de itens"), t!("Todos"), limits, "limit"));
                if section == SidebarSection::QuickAccess {
                    let show = vec![
                        (t!("Só fixados"), own.show == Some(QuickShow::Pinned), "\"pinned\""),
                        (t!("Só frequentes"), own.show == Some(QuickShow::Frequent), "\"frequent\""),
                    ];
                    lines.insert(0, (t!("O que mostrar"), t!("Tudo"), show, "show"));
                    let order = vec![
                        (t!("Frequentes primeiro"), own.order == Some(QuickOrder::FrequentFirst), "\"frequent-first\""),
                        (t!("Nome"), own.order == Some(QuickOrder::Name), "\"name\""),
                    ];
                    lines.insert(1, (t!("Ordem"), "Windows", order, "order"));
                    if own.show != Some(QuickShow::Pinned) {
                        let frequent = vec![
                            ("3", own.frequent_limit == Some(3), "3"),
                            ("5", own.frequent_limit == Some(5), "5"),
                            ("10", own.frequent_limit == Some(10), "10"),
                        ];
                        lines.push((t!("Máximo de frequentes"), t!("Todos"), frequent, "frequent_limit"));
                    }
                    let on = |value: Option<bool>| vec![(t!("Ligado"), value == Some(true), "true")];
                    lines.push((t!("Abrir em árvore"), t!("Desligado"), on(own.tree), "tree"));
                    lines.push((t!("Mostrar em que pasta está"), t!("Desligado"), on(own.parents), "parents"));
                    lines.push((t!("Ícone de fixado"), shown, hide(own.pins), "pins"));
                }
            }
            SidebarSection::Tags => lines.push((t!("Número de itens"), shown, hide(own.counts), "counts")),
            SidebarSection::Bookmarks => lines.push((t!("Novo grupo"), shown, hide(own.add_row), "add_row")),
            SidebarSection::Network => {
                lines.push((t!("Adicionar local de rede"), shown, hide(own.add_row), "add_row"))
            }
            SidebarSection::Drives | SidebarSection::ThisPc => {
                // This PC is a tree whatever the sidebar's own switch says.
                lines.push(if section == SidebarSection::ThisPc {
                    (t!("Discos em árvore"), shown, hide(own.tree), "tree")
                } else {
                    (t!("Discos em árvore"), follow, toggle(own.tree), "tree")
                });
                lines.push((t!("Linhas da árvore"), follow, toggle(own.tree_lines), "tree_lines"));
                let usage = vec![
                    (t!("Nenhum"), own.drive_usage == Some(DriveUsage::None), "\"none\""),
                    (t!("Ao lado"), own.drive_usage == Some(DriveUsage::Beside), "\"beside\""),
                    (t!("Embaixo"), own.drive_usage == Some(DriveUsage::Below), "\"below\""),
                ];
                lines.push((t!("Uso dos discos"), follow, usage, "drive_usage"));
                let labels = vec![
                    (t!("Disco (C:)"), own.drive_label == Some(DriveLabel::Name), "\"name\""),
                    (t!("C: Disco"), own.drive_label == Some(DriveLabel::LetterFirst), "\"letter-first\""),
                    ("C:", own.drive_label == Some(DriveLabel::Letter), "\"letter\""),
                ];
                lines.push((t!("Nome dos discos"), follow, labels, "drive_label"));
                lines.push((t!("Celulares e câmeras"), shown, hide(own.devices), "devices"));
            }
            SidebarSection::Recent => {}
        }
        // This PC is its own title.
        if section != SidebarSection::ThisPc {
            lines.push((t!("Título do grupo"), follow, toggle(own.headers), "headers"));
        }
        lines.push((t!("Grupo em cartão"), follow, toggle(own.cards), "cards"));
        let heights = vec![
            (t!("Compacta"), own.density == Some(SidebarDensity::Compact), "\"compact\""),
            (t!("Normal"), own.density == Some(SidebarDensity::Normal), "\"normal\""),
            (t!("Confortável"), own.density == Some(SidebarDensity::Comfortable), "\"comfortable\""),
        ];
        lines.push((t!("Altura das linhas"), follow, heights, "density"));

        let mut drawn: Vec<(&'static str, Div)> = Vec::new();
        if section == SidebarSection::Recent {
            let options: Vec<_> = [("5", 5), ("10", 10), ("20", 20), ("50", 50)]
                .into_iter()
                .map(|(name, count)| (name, look.recent_count == count, name))
                .collect();
            let chips = self.config_choice("group-recent-count", &options, ("sidebar", "recent_count"), cx);
            drawn.push((t!("Máximo de itens"), chips));
        }
        for (label, unset, options, key) in lines {
            // A value set by hand in the file, off every chip, is still set.
            let set = options.iter().any(|option| option.1) || (key == "limit" && own.limit.is_some())
                || (key == "frequent_limit" && own.frequent_limit.is_some());
            let mut picks = vec![(unset, !set, Pick::Unset(table, key))];
            picks.extend(
                options
                    .into_iter()
                    .map(|(name, chosen, value)| (name, chosen, Pick::Config(table, key, SharedString::from(value)))),
            );
            // `true` by hand where only `false` is a choice reads as shown.
            drawn.push((label, self.chips(key, &picks, false, cx)));
        }
        div()
            .w_full()
            .px(px(12.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(rgb(theme::border()))
            .children(drawn.into_iter().map(|(label, chips)| {
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_x(px(12.0))
                    .gap_y(px(4.0))
                    .child(div().flex_shrink_0().text_sm().text_color(rgb(theme::fg_secondary())).child(label))
                    .child(div().flex_shrink_0().child(chips))
            }))
    }

    // Which side of the window a panel docks to. The same choice a bubble of
    // the listing's edges makes, and the grip when it is shown.
    fn dock_row(
        &self,
        key: &'static str,
        id: &'static str,
        label: &'static str,
        side: DockSide,
        default: DockSide,
        cx: &mut Context<Self>,
    ) -> Row {
        let options = [
            (t!("Esquerda"), DockSide::Left),
            (t!("Direita"), DockSide::Right),
            (t!("Em cima"), DockSide::Top),
            (t!("Embaixo"), DockSide::Bottom),
        ];
        let options: Vec<(&'static str, bool, &'static str)> = options
            .into_iter()
            .map(|(name, option)| {
                let value: &'static str = match option {
                    DockSide::Left => "\"left\"",
                    DockSide::Right => "\"right\"",
                    DockSide::Top => "\"top\"",
                    DockSide::Bottom => "\"bottom\"",
                };
                (name, side == option, value)
            })
            .collect();
        let default_value = match default {
            DockSide::Left => "\"left\"",
            DockSide::Right => "\"right\"",
            DockSide::Top => "\"top\"",
            DockSide::Bottom => "\"bottom\"",
        };
        Row::hint(
            label,
            t!("Também dá para puxar uma borda da lista e soltar na bolha do painel."),
            self.config_choice(id, &options, ("layout", key), cx),
        )
        .reset(("layout", key), side == default, default_value)
    }

    // Languages are offered by their own names, untranslated, so a person who
    // cannot read the current one still finds theirs.
    fn language_row(&self, cx: &mut Context<Self>) -> Row {
        let chosen = Lang::parse(&self.config.ui.language);
        let mut options: Vec<(&'static str, bool, SharedString)> =
            vec![(t!("Automático"), chosen.is_none(), SharedString::from("\"auto\""))];
        for lang in Lang::ALL {
            options.push((lang.native_name(), chosen == Some(lang), SharedString::from(format!("\"{}\"", lang.code()))));
        }
        let options: Vec<_> = options
            .into_iter()
            .map(|(label, selected, value)| (label, selected, Pick::Config("ui", "language", value)))
            .collect();
        Row::hint(
            t!("Idioma"),
            tf!(
                "Automático segue o formato regional do Windows (Hora e idioma › Região); neste computador, {language}.",
                language = i18n::detected().native_name()
            ),
            self.chips("language", &options, false, cx),
        )
        .wide()
        .reset(("ui", "language"), chosen.is_none(), "\"auto\"")
    }

    fn menu(&self, cx: &mut Context<Self>) -> Vec<Group> {
        let menu = &self.config.menu;
        let default = config::Menu::default();
        let minimal = (
            vec!["copy", "copy_path", "rename", "delete"],
            vec!["new_tab", "more_options", "customize"],
        );
        let complete = (config::MENU_QUICK_ALL.to_vec(), vec![
            "new_tab", "windows", "copy_path", "properties", "tags", "more_options", "customize",
        ]);
        let is = |quick: &[&str], items: &[&str]| {
            menu.quick.iter().map(String::as_str).eq(quick.iter().copied())
                && menu.items.iter().map(String::as_str).eq(items.iter().copied())
        };
        let presets: Vec<(&'static str, bool, Pick)> = vec![
            (t!("Minimalista"), is(&minimal.0, &minimal.1), Pick::MenuPreset(minimal.0.clone(), minimal.1.clone())),
            (t!("Padrão"), *menu == default || is(config::MENU_QUICK_DEFAULT, config::MENU_ITEMS_DEFAULT), Pick::MenuPreset(config::MENU_QUICK_DEFAULT.to_vec(), config::MENU_ITEMS_DEFAULT.to_vec())),
            (t!("Completo"), is(&complete.0, &complete.1), Pick::MenuPreset(complete.0.clone(), complete.1.clone())),
        ];
        let mut groups = vec![
            Group::new(vec![
                Row::hint(
                    t!("Menu clássico do Windows"),
                    t!("O botão direito abre direto o menu antigo do Windows, com Renomear, Copiar e Colar escritos, sem passar por \"Mostrar mais opções\". As opções abaixo valem só para o menu do Prime Files."),
                    self.switch("menu-classic", menu.classic, ("menu", "classic"), cx),
                )
                .reset(("menu", "classic"), !menu.classic, "false"),
                Row::hint(
                    t!("Estilo do menu"),
                    t!("Um ponto de partida; depois ajuste cada item abaixo."),
                    self.chips("menu-preset", &presets, false, cx),
                ),
                Row::hint(
                    t!("Testar"),
                    t!("Clique com o botão direito no arquivo para abrir o menu como ele está agora."),
                    self.menu_tester(cx),
                ),
            ]),
            Group::titled(
                t!("Ícones no topo"),
                vec![
                    Row::hint(
                        t!("Botões rápidos"),
                        t!("A fileira de ícones em cima do menu. Ligue, desligue e use as setas para mudar a ordem."),
                        self.order_editor("menu-quick", "quick", &menu.quick, config::MENU_QUICK_ALL, cx),
                    )
                    .wide()
                    .reset(("menu", "quick"), menu.quick == default.quick, "[\"cut\", \"copy\", \"copy_path\", \"rename\", \"delete\"]"),
                ],
            ),
            Group::titled(
                t!("Itens"),
                vec![
                    Row::hint(
                        t!("Itens do menu"),
                        t!("\"Itens do Windows\" são os do Windows e dos programas instalados (Abrir com, Enviar para, 7-Zip…). Desligue para um menu curto, só com o que está aqui."),
                        self.order_editor("menu-items", "items", &menu.items, config::MENU_ITEMS_ALL, cx),
                    )
                    .wide()
                    .reset(
                        ("menu", "items"),
                        menu.items == default.items,
                        "[\"new_tab\", \"windows\", \"copy_path\", \"tags\", \"more_options\", \"customize\"]",
                    ),
                ],
            ),
        ];
        let hidden = if menu.hidden.is_empty() {
            div()
                .text_xs()
                .text_color(rgb(theme::muted()))
                .child(t!("Nenhum. Clique com o botão direito num item do Windows, no menu, para escondê-lo."))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.0))
                .children(menu.hidden.iter().enumerate().map(|(ix, label)| {
                    let rest: Vec<String> =
                        menu.hidden.iter().enumerate().filter(|(other, _)| *other != ix).map(|(_, label)| label.clone()).collect();
                    let pick = Pick::Config("menu", "hidden", SharedString::from(toml_list(&rest)));
                    div()
                        .id(ElementId::NamedInteger("menu-hidden".into(), ix as u64))
                        .h(px(26.0))
                        .pl(px(10.0))
                        .pr(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(rgb(theme::border()))
                        .text_sm()
                        .text_color(rgb(theme::fg_secondary()))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(theme::bg_hover())).text_color(rgb(theme::fg())))
                        .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new(t!("Mostrar de novo")).build(window, cx))
                        .on_click(cx.listener(move |page, _event, _window, cx| page.pick(pick.clone(), cx)))
                        .child(label.clone())
                        .child(Icon::new(Icon::empty()).path("icons/close.svg").size_3())
                }))
                .into_any_element()
        };
        groups.push(Group::titled(
            t!("Itens do Windows escondidos"),
            vec![Row::hint(
                t!("Escondidos"),
                t!("Clique com o botão direito num item do Windows, no menu, para escondê-lo. Clique aqui para trazê-lo de volta."),
                hidden,
            )
            .wide()],
        ));
        groups
    }

    // A list of every id `all` knows: the chosen ones first, in their order,
    // each with a switch and arrows; the rest after them, off. Every change
    // writes the whole list to `[menu] key`.
    fn order_editor(&self, id: &'static str, key: &'static str, chosen: &[String], all: &[&str], cx: &mut Context<Self>) -> Div {
        let chosen: Vec<String> = chosen
            .iter()
            .filter(|item| all.contains(&item.as_str()))
            .fold(Vec::new(), |mut seen, item| {
                if !seen.contains(item) {
                    seen.push(item.clone());
                }
                seen
            });
        let rest: Vec<String> = all.iter().filter(|item| !chosen.iter().any(|on| on == *item)).map(|item| item.to_string()).collect();
        let write = move |list: Vec<String>| Pick::Config("menu", key, SharedString::from(toml_list(&list)));
        let count = chosen.len();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (ix, item) in chosen.iter().chain(rest.iter()).enumerate() {
            let on = ix < count;
            let Some((label, icon)) = crate::explorer::context_menu::menu_entry_info(item) else {
                continue;
            };
            let toggled = if on {
                chosen.iter().filter(|other| *other != item).cloned().collect()
            } else {
                let mut list = chosen.clone();
                list.push(item.clone());
                list
            };
            let arrow = |direction: i32, cx: &mut Context<Self>| -> AnyElement {
                let target = ix as i32 + direction;
                let usable = on && target >= 0 && (target as usize) < count;
                let mut moved = chosen.clone();
                if usable {
                    moved.swap(ix, target as usize);
                }
                let pick = write(moved);
                div()
                    .id(ElementId::NamedInteger(SharedString::from(format!("{id}-{}", if direction < 0 { "up" } else { "down" })), ix as u64))
                    .size(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .text_color(rgb(if usable { theme::fg_secondary() } else { theme::border() }))
                    .when(usable, |this| {
                        this.cursor_pointer()
                            .hover(|style| style.bg(rgb(theme::bg_hover())).text_color(rgb(theme::fg())))
                            .on_click(cx.listener(move |page, _event, _window, cx| page.pick(pick.clone(), cx)))
                    })
                    .child(
                        Icon::new(Icon::empty())
                            .path(if direction < 0 { "icons/chevron-up.svg" } else { "icons/chevron-down.svg" })
                            .size_4(),
                    )
                    .into_any_element()
            };
            let up = arrow(-1, cx);
            let down = arrow(1, cx);
            let pick = write(toggled);
            rows.push(
                div()
                    .h(px(34.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .rounded(px(6.0))
                    .when(ix + 1 < count + rest.len(), |this| this.border_b_1().border_color(rgb(theme::border())))
                    .child(
                        div()
                            .id(ElementId::NamedInteger(SharedString::from(format!("{id}-toggle")), ix as u64))
                            .size(px(18.0))
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.0))
                            .border_1()
                            .cursor_pointer()
                            .map(|this| {
                                if on {
                                    this.bg(rgb(theme::accent())).border_color(rgb(theme::accent())).text_color(rgb(theme::accent_fg()))
                                } else {
                                    this.border_color(rgb(theme::border_hover()))
                                }
                            })
                            .on_click(cx.listener(move |page, _event, _window, cx| page.pick(pick.clone(), cx)))
                            .when(on, |this| this.child(Icon::new(Icon::empty()).path("icons/check.svg").size_3())),
                    )
                    .child(
                        Icon::new(Icon::empty())
                            .path(icon)
                            .size_4()
                            .text_color(rgb(if on { theme::fg() } else { theme::muted() })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_sm()
                            .text_color(rgb(if on { theme::fg() } else { theme::muted() }))
                            .child(label),
                    )
                    .when(on, |this| this.child(up).child(down))
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .max_w(px(460.0))
            .p(px(4.0))
            .rounded(px(8.0))
            .bg(rgb(theme::bg()))
            .border_1()
            .border_color(rgb(theme::border()))
            .children(rows)
    }

    fn appearance(&self, cx: &mut Context<Self>) -> Vec<Group> {
        let mode = self.config.theme.mode;
        let accent = self.config.theme.accent.trim().to_string();
        let custom = accent.starts_with('#') && theme::parse_accent(&accent).is_some();
        let ui = &self.config.ui;

        let swatches = div().flex().flex_row().flex_wrap().gap_1().children(
            theme::NAMED_ACCENTS.iter().zip(ACCENT_LABELS).map(|(&(name, color), &label)| {
                let selected = accent.eq_ignore_ascii_case(name)
                    || (color.is_none() && theme::parse_accent(&accent).is_none());
                let swatch = color.unwrap_or_else(theme::palette_accent);
                div()
                    .id(ElementId::Name(SharedString::from(format!("accent-{name}"))))
                    .w(px(64.0))
                    .py(px(6.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                    .on_click(cx.listener(move |page, _event, _window, cx| {
                        page.write("theme", "accent", format!("\"{name}\""), cx);
                    }))
                    .child(
                        div()
                            .size(px(28.0))
                            .rounded_full()
                            .bg(rgb(swatch))
                            .border_2()
                            .border_color(rgb(if selected { theme::fg() } else { theme::bg_secondary() })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if selected { theme::fg() } else { theme::fg_secondary() }))
                            .child(tr(label)),
                    )
            }),
        )
        .child(self.custom_accent(false, cx));

        vec![
            Group::titled(
                t!("Cores"),
                vec![
                    Row::new(
                        t!("Tema"),
                        None,
                        self.config_choice(
                            "theme-mode",
                            &[
                                ("Prime Glass", mode == ThemeMode::Glass, "\"glass\""),
                                (t!("Escuro"), mode == ThemeMode::Dark, "\"dark\""),
                                (t!("Claro"), mode == ThemeMode::Light, "\"light\""),
                                (t!("Igual ao Windows"), mode == ThemeMode::System, "\"system\""),
                            ],
                            ("theme", "mode"),
                            cx,
                        ),
                    )
                    .reset(("theme", "mode"), mode == ThemeMode::Glass, "\"glass\""),
                    Row::hint(
                        "Glass transparency",
                        "Desktop visibility (0–85%). Text and icons remain opaque; requires a desktop compositor.",
                        div().flex().items_center().gap_3().w(px(240.))
                            .child(gpui_component::slider::Slider::new(&self.glass_slider).disabled(mode!=ThemeMode::Glass).w(px(180.)))
                            .child(format!("{}%",self.glass_slider.read(cx).value())),
                    ).reset(("theme","glass_transparency"),self.config.theme.glass_transparency==45,"45"),
                    Row::hint(
                        t!("Cor de destaque"),
                        if custom {
                            t!("O config.toml tem uma cor própria; escolher uma aqui a substitui.")
                        } else {
                            t!("Seleção, abas ativas e botões.")
                        },
                        swatches,
                    )
                    .wide()
                    .reset(("theme", "accent"), accent.eq_ignore_ascii_case("prime"), "\"prime\""),
                ],
            ),
            Group::titled(
                t!("Lista"),
                vec![
                    Row::hint(
                        t!("Rolagem suave"),
                        t!("Deslizar em vez de pular a cada giro da roda."),
                        self.config_choice(
                            "scroll-smoothness",
                            &[
                                (t!("Desligada"), ui.scroll_smoothness == 0, "0"),
                                (t!("Dura"), ui.scroll_smoothness == 25, "25"),
                                (t!("Média"), ui.scroll_smoothness == 50, "50"),
                                (t!("Suave"), ui.scroll_smoothness == 75, "75"),
                                (t!("Muito suave"), ui.scroll_smoothness == 100, "100"),
                            ],
                            ("ui", "scroll_smoothness"),
                            cx,
                        ),
                    )
                    .reset(("ui", "scroll_smoothness"), ui.scroll_smoothness == 50, "50"),
                    Row::hint(
                        t!("Linhas do nome nos ícones"),
                        t!("Quantas linhas um nome ocupa no modo Ícones, em qualquer zoom; o resto vira \"…\"."),
                        self.config_choice(
                            "name-lines",
                            &[
                                (t!("Sem limite"), ui.name_lines == 0, "0"),
                                ("1", ui.name_lines == 1, "1"),
                                ("2", ui.name_lines == 2, "2"),
                                ("3", ui.name_lines == 3, "3"),
                                ("4", ui.name_lines == 4, "4"),
                            ],
                            ("ui", "name_lines"),
                            cx,
                        ),
                    )
                    .reset(("ui", "name_lines"), ui.name_lines == 0, "0"),
                ],
            ),
        ]
    }

    // Each choice offers the default among its options, so a fresh config
    // always shows one selected.
    fn compact(&self, cx: &mut Context<Self>) -> Vec<Group> {
        let compact = &self.config.compact;
        let enabled = compact.enabled;
        let mut groups = vec![Group::new(vec![
            Row::hint(
                t!("Modo compacto"),
                t!("Esconde as barras escolhidas, deixando só a lista; cada uma desliza para fora quando o mouse encosta na borda dela, como no Zen Browser."),
                self.switch("compact-enabled", enabled, ("compact", "enabled"), cx),
            )
            .reset(("compact", "enabled"), !enabled, "false"),
        ])];
        groups.push(Group::titled(
            t!("Prévia"),
            vec![Row::hint(
                t!("Teste nas bordas"),
                if enabled {
                    t!("Passe o mouse nas bordas da janela de exemplo: as barras escondidas saem com a espera e a animação escolhidas.")
                } else {
                    t!("O modo está desligado, mas dá para testar: passe o mouse nas bordas da janela de exemplo.")
                },
                self.compact_preview(cx),
            )
            .wide()],
        ));
        // Always listed, even with the mode off: hidden behind the switch they
        // looked removed, and they can be set up before turning the mode on.
        groups.push(Group::titled(
            t!("O que esconder"),
            vec![
                Row::hint(
                    t!("Barras"),
                    t!("Somem até o mouse encostar na borda."),
                    self.config_toggles(
                        "compact-hide",
                        "compact",
                        &[
                            (t!("Abas"), compact.hide_tabs, "hide_tabs"),
                            (t!("Barra de rota"), compact.hide_header, "hide_header"),
                            (t!("Barra lateral"), compact.hide_sidebar, "hide_sidebar"),
                            (t!("Visualizador"), compact.hide_preview, "hide_preview"),
                            (t!("Barra de baixo"), compact.hide_bottom_bar, "hide_bottom_bar"),
                        ],
                        cx,
                    ),
                ),
                Row::hint(
                    t!("Como as barras aparecem"),
                    t!("Por cima da lista ou empurrando ela."),
                    self.config_choice(
                        "compact-overlay",
                        &[(t!("Por cima"), compact.overlay, "true"), (t!("Empurrando"), !compact.overlay, "false")],
                        ("compact", "overlay"),
                        cx,
                    ),
                )
                .reset(("compact", "overlay"), compact.overlay, "true"),
                Row::hint(
                    t!("Moldura"),
                    t!("Cantos arredondados em volta da lista, como no Zen."),
                    self.config_choice(
                        "compact-frame",
                        &[
                            (t!("Sem"), compact.frame_px == 0, "0"),
                            (t!("Fina"), compact.frame_px == 4, "4"),
                            (t!("Média"), compact.frame_px == 8, "8"),
                            (t!("Larga"), compact.frame_px == 12, "12"),
                        ],
                        ("compact", "frame_px"),
                        cx,
                    ),
                )
                .reset(("compact", "frame_px"), compact.frame_px == 8, "8"),
            ],
        ));
        groups.push(Group::titled(
            t!("Tempo e movimento"),
            vec![
                Row::hint(
                    t!("Espera para aparecer"),
                    t!("Quanto tempo o mouse fica na borda antes de a barra sair."),
                    self.config_choice(
                        "compact-reveal-delay",
                        &[
                            (t!("Nenhuma"), compact.reveal_delay_ms == 0, "0"),
                            (t!("Curta"), compact.reveal_delay_ms == 100, "100"),
                            (t!("Média"), compact.reveal_delay_ms == 300, "300"),
                            (t!("Longa"), compact.reveal_delay_ms == 600, "600"),
                        ],
                        ("compact", "reveal_delay_ms"),
                        cx,
                    ),
                )
                .reset(("compact", "reveal_delay_ms"), compact.reveal_delay_ms == 100, "100"),
                Row::hint(
                    t!("Espera para sumir"),
                    t!("Quanto tempo a barra fica depois que o mouse sai dela."),
                    self.config_choice(
                        "compact-hide-delay",
                        &[
                            (t!("Nenhuma"), compact.hide_delay_ms == 0, "0"),
                            (t!("Curta"), compact.hide_delay_ms == 150, "150"),
                            (t!("Média"), compact.hide_delay_ms == 400, "400"),
                            (t!("Longa"), compact.hide_delay_ms == 1000, "1000"),
                        ],
                        ("compact", "hide_delay_ms"),
                        cx,
                    ),
                )
                .reset(("compact", "hide_delay_ms"), compact.hide_delay_ms == 400, "400"),
                Row::hint(
                    t!("Animação"),
                    t!("Duração do deslizar. Desligada, as barras aparecem e somem de uma vez."),
                    self.config_choice(
                        "compact-animation",
                        &[
                            (t!("Desligada"), compact.animation_ms == 0, "0"),
                            (t!("Rápida"), compact.animation_ms == 120, "120"),
                            (t!("Média"), compact.animation_ms == 220, "220"),
                            (t!("Lenta"), compact.animation_ms == 400, "400"),
                        ],
                        ("compact", "animation_ms"),
                        cx,
                    ),
                )
                .reset(("compact", "animation_ms"), compact.animation_ms == 220, "220"),
                Row::hint(
                    t!("Área de ativação"),
                    t!("Largura da faixa em cada borda que chama a barra."),
                    self.config_choice(
                        "compact-edge",
                        &[
                            (t!("Fina"), compact.edge_px == 4, "4"),
                            (t!("Média"), compact.edge_px == 8, "8"),
                            (t!("Larga"), compact.edge_px == 16, "16"),
                        ],
                        ("compact", "edge_px"),
                        cx,
                    ),
                )
                .reset(("compact", "edge_px"), compact.edge_px == 8, "8"),
            ],
        ));
        groups
    }

    fn files(&self, cx: &mut Context<Self>) -> Vec<Group> {
        let ui = &self.config.ui;
        vec![Group::new(vec![
            Row::hint(
                t!("Mostrar itens ocultos"),
                t!("Arquivos e pastas marcados como ocultos."),
                self.switch("show-hidden", ui.show_hidden, ("ui", "show_hidden"), cx),
            )
            .reset(("ui", "show_hidden"), !ui.show_hidden, "false"),
            Row::hint(
                t!("Pastas com a primeira imagem"),
                t!("No modo Ícones, cada pasta aparece como a primeira foto ou vídeo dentro dela, em tamanho cheio."),
                self.switch("folder-previews", ui.folder_previews, ("ui", "folder_previews"), cx),
            )
            .reset(("ui", "folder_previews"), !ui.folder_previews, "false"),
            Row::hint(
                t!("Detalhes ao passar o mouse"),
                t!("Parar o ponteiro num arquivo mostra o tipo, o tamanho, as dimensões de uma imagem ou a duração de um vídeo."),
                self.switch("info-tips", ui.info_tips, ("ui", "info_tips"), cx),
            )
            .reset(("ui", "info_tips"), ui.info_tips, "true"),
            Row::hint(
                t!("Letra pula para o nome"),
                t!("Uma letra digitada na lista seleciona o primeiro nome que começa com ela, como no Explorador, em vez de filtrar. A mesma letra de novo vai para o próximo."),
                self.switch("type-to-select", ui.type_to_select, ("ui", "type_to_select"), cx),
            )
            .reset(("ui", "type_to_select"), !ui.type_to_select, "false"),
            Row::hint(
                t!("Rolagem contínua"),
                t!("Ao chegar ao fim da lista, continua do começo."),
                self.switch("infinite-scroll", ui.infinite_scroll, ("ui", "infinite_scroll"), cx),
            )
            .reset(("ui", "infinite_scroll"), !ui.infinite_scroll, "false"),
            Row::hint(
                t!("Ordenação padrão"),
                t!("Como cada pasta é ordenada ao abrir."),
                self.config_choice(
                    "default-sort",
                    &[
                        (t!("Nome"), ui.default_sort == SortOrder::Name, "\"name\""),
                        (t!("Modificado"), ui.default_sort == SortOrder::Modified, "\"modified\""),
                        (t!("Tamanho"), ui.default_sort == SortOrder::Size, "\"size\""),
                        (t!("Tipo"), ui.default_sort == SortOrder::Kind, "\"kind\""),
                        (t!("Criado"), ui.default_sort == SortOrder::Created, "\"created\""),
                    ],
                    ("ui", "default_sort"),
                    cx,
                ),
            )
            .reset(("ui", "default_sort"), ui.default_sort == SortOrder::Name, "\"name\""),
            Row::hint(
                t!("Direção da ordenação"),
                t!("Crescente: A→Z, menor e mais antigo primeiro. Pastas em que você mudou a ordem guardam a delas."),
                self.config_choice(
                    "default-sort-direction",
                    &[
                        (t!("Crescente"), !ui.default_sort_descending, "false"),
                        (t!("Decrescente"), ui.default_sort_descending, "true"),
                    ],
                    ("ui", "default_sort_descending"),
                    cx,
                ),
            )
            .reset(("ui", "default_sort_descending"), !ui.default_sort_descending, "false"),
            Row::hint(
                t!("Formato da data"),
                t!("Como a coluna Modificado mostra a data: só o dia, ou o dia e a hora."),
                self.config_choice(
                    "date-format",
                    &[
                        (t!("Só data"), ui.date_format == config::DateFormat::Date, "\"date\""),
                        (t!("Data e hora"), ui.date_format == config::DateFormat::DateTime, "\"date_time\""),
                    ],
                    ("ui", "date_format"),
                    cx,
                ),
            )
            .reset(("ui", "date_format"), ui.date_format == config::DateFormat::Date, "\"date\""),
        ])]
    }

    fn media(&self, cx: &mut Context<Self>) -> Vec<Group> {
        let ui = &self.config.ui;
        let delay = ui.hover_audio_delay_ms;
        let mut hover = vec![
            Row::hint(
                t!("Tocar ao passar o mouse"),
                t!("Deixe o mouse parado sobre um arquivo de som na lista para ouvi-lo; tirar o mouse para. Um som por vez, no volume do visualizador."),
                self.switch("hover-audio", ui.hover_audio, ("ui", "hover_audio"), cx),
            )
            .reset(("ui", "hover_audio"), ui.hover_audio, "true"),
        ];
        if ui.hover_audio {
            hover.push(
                Row::hint(
                    t!("Tempo parado antes de tocar"),
                    t!("Curto toca enquanto você passa pela lista; longo só toca o arquivo em que você parou."),
                    self.config_choice(
                        "hover-audio-delay",
                        &[
                            (t!("Na hora"), delay == 0, "0"),
                            ("0,2 s", delay == 200, "200"),
                            ("0,4 s", delay == 400, "400"),
                            ("0,7 s", delay == 700, "700"),
                            ("1 s", delay == 1000, "1000"),
                            ("2 s", delay == 2000, "2000"),
                        ],
                        ("ui", "hover_audio_delay_ms"),
                        cx,
                    ),
                )
                .reset(("ui", "hover_audio_delay_ms"), delay == 400, "400"),
            );
            hover.push(
                Row::hint(
                    t!("Testar o tempo"),
                    t!("Passe o mouse pelos arquivos: cada um começa a tocar depois do tempo escolhido."),
                    self.hover_audio_preview(cx),
                )
                .wide(),
            );
        }
        vec![
            Group::titled(t!("Ouvir passando o mouse"), hover),
            Group::titled(
                t!("Visualizador e ícones"),
                vec![
                    Row::hint(
                        t!("Reprodução automática"),
                        t!("Ao passar pelos arquivos com as setas, vídeos e sons tocam sozinhos, e ao terminar o próximo da pasta começa. Clicar num arquivo abre pausado."),
                        self.switch("preview-autoplay", ui.preview_autoplay, ("ui", "preview_autoplay"), cx),
                    )
                    .reset(("ui", "preview_autoplay"), !ui.preview_autoplay, "false"),
                    Row::hint(
                        t!("Forma de onda nos ícones"),
                        t!("No modo Ícones, arquivos de som mostram a forma de onda no lugar do ícone."),
                        self.switch("audio-waveforms", ui.audio_waveforms, ("ui", "audio_waveforms"), cx),
                    )
                    .reset(("ui", "audio_waveforms"), !ui.audio_waveforms, "false"),
                ],
            ),
        ]
    }

    fn search_section(&self, cx: &mut Context<Self>) -> Vec<Group> {
        let status = crate::explorer::everything::status(cx);
        let state = match (status.building, status.entries) {
            (Some(found), _) => tf!("Indexando… {n} itens até agora", n = found),
            (None, Some(entries)) => match status.built.and_then(|built| built.elapsed().ok()) {
                Some(age) => tf!("{n} itens, atualizado {ago}", n = entries, ago = ago(age)),
                None => tf!("{n} itens", n = entries),
            },
            (None, None) => t!("O índice é criado na primeira busca.").to_string(),
        };
        let building = status.building.is_some();
        use crate::explorer::everything::mft;
        let mft_state = mft::state();
        let (mft_busy, mft_error) = cx
            .try_global::<crate::explorer::everything::Everything>()
            .map_or((false, None), |state| (state.mft_busy, state.mft_error.clone()));
        let mft_text = match (mft_busy, mft_error, mft_state) {
            (true, _, _) => t!("Aguardando a permissão do Windows…").to_string(),
            (false, Some(error), _) => tf!("Não deu certo: {error}", error = error),
            (false, None, mft::State::On) => t!("Ligada").to_string(),
            (false, None, mft::State::Stopped) => t!("O serviço está instalado mas parado.").to_string(),
            (false, None, mft::State::Off) => t!("Desligada").to_string(),
        };
        let mft_on = mft_state == mft::State::On;
        vec![
            Group::new(vec![
                Row::hint(
                    t!("Buscar em todo o computador"),
                    t!("Clique na lupa da barra de baixo ou aperte Ctrl+E e digite qualquer parte do nome. Vários termos filtram juntos, * e ? funcionam, e um termo com \\ procura no caminho."),
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap_2()
                        .child(div().text_xs().text_color(rgb(theme::fg_secondary())).child(state))
                        .when(!building, |this| {
                            this.child(button("everything-rebuild", t!("Reindexar agora"), false).on_click(cx.listener(
                                |_page, _event, _window, cx| crate::explorer::everything::rebuild(cx),
                            )))
                        }),
                ),
                Row::hint(
                    t!("Indexação instantânea"),
                    t!("Lê a tabela dos discos NTFS como o Everything: o índice do computador fica pronto em segundos, também depois de reiniciar. Instala um serviço do Windows, com permissão de administrador uma vez."),
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap_2()
                        // A failure's text can be a whole path: it wraps in a
                        // narrow column instead of pushing the description
                        // into one word a line.
                        .child(
                            div()
                                .max_w(px(280.0))
                                .text_xs()
                                .text_right()
                                .text_color(rgb(theme::fg_secondary()))
                                .child(mft_text),
                        )
                        .when(!mft_busy, |this| {
                            this.child(
                                button("everything-mft", if mft_on { t!("Desativar") } else { t!("Ativar") }, false)
                                    .on_click(cx.listener(move |_page, _event, _window, cx| mft::set(!mft_on, cx))),
                            )
                        }),
                ),
                Row::hint(
                    t!("Como o índice é feito"),
                    t!("Os nomes de todas as unidades fixas ficam guardados neste computador. Com o programa aberto, o que é criado ou renomeado entra na hora; o índice é relido em segundo plano quando passa de 6 horas (30 minutos com a indexação instantânea). Nada sai do computador."),
                    div(),
                ),
            ]),
            Group::titled(
                t!("Outras buscas"),
                vec![
                    Row::hint(
                        t!("Filtrar a pasta"),
                        t!("Comece a digitar na lista: só os nomes da pasta aberta que combinam ficam."),
                        key_cap(t!("Qualquer letra")),
                    ),
                    Row::hint(
                        t!("Buscar nas subpastas"),
                        t!("Procura a partir da pasta aberta, lendo o disco na hora."),
                        key_cap_owned(shortcuts::display(Action::SearchSubfolders).unwrap_or_else(|| t!("Nenhum").to_string())),
                    ),
                ],
            ),
        ]
    }

    fn integrations(&self, cx: &mut Context<Self>) -> Vec<Group> {
        let reveal = self.config.explorer.reveal_from_other_apps;
        let listary_control = match self.listary {
            None => checking().into_any_element(),
            Some(crate::listary::State::NotInstalled) => div()
                .text_xs()
                .text_color(rgb(theme::fg_secondary()))
                .child(t!("Não instalado"))
                .into_any_element(),
            Some(state) => {
                let ours = state == crate::listary::State::Ours;
                self.switch_pick("listary", ours, Pick::Listary(!ours), cx).into_any_element()
            }
        };
        // Three cards by what they are about, each row one short line with
        // the rest behind its "?".
        vec![
            Group::titled(t!("Pastas do Windows"), vec![
                Row::hint(
                    t!("Explorador padrão do Windows"),
                    t!("Pastas, drives e Win+E abrem no Prime Files."),
                    match self.default_explorer {
                        Some(is_default) => self
                            .switch_pick("default-explorer", is_default, Pick::DefaultExplorer(!is_default), cx)
                            .into_any_element(),
                        None => checking().into_any_element(),
                    },
                )
                .more(t!("Pastas, drives, Win+E e o ícone do Explorador na barra de tarefas abrem no Prime Files. Só neste usuário do Windows; desligar devolve tudo ao Explorador.")),
                Row::hint(
                    t!("\"Mostrar na pasta\" abre aqui"),
                    t!("Premiere, navegadores e o menu Iniciar mostram o arquivo aqui."),
                    self.switch("reveal-from-other-apps", reveal, ("explorer", "reveal_from_other_apps"), cx),
                )
                .more(t!("Premiere (Revelar no Explorador), Chrome, Edge e Firefox (Mostrar na pasta, depois de baixar) e o menu Iniciar (Abrir local do arquivo) abrem a pasta no Prime Files, com o arquivo selecionado e piscando em destaque."))
                .reset(("explorer", "reveal_from_other_apps"), reveal, "true"),
                Row::hint(
                    t!("Salvar como no Prime Files"),
                    t!("A janela de salvar dos outros programas vira uma tela do Prime Files."),
                    self.switch(
                        "save-in-prime-files",
                        self.config.explorer.save_in_prime_files,
                        ("explorer", "save_in_prime_files"),
                        cx,
                    ),
                )
                .reset(("explorer", "save_in_prime_files"), self.config.explorer.save_in_prime_files, "true"),
                Row::hint(
                    t!("Prévia ao salvar imagens"),
                    t!("A tela de salvar mostra a imagem que está sendo salva."),
                    self.switch("save-preview", self.config.explorer.save_preview, ("explorer", "save_preview"), cx),
                )
                .reset(("explorer", "save_preview"), self.config.explorer.save_preview, "true")
                .more(t!("Do navegador vem a própria imagem, quando ela está no cache ou já está sendo baixada. De outros programas, a janela deles. Nada sai deste computador.")),
                Row::hint(
                    t!("Abrir arquivos no Prime Files"),
                    t!("A janela de abrir ou importar dos outros programas vira uma tela do Prime Files."),
                    self.switch(
                        "open-in-prime-files",
                        self.config.explorer.open_in_prime_files,
                        ("explorer", "open_in_prime_files"),
                        cx,
                    ),
                )
                .reset(("explorer", "open_in_prime_files"), self.config.explorer.open_in_prime_files, "true"),
                Row::hint(
                    t!("Iniciar com o Windows"),
                    t!("Fica pronto, minimizado, desde a entrada no Windows."),
                    match self.starts_with_windows {
                        Some(on) => self.switch_pick("start-with-windows", on, Pick::StartWithWindows(!on), cx).into_any_element(),
                        None => checking().into_any_element(),
                    },
                )
                .more(t!("Abre minimizado quando você entra no Windows, para que \"Mostrar na pasta\" de qualquer programa caia aqui na hora.")),
            ]),
            Group::titled(t!("Busca rápida"), vec![
                Row::hint(
                    t!("Atalho"),
                    t!("Abre a busca do computador por cima de qualquer programa."),
                    self.quick_shortcut_control(cx),
                )
                .more(t!("Abre a busca do computador por cima de qualquer programa, como o Listary. Numa janela de abrir ou salvar arquivo, o que você escolher vai para ela. Ctrl+K também abre, dentro do Prime Files.")),
            ]),
            Group::titled("Listary", vec![
                Row::hint(t!("Abrir as pastas do Listary aqui"), t!("O Listary é reiniciado ao mudar."), listary_control)
                    .more(t!("Pastas abertas pelo Listary abrem no Prime Files. O Listary é reiniciado ao mudar.")),
            ]),
        ]
    }

    // A key pressed while the quick search waits for its shortcut: a
    // combination (Ctrl, Alt or Win with a key, or an F key) becomes it; Esc
    // gives up. Ctrl or Shift twice is chosen from the chips instead.
    fn record_quick_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let keystroke = &event.keystroke;
        let key = keystroke.key.to_lowercase();
        if shortcuts::MODIFIER_KEYS.contains(&key.as_str()) {
            return;
        }
        let modifiers = keystroke.modifiers;
        self.recording_quick = false;
        if key == "escape" && !(modifiers.control || modifiers.alt || modifiers.shift) {
            cx.notify();
            return;
        }
        match crate::quick_keys::from_keystroke(modifiers.control, modifiers.shift, modifiers.alt, modifiers.platform, &key) {
            Some(setting) => self.write("launcher", "hotkey", format!("\"{setting}\""), cx),
            None => {
                self.status = Some((
                    t!("Esse atalho não serve: use Ctrl, Alt ou Win com uma tecla, ou uma tecla F sozinha.").to_string(),
                    true,
                ));
            }
        }
        cx.notify();
    }

    // The quick search's shortcut: the usual ones as chips, and any other
    // combination recorded.
    fn quick_shortcut_control(&self, cx: &mut Context<Self>) -> Div {
        let current = crate::quick_keys::resolve(&self.config.launcher.hotkey);
        let presets: [(&'static str, &'static str, &'static str); 6] = [
            ("off", "\"off\"", t!("Desligado")),
            ("double-ctrl", "\"double-ctrl\"", "Ctrl 2x"),
            ("double-shift", "\"double-shift\"", "Shift 2x"),
            ("double-alt", "\"double-alt\"", "Alt 2x"),
            ("ctrl+space", "\"ctrl+space\"", t!("Ctrl+Espaço")),
            ("shift+space", "\"shift+space\"", t!("Shift+Espaço")),
        ];
        let custom = !presets.iter().any(|(value, _, _)| *value == current);
        let options: Vec<(&'static str, bool, &'static str)> =
            presets.iter().map(|(value, toml, label)| (*label, *value == current, *toml)).collect();
        let recording = self.recording_quick;
        let record_label = if recording {
            t!("Aperte o atalho… (Esc desiste)").to_string()
        } else if custom {
            crate::quick_keys::describe(&current)
        } else {
            t!("Gravar outro…").to_string()
        };
        div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.0))
            .child(self.config_choice("quick-shortcut", &options, ("launcher", "hotkey"), cx))
            .child(
                div()
                    .id("quick-shortcut-record")
                    .h(px(30.0))
                    .px(px(11.0))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(6.0))
                    .rounded(px(7.0))
                    .border_1()
                    .cursor_pointer()
                    .text_sm()
                    .whitespace_nowrap()
                    .map(|this| {
                        if custom || recording {
                            this.border_color(rgb(theme::accent()))
                                .bg(rgb(theme::accent_subtle()))
                                .text_color(rgb(theme::accent()))
                        } else {
                            this.border_color(rgb(theme::border()))
                                .text_color(rgb(theme::fg_secondary()))
                                .hover(|style| style.bg(rgb(theme::bg_hover())))
                        }
                    })
                    .on_click(cx.listener(|page, _, _, cx| page.pick(Pick::RecordQuickShortcut, cx)))
                    .child(Icon::new(Icon::empty()).path("icons/keyboard.svg").size_4())
                    .child(record_label),
            )
    }

    fn shortcuts(&self, cx: &mut Context<Self>) -> Vec<Group> {
        let bindings = &self.config.keybindings.bindings;
        let customized = shortcuts::ACTIONS.iter().any(|info| bindings.contains_key(info.id));
        let mut groups = vec![Group::new(vec![Row::hint(
            t!("Como mudar"),
            t!("Clique na tecla de um comando e aperte a combinação nova; Esc desiste. Um atalho que já era de outro comando sai dele. Vale na hora."),
            div().when(customized, |this| {
                this.child(button("shortcuts-reset-all", t!("Restaurar todos"), false).on_click(cx.listener(
                    |page, _event, _window, cx| page.pick(Pick::ResetAllShortcuts, cx),
                )))
            }),
        )])];
        let mut current: Option<(&'static str, Vec<Row>)> = None;
        for info in shortcuts::ACTIONS {
            if current.as_ref().is_some_and(|(group, _)| *group != info.group) {
                if let Some((group, rows)) = current.take() {
                    groups.push(Group::titled(tr(group), rows));
                }
            }
            let row = self.shortcut_row(info, bindings.contains_key(info.id), cx);
            current.get_or_insert_with(|| (info.group, Vec::new())).1.push(row);
        }
        if let Some((group, rows)) = current {
            groups.push(Group::titled(tr(group), rows));
        }
        groups.push(Group::titled(
            t!("Fixos"),
            FIXED_KEYS.iter().map(|(keys, what)| Row::new(tr(what), None, key_cap(tr(keys)))).collect(),
        ));
        groups
    }

    // A command, its keys as a button that records new ones, and a button to
    // leave it with none.
    fn shortcut_row(&self, info: &'static shortcuts::ActionInfo, customized: bool, cx: &mut Context<Self>) -> Row {
        let action = info.action;
        let recording = self.recording == Some(action);
        let keys: Vec<String> = shortcuts::chords(action).iter().map(Chord::display).collect();
        let has_keys = !keys.is_empty();
        let shown = if recording {
            t!("Aperte as teclas…").to_string()
        } else if has_keys {
            // Spellings of one key on other layouts are not worth a line.
            keys.into_iter().next().unwrap_or_default()
        } else {
            t!("Nenhum").to_string()
        };
        let control = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .id(ElementId::Name(SharedString::from(format!("shortcut-{}", info.id))))
                    .min_w(px(110.0))
                    .h(px(28.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .border_1()
                    .cursor_pointer()
                    .text_sm()
                    .whitespace_nowrap()
                    .map(|this| {
                        if recording {
                            this.border_color(rgb(theme::accent()))
                                .bg(rgb(theme::accent_subtle()))
                                .text_color(rgb(theme::accent()))
                        } else {
                            this.border_color(rgb(theme::border_hover()))
                                .bg(rgb(theme::bg()))
                                .text_color(rgb(if has_keys { theme::fg() } else { theme::muted() }))
                                .hover(|style| style.bg(rgb(theme::bg_hover())))
                        }
                    })
                    .on_click(cx.listener(move |page, _event, window, cx| {
                        window.focus(&page.focus_handle);
                        page.pick(Pick::RecordShortcut(action), cx);
                    }))
                    .child(shown),
            )
            .when(has_keys && !recording, |this| {
                this.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!("shortcut-clear-{}", info.id))))
                        .size(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .text_color(rgb(theme::muted()))
                        .hover(|style| style.bg(rgb(theme::bg_hover())).text_color(rgb(theme::fg())))
                        .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new(t!("Remover o atalho")).build(window, cx))
                        .on_click(cx.listener(move |page, _event, _window, cx| page.pick(Pick::ClearShortcut(action), cx)))
                        .child(Icon::new(Icon::empty()).path("icons/close.svg").size_3()),
                )
            });
        let mut row = Row::new(tr(info.label), None, control);
        if customized {
            row.reset = Some(Pick::ResetShortcut(action));
        }
        row
    }

    fn about(&self, cx: &mut Context<Self>) -> Vec<Group> {
        let path = config::paths::config_file();
        vec![
            Group::titled(
                t!("Atualizações"),
                vec![
                    Row::new(
                        t!("Versão"),
                        None,
                        div().text_sm().text_color(rgb(theme::fg())).child(env!("CARGO_PKG_VERSION")),
                    ),
                    self.updates_row(cx),
                ],
            ),
            Group::titled(
                t!("Tela de boas-vindas"),
                vec![Row::hint(
                    t!("Configuração inicial"),
                    t!("Os quatro passos do primeiro uso: idioma, tema, explorador padrão e integrações."),
                    button("open-welcome", t!("Abrir de novo"), false).on_click(cx.listener(|page, _event, _window, cx| {
                        page.write("ui", "welcome_done", "false".to_string(), cx);
                    })),
                )],
            ),
            Group::titled(
                t!("Arquivo de configuração"),
                vec![
                    Row::hint(
                        "config.toml",
                        t!("Tudo desta página fica nele, e editá-lo à mão vale na hora."),
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().text_xs().text_color(rgb(theme::fg_secondary())).child(path.display().to_string()))
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(button("open-config", t!("Abrir config.toml"), false).on_click(
                                        cx.listener(|page, _event, _window, cx| page.open_config_file(cx)),
                                    ))
                                    .child(button("show-config", t!("Mostrar na pasta"), false).on_click(
                                        cx.listener(|page, _event, _window, cx| page.show_config_folder(cx)),
                                    )),
                            ),
                    )
                    // Under the text: beside it, the long path squeezed the
                    // description to one letter per line.
                    .wide(),
                    Row::hint(
                        t!("Restaurar padrão"),
                        t!("Troca o arquivo pelo padrão; o atual fica guardado ao lado."),
                        button(
                            "reset-config",
                            if self.confirm_reset { t!("Clique de novo para confirmar") } else { t!("Restaurar padrão") },
                            self.confirm_reset,
                        )
                        .on_click(cx.listener(|page, _event, _window, cx| page.reset_config(cx))),
                    ),
                ],
            ),
        ]
    }

    fn updates_row(&self, cx: &mut Context<Self>) -> Row {
        use crate::updater::Status;
        let status = self.updater.read(cx).status.clone();
        let (text, error) = match &status {
            Status::NotInstalled => ("Manual updates only in this preview.".to_string(), false),
            Status::Idle => (t!("Ainda não procurou.").to_string(), false),
            Status::Checking => (t!("Procurando…").to_string(), false),
            Status::UpToDate => (t!("Você está na versão mais nova.").to_string(), false),
            Status::Downloading(version) => (tf!("Baixando a versão {version}…", version = version), false),
            Status::Ready { version, .. } => (tf!("A versão {version} está pronta para instalar.", version = version), false),
            Status::Failed(error) => (tf!("Não deu para atualizar: {error}", error = error), true),
        };
        let busy = matches!(status, Status::Checking | Status::Downloading(_));
        let can_check = !busy && status != Status::NotInstalled;
        let ready = matches!(status, Status::Ready { .. });
        Row::hint(
            t!("Procurar versão nova"),
            "Download updates manually from github.com/jaydumisuni/Prime-Files/releases.",
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .max_w(px(320.0))
                        .text_color(rgb(if error { theme::danger() } else { theme::fg_secondary() }))
                        .child(text),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .when(can_check, |row| {
                            row.child(button("check-updates", t!("Procurar agora"), false).on_click(cx.listener(
                                |page, _event, _window, cx| {
                                    page.updater.update(cx, |updater, cx| updater.check(cx));
                                },
                            )))
                        })
                        .when(ready, |row| {
                            row.child(button("install-update", t!("Atualizar agora"), false).on_click(cx.listener(
                                |page, _event, _window, cx| {
                                    page.updater.update(cx, |updater, cx| updater.install_now(cx));
                                },
                            )))
                        }),
                ),
        )
    }

    // ---------------------------------------------------------------------
    // Controls

    // An on/off switch for a boolean `[section] key`.
    fn switch(
        &self,
        id: &'static str,
        on: bool,
        (section, key): (&'static str, &'static str),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let value = if on { "false" } else { "true" };
        self.switch_pick(id, on, Pick::Config(section, key, SharedString::from(value)), cx)
    }

    // An on/off switch whose click does `pick` (what turns it the other way).
    fn switch_pick(&self, id: &'static str, on: bool, pick: Pick, cx: &mut Context<Self>) -> Stateful<Div> {
        const WIDTH: f32 = 38.0;
        const HEIGHT: f32 = 22.0;
        const KNOB: f32 = 16.0;
        let inset = (HEIGHT - KNOB) / 2.0;
        div()
            .id(id)
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .on_click(cx.listener(move |page, _event, _window, cx| page.pick(pick.clone(), cx)))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(if on { theme::fg() } else { theme::fg_secondary() }))
                    .child(if on { t!("Ligado") } else { t!("Desligado") }),
            )
            .child(
                div()
                    .relative()
                    .w(px(WIDTH))
                    .h(px(HEIGHT))
                    .rounded_full()
                    .border_1()
                    .map(|track| {
                        if on {
                            track.bg(rgb(theme::accent())).border_color(rgb(theme::accent()))
                        } else {
                            track.bg(rgb(theme::bg())).border_color(rgb(theme::border_hover()))
                        }
                    })
                    .child(
                        div()
                            .absolute()
                            .top(px(inset - 1.0))
                            .left(px(if on { WIDTH - KNOB - inset - 1.0 } else { inset - 1.0 }))
                            .size(px(KNOB))
                            .rounded_full()
                            .bg(rgb(if on { theme::accent_fg() } else { theme::fg_secondary() })),
                    ),
            )
    }

    // A row of exclusive options whose every option writes its TOML value to
    // `key` (a `(section, key)` pair).
    fn config_choice(
        &self,
        id: &'static str,
        options: &[(&'static str, bool, &'static str)],
        (section, key): (&'static str, &'static str),
        cx: &mut Context<Self>,
    ) -> Div {
        let options: Vec<_> = options
            .iter()
            .map(|&(label, selected, value)| (label, selected, Pick::Config(section, key, SharedString::from(value))))
            .collect();
        self.chips(id, &options, false, cx)
    }

    // Independent on/off switches in one row: each chip flips its own key
    // (a `(section, key)` pair) between `true` and `false`.
    fn config_toggles(
        &self,
        id: &'static str,
        section: &'static str,
        options: &[(&'static str, bool, &'static str)],
        cx: &mut Context<Self>,
    ) -> Div {
        let options: Vec<_> = options
            .iter()
            .map(|&(label, on, key)| {
                (label, on, Pick::Config(section, key, SharedString::from(if on { "false" } else { "true" })))
            })
            .collect();
        self.chips(id, &options, true, cx)
    }

    // The row of chips behind `config_choice` and `config_toggles`. A
    // selected chip only answers a click when the chips are toggles, which
    // also show a check so "on" reads apart from "chosen".
    fn chips(&self, id: &'static str, options: &[(&'static str, bool, Pick)], toggles: bool, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            // Only long rows wrap (the languages; six fit beside the text):
            // a short row beside its text measured at
            // its narrowest and broke onto two lines.
            // A long row wraps within the width it is given: as a flex item
            // that may shrink, in a parent that is itself a flex row. In a
            // block parent it was measured as two lines and drawn as one,
            // running past the card with an empty line under it.
            // Toggles wrap too: their labels change width with the check, and
            // in English the five bars did not fit, so "Preview" was squeezed
            // under "Bottom bar".
            .when(options.len() > 6, |this| this.flex_wrap().flex_1().min_w(px(0.0)))
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(7.0))
            .bg(rgb(theme::bg()))
            .border_1()
            .border_color(rgb(theme::border()))
            .children(options.iter().enumerate().map(|(ix, (label, selected, pick))| {
                let selected = *selected;
                let pick = pick.clone();
                div()
                    .id(ElementId::NamedInteger(id.into(), ix as u64))
                    .h(px(26.0))
                    .flex_shrink_0()
                    .px(px(11.0))
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .text_sm()
                    .whitespace_nowrap()
                    .map(|this| {
                        if selected {
                            this.bg(rgb(theme::accent())).text_color(rgb(theme::accent_fg()))
                        } else {
                            this.text_color(rgb(theme::fg_secondary()))
                                .hover(|style| style.bg(rgb(theme::bg_hover())).text_color(rgb(theme::fg())))
                        }
                    })
                    .when(!selected || toggles, |this| {
                        this.on_click(cx.listener(move |page, _event, _window, cx| page.pick(pick.clone(), cx)))
                    })
                    .when(toggles && selected, |this| this.child(Icon::new(Icon::empty()).path("icons/check.svg").size_3()))
                    .child(*label)
            }))
    }

    // ---------------------------------------------------------------------
    // Layout

    fn search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let input = match &self.search {
            Some(input) => input.clone(),
            None => {
                let input = cx.new(|cx| InputState::new(window, cx));
                self.search = Some(input.clone());
                input
            }
        };
        // Set each render: the language may have changed since.
        input.update(cx, |state, cx| state.set_placeholder(t!("Buscar uma configuração…"), window, cx));
        input
    }

    // The accent pickers, made on the first render (they need a `Window`)
    // and kept showing the accent the config has now.
    fn ensure_accent_pickers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = theme::parse_accent(&self.config.theme.accent).unwrap_or_else(theme::palette_accent);
        let pickers = match &self.accent_pickers {
            Some(pickers) => pickers.clone(),
            None => {
                let make = |window: &mut Window, cx: &mut Context<Self>| {
                    let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(accent_hsla(current)));
                    cx.subscribe(&picker, |page, _picker, event: &ColorPickerEvent, cx| {
                        let ColorPickerEvent::Change(Some(color)) = event else { return };
                        page.write("theme", "accent", format!("\"{}\"", hex_of(*color)), cx);
                    })
                    .detach();
                    picker
                };
                let pickers = [make(window, cx), make(window, cx)];
                self.accent_pickers = Some(pickers.clone());
                pickers
            }
        };
        if self.accent_synced.as_deref() == Some(self.config.theme.accent.as_str()) {
            return;
        }
        self.accent_synced = Some(self.config.theme.accent.clone());
        for picker in pickers {
            let shown = picker.read(cx).value().map(hex_of);
            if shown.as_deref() != Some(hex_of(accent_hsla(current)).as_str()) {
                picker.update(cx, |state, cx| state.set_value(accent_hsla(current), window, cx));
            }
        }
    }

    /// The "any colour" choice beside the named accents. `home` picks the
    /// home card's picker and its smaller look.
    pub(crate) fn custom_accent(&self, home: bool, _cx: &mut Context<Self>) -> AnyElement {
        let Some(pickers) = &self.accent_pickers else { return div().into_any_element() };
        let picker = pickers[if home { 1 } else { 0 }].clone();
        let custom = self.config.theme.accent.trim().starts_with('#');
        let featured: Vec<gpui::Hsla> = theme::NAMED_ACCENTS
            .iter()
            .map(|(_, color)| accent_hsla(color.unwrap_or_else(theme::palette_accent)))
            .collect();
        let tip: SharedString = t!("Qualquer cor: escolha na paleta ou digite o código (#RRGGBB).").into();
        // A dot like the named ones, with a palette in it: the picker's own
        // square button looked like a stray tile beside the round swatches.
        // Filled with the chosen colour once there is one.
        let dot = if home { 22.0 } else { 28.0 };
        let fill = theme::parse_accent(&self.config.theme.accent).filter(|_| custom);
        // Dark ink on a light colour, light ink on a dark one.
        let ink = match fill {
            Some(color) => {
                let channel = |shift: u32| ((color >> shift) & 0xFF) as f32;
                let luma = 0.299 * channel(16) + 0.587 * channel(8) + 0.114 * channel(0);
                if luma > 150.0 { 0x1B1C1F } else { 0xFFFFFF }
            }
            None => theme::fg_secondary(),
        };
        let control = ColorPicker::new(&picker)
            .featured_colors(featured)
            .icon(Icon::new(Icon::empty()).path("icons/palette.svg").text_color(rgb(ink)))
            .with_size(gpui_component::Size::Size(px(dot)));
        let ring = |inner: AnyElement| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(rgb(if custom { theme::fg() } else { theme::bg_secondary() }))
                .child(
                    div()
                        .size(px(dot))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .overflow_hidden()
                        .bg(rgb(fill.unwrap_or_else(theme::bg_hover)))
                        .child(inner),
                )
        };
        if home {
            div()
                .id("home-accent-custom")
                .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                .child(ring(control.into_any_element()))
                .into_any_element()
        } else {
            div()
                .id("accent-custom")
                .w(px(88.0))
                .py(px(2.0))
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                .child(ring(control.into_any_element()))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(if custom { theme::fg() } else { theme::fg_secondary() }))
                        .child(t!("Personalizada")),
                )
                .into_any_element()
        }
    }

    fn render_search_field(&self, input: &Entity<InputState>) -> Div {
        div()
            .h(px(32.0))
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .px(px(10.0))
            .rounded(px(7.0))
            .bg(rgb(theme::bg()))
            .border_1()
            .border_color(rgb(theme::border()))
            .child(Icon::new(Icon::empty()).path("icons/search.svg").size_4().text_color(rgb(theme::muted())))
            .child(div().flex_1().min_w(px(0.0)).child(Input::new(input).small().appearance(false).cleanable(true)))
    }

    fn render_nav_item(&self, section: SettingsSection, horizontal: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let active = section == self.section;
        div()
            .id(ElementId::Name(SharedString::from(format!("settings-nav-{section:?}"))))
            .h(px(34.0))
            .px(px(10.0))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .rounded(px(7.0))
            .cursor_pointer()
            .text_sm()
            .whitespace_nowrap()
            .map(|this| {
                if active {
                    this.bg(rgb(theme::accent_subtle())).text_color(rgb(theme::accent()))
                } else {
                    this.text_color(rgb(theme::fg_secondary()))
                        .hover(|style| style.bg(rgb(theme::bg_hover())).text_color(rgb(theme::fg())))
                }
            })
            .when(!horizontal, |this| this.w_full())
            .on_click(cx.listener(move |page, _event, window, cx| {
                // Picking a section ends a search: what was looked for is
                // now the section on screen.
                if let Some(input) = &page.search {
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                }
                page.show_section(section, cx);
            }))
            .child(Icon::new(Icon::empty()).path(section.icon()).size_4())
            .child(section.label())
    }

    fn render_group(&self, group: Group, stacked: bool, cx: &mut Context<Self>) -> Div {
        let count = group.rows.len();
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .when_some(group.title, |this, title| this.child(group_title(title)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(px(10.0))
                    .bg(rgb(theme::bg_secondary()))
                    .border_1()
                    .border_color(rgb(theme::border()))
                    .children(group.rows.into_iter().enumerate().map(|(ix, row)| {
                        self.render_row(row, stacked, ix + 1 < count, cx)
                    })),
            )
    }

    fn render_row(&self, row: Row, stacked: bool, divider: bool, cx: &mut Context<Self>) -> Div {
        let stacked = stacked || row.wide;
        let reset = row.reset.map(|pick| {
            div()
                .id(ElementId::Name(SharedString::from(format!("reset-{}", row.label))))
                .size(px(24.0))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .cursor_pointer()
                .text_color(rgb(theme::muted()))
                .hover(|style| style.bg(rgb(theme::bg_hover())).text_color(rgb(theme::fg())))
                .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new(t!("Voltar ao padrão")).build(window, cx))
                .on_click(cx.listener(move |page, _event, _window, cx| page.pick(pick.clone(), cx)))
                .child(Icon::new(Icon::empty()).path("icons/refresh-cw.svg").size_3())
        });
        // Stacked, the reset sits by the name (under it is the control);
        // side by side, between the text and the control.
        let (reset_by_label, reset_beside) = if stacked { (reset, None) } else { (None, reset) };
        let text = div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .flex_1()
            .min_w(px(0.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().text_sm().font_weight(gpui::FontWeight::MEDIUM).text_color(rgb(theme::fg())).child(row.label))
                    .when_some(row.more, |this, more| this.child(more_mark(row.label, more)))
                    // Stacked, the reset sits by the name: under it is the control.
                    .children(reset_by_label),
            )
            .when_some(row.hint, |this, hint| {
                this.child(div().text_xs().line_height(px(17.0)).text_color(rgb(theme::fg_secondary())).child(hint))
            });
        div()
            .px(px(16.0))
            .py(px(13.0))
            .when(divider, |this| this.border_b_1().border_color(rgb(theme::border())))
            .map(|this| {
                if stacked {
                    this.flex().flex_col().gap(px(10.0)).child(text).child(div().w_full().flex().child(row.control))
                } else {
                    this.flex()
                        .items_center()
                        .justify_between()
                        .gap(px(20.0))
                        .child(text)
                        .children(reset_beside)
                        .child(div().flex_shrink_0().child(row.control))
                }
            })
    }
}

impl SettingsPage {
    // A section as blocks of the column: its heading, then each group's
    // title and each row on its own, so only the rows near the view are
    // drawn (`kept_heights`). A group's card is drawn piece by piece: the
    // first row carries its top edge and the last its bottom.
    fn section_blocks(&self, section: SettingsSection, first: bool, stacked: bool, cx: &mut Context<Self>) -> Vec<Block> {
        let groups = self.groups(section, cx);
        let home = section == SettingsSection::General;
        let heading = div()
            .flex()
            .flex_col()
            .gap(px(22.0))
            // The first section opens on the app and the quick choices; its
            // own rows follow under a heading of their own.
            .when(home, |this| this.child(self.render_home(cx)).child(
                div()
                    .mt(px(6.0))
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::fg()))
                    .child(t!("Geral")),
            ))
            .when(!home, |this| this.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .size(px(40.0))
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .rounded(px(10.0))
                            .bg(rgb(theme::accent_subtle()))
                            .text_color(rgb(theme::accent()))
                            .child(Icon::new(Icon::empty()).path(section.icon()).size_5()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::fg()))
                                    .child(section.label()),
                            )
                            .child(div().text_sm().text_color(rgb(theme::fg_secondary())).child(section.description())),
                    ),
            ))
;
        let mut blocks = vec![Block { pad: if first { 24.0 } else { 56.0 }, body: heading }];
        for group in groups {
            let titled = group.title.is_some();
            if let Some(title) = group.title {
                blocks.push(Block { pad: 22.0, body: group_title(title) });
            }
            let count = group.rows.len();
            // A group with a preview is one block: the preview stays beside
            // all its rows, which separate blocks could not hold.
            if let Some(aside) = group.aside {
                let card = div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .rounded(px(10.0))
                    .bg(rgb(theme::bg_secondary()))
                    .border_1()
                    .border_color(rgb(theme::border()))
                    .children(group.rows.into_iter().enumerate().map(|(ix, row)| self.render_row(row, stacked, ix + 1 < count, cx)));
                let aside = div().flex_shrink_0().flex().justify_center().child(aside);
                // Beside the rows only with room for the six styles in a
                // row next to it; else above them.
                let body = if stacked || self.column_width < 900.0 || sidebar_is_band() {
                    div().flex().flex_col().gap(px(12.0)).child(aside).child(card)
                } else {
                    div().flex().items_start().gap(px(16.0)).child(card).child(aside)
                };
                blocks.push(Block { pad: if titled { 8.0 } else { 22.0 }, body });
                continue;
            }
            for (ix, row) in group.rows.into_iter().enumerate() {
                let (top, bottom) = (ix == 0, ix + 1 == count);
                let body = self
                    .render_row(row, stacked, !bottom, cx)
                    .bg(rgb(theme::bg_secondary()))
                    .border_l_1()
                    .border_r_1()
                    .border_color(rgb(theme::border()))
                    .when(top, |this| this.border_t_1().rounded_t(px(10.0)))
                    .when(bottom, |this| this.border_b_1().rounded_b(px(10.0)));
                let pad = match (top, titled) {
                    (true, true) => 8.0,
                    (true, false) => 22.0,
                    _ => 0.0,
                };
                blocks.push(Block { pad, body });
            }
        }
        blocks
    }

    // Every row whose name, explanation or section matches `query`, under its
    // section's name.
    fn render_results(&self, query: &str, stacked: bool, cx: &mut Context<Self>) -> Div {
        let folded = fold(query);
        let needle = folded.as_str();
        let mut found = 0;
        let mut body = div().flex().flex_col().gap(px(22.0));
        for section in SettingsSection::ALL {
            let section_matches =
                fold(section.label()).contains(needle) || fold(section.description()).contains(needle);
            let rows: Vec<Row> = self
                .groups(section, cx)
                .into_iter()
                .flat_map(|group| {
                    let group_matches = group.title.is_some_and(|title| fold(title).contains(needle));
                    group.rows.into_iter().filter(move |row| {
                        section_matches
                            || group_matches
                            || fold(row.label).contains(needle)
                            || row.hint.as_ref().is_some_and(|hint| fold(hint).contains(needle))
                    })
                })
                .collect();
            if rows.is_empty() {
                continue;
            }
            found += rows.len();
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!("result-section-{section:?}"))))
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(4.0))
                            .cursor_pointer()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::fg()))
                            .hover(|style| style.text_color(rgb(theme::accent())))
                            .on_click(cx.listener(move |page, _event, window, cx| {
                                if let Some(input) = &page.search {
                                    input.update(cx, |state, cx| state.set_value("", window, cx));
                                }
                                page.show_section(section, cx);
                            }))
                            .child(Icon::new(Icon::empty()).path(section.icon()).size_4().text_color(rgb(theme::accent())))
                            .child(section.label()),
                    )
                    .child(self.render_group(Group::new(rows), stacked, cx)),
            );
        }
        if found == 0 {
            body = body.child(
                div()
                    .py(px(40.0))
                    .flex()
                    .justify_center()
                    .text_sm()
                    .text_color(rgb(theme::fg_secondary()))
                    .child(tf!("Nenhuma configuração com \"{query}\".", query = query.trim())),
            );
        }
        body
    }

    fn render_status(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (message, error) = self.status.clone()?;
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(rgb(if error { theme::danger() } else { theme::border() }))
                .bg(rgb(theme::bg_secondary()))
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .text_color(rgb(if error { theme::danger() } else { theme::fg() }))
                        .child(message),
                )
                .child(
                    div()
                        .id("settings-status-close")
                        .size(px(22.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .text_color(rgb(theme::muted()))
                        .hover(|style| style.bg(rgb(theme::bg_hover())).text_color(rgb(theme::fg())))
                        .on_click(cx.listener(|page, _event, _window, cx| {
                            page.status = None;
                            cx.notify();
                        }))
                        .child(Icon::new(Icon::empty()).path("icons/close.svg").size_3()),
                ),
        )
    }
}

// Lowercase without accents, so "audio" finds "Áudio" and "configuracao"
// finds "configuração".
// A list of strings in TOML: `["a", "b"]`.
/// `0xrrggbb` as gpui's colour.
fn accent_hsla(color: u32) -> gpui::Hsla {
    gpui::Hsla::from(gpui::rgb(color))
}

/// A colour as the `#RRGGBB` that `theme.accent` takes.
fn hex_of(color: gpui::Hsla) -> String {
    let rgba = gpui::Rgba::from(color);
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02X}{:02X}{:02X}", channel(rgba.r), channel(rgba.g), channel(rgba.b))
}

// A group's name above its card.
fn group_title(title: &'static str) -> Div {
    div()
        .px(px(4.0))
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(theme::fg_secondary()))
        .child(title)
}

/// A sidebar group being dragged to another's place, in the list of groups
/// or in the preview; also what follows the pointer.
#[derive(Clone)]
struct SectionDrag {
    section: prime_files_core::config::SidebarSection,
    name: &'static str,
}

impl Render for SectionDrag {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(rgb(theme::bg_secondary()))
            .border_1()
            .border_color(rgb(theme::accent()))
            .text_sm()
            .text_color(rgb(theme::fg()))
            .child(self.name)
    }
}

// Docked above or below the listing: its preview needs the column's width.
fn sidebar_is_band() -> bool {
    use crate::explorer::view::panels;
    !panels::side(panels::Panel::Sidebar).is_column()
}

fn section_name(section: prime_files_core::config::SidebarSection) -> &'static str {
    use prime_files_core::config::SidebarSection;
    match section {
        SidebarSection::Recent => t!("Recentes"),
        SidebarSection::QuickAccess => t!("Acesso rápido"),
        SidebarSection::Favorites => t!("Favoritos"),
        SidebarSection::Bookmarks => t!("Marcadores"),
        SidebarSection::UserFolders => t!("Pastas pessoais"),
        SidebarSection::Drives => t!("Discos"),
        SidebarSection::ThisPc => t!("Este Computador"),
        SidebarSection::Network => t!("Locais"),
        SidebarSection::Tags => t!("Tags"),
    }
}

// `[sidebar] sections` written as `order`.
fn sections_pick(order: &[prime_files_core::config::SidebarSection]) -> Pick {
    let names: Vec<String> = order.iter().map(|section| section.as_str().to_string()).collect();
    Pick::Config("sidebar", "sections", SharedString::from(toml_list(&names)))
}

/// `order` with `dragged` dropped on `target`: it takes the target's place,
/// pushing it down when coming from above it, up when coming from below, as
/// a list reordered by dragging does. A group not yet in the list goes in
/// at the target's place.
fn moved_section(
    order: &[prime_files_core::config::SidebarSection],
    dragged: prime_files_core::config::SidebarSection,
    target: prime_files_core::config::SidebarSection,
) -> Vec<prime_files_core::config::SidebarSection> {
    if dragged == target {
        return order.to_vec();
    }
    let Some(to) = order.iter().position(|section| *section == target) else {
        return order.to_vec();
    };
    let mut next: Vec<_> = order.iter().copied().filter(|section| *section != dragged).collect();
    // Index `to` in the list without the dragged group: after the target
    // when it came from above (the target moved up by one as it left),
    // before it when it came from below.
    next.insert(to.min(next.len()), dragged);
    next
}

fn toml_list(items: &[String]) -> String {
    let quoted: Vec<String> = items
        .iter()
        .map(|item| format!("\"{}\"", item.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect();
    format!("[{}]", quoted.join(", "))
}

fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            'ß' => 's',
            other => other,
        })
        .collect()
}

// A keycap for text built at run time.
fn key_cap_owned(keys: String) -> Div {
    div()
        .px(px(8.0))
        .py(px(2.0))
        .rounded(px(5.0))
        .bg(rgb(theme::bg()))
        .border_1()
        .border_color(rgb(theme::border_hover()))
        .text_xs()
        .text_color(rgb(theme::fg()))
        .whitespace_nowrap()
        .child(keys)
}

// A key or key combination drawn as a keycap.
fn key_cap(keys: &'static str) -> Div {
    div()
        .px(px(8.0))
        .py(px(2.0))
        .rounded(px(5.0))
        .bg(rgb(theme::bg()))
        .border_1()
        .border_color(rgb(theme::border_hover()))
        .text_xs()
        .text_color(rgb(theme::fg()))
        .whitespace_nowrap()
        .child(keys)
}

fn checking() -> Div {
    div().text_xs().text_color(rgb(theme::fg_secondary())).child(t!("Verificando…"))
}

// "agora", "há 3 min", "há 2 h", "há 4 dias".
fn ago(age: std::time::Duration) -> String {
    let minutes = age.as_secs() / 60;
    if minutes < 1 {
        t!("agora mesmo").to_string()
    } else if minutes < 60 {
        tf!("há {n} min", n = minutes)
    } else if minutes < 48 * 60 {
        tf!("há {n} h", n = minutes / 60)
    } else {
        tf!("há {n} dias", n = minutes / (24 * 60))
    }
}

fn button(id: &'static str, label: &'static str, danger: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .text_sm()
        .whitespace_nowrap()
        .border_1()
        .bg(rgb(theme::bg()))
        .map(|this| {
            if danger {
                this.border_color(rgb(theme::danger())).text_color(rgb(theme::danger()))
            } else {
                this.border_color(rgb(theme::border_hover())).text_color(rgb(theme::fg()))
            }
        })
        .hover(|style| style.bg(rgb(theme::bg_hover())))
        .child(label)
}

/// Window narrower than this puts the sections in a row of tabs on top.
const NARROW: f32 = 760.0;
/// Content narrower than this puts each control under its text.
const STACK: f32 = 620.0;
/// The sidebar's width until it is dragged, and how far it goes.
const NAV_WIDTH: f32 = 232.0;
const NAV_MIN: f32 = 180.0;
const NAV_MAX: f32 = 420.0;
/// The strip between the sidebar and the column that drags the sidebar.
const NAV_HANDLE: f32 = 5.0;

fn nav_width_file() -> std::path::PathBuf {
    config::paths::data_dir().join("settings-nav-width")
}

#[allow(clippy::disallowed_methods)]
fn load_nav_width() -> f32 {
    std::fs::read_to_string(nav_width_file())
        .ok()
        .and_then(|text| text.trim().parse::<f32>().ok())
        .map_or(NAV_WIDTH, |width| width.clamp(NAV_MIN, NAV_MAX))
}

fn save_nav_width(width: f32, cx: &mut gpui::App) {
    cx.background_spawn(async move {
        let path = nav_width_file();
        let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| {
            #[allow(clippy::disallowed_methods)]
            std::fs::write(&path, format!("{width:.0}"))
        });
        if let Err(error) = written {
            tracing::warn!("could not keep the settings sidebar's width: {error}");
        }
    })
    .detach();
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = self.search_input(window, cx);
        self.ensure_accent_pickers(window, cx);
        self.viewport = window.viewport_size();
        self.tick_compact_demo(window);
        // The media preview's bar fills, then its bars bob, while hovered.
        if self.hover_demo.is_active() {
            self.tick_hover_demo();
            window.request_animation_frame();
        }
        let query = input.read(cx).value().to_string();
        let searching = !query.trim().is_empty();
        self.tick_glide(window);
        if !searching {
            let current = self.current_section();
            if current != self.section {
                self.section = current;
                self.confirm_reset = false;
            }
        }
        let width = f32::from(window.viewport_size().width);
        let narrow = width < NARROW;
        let nav_width = self.nav_width;
        let content_width = if narrow { width } else { width - nav_width - NAV_HANDLE };
        let stacked = content_width < STACK;
        // The column inside its side padding, up to its maximum width; three
        // cards need their 300 + 250 + 250 px and the gaps.
        let column = (content_width - if narrow { 34.0 } else { 68.0 }).min(1280.0);
        self.home_wide = column >= 860.0;
        self.column_width = column;

        let blocks: Vec<Result<Block, gpui::Pixels>> = if searching {
            // Another set of children: nothing measured carries over.
            self.drawn = None;
            if self.glide.as_ref().is_some_and(|glide| glide.section.is_some()) {
                self.glide = None;
            }
            vec![Ok(Block { pad: 24.0, body: self.render_results(&query, stacked, cx) })]
        } else {
            let mut blocks = Vec::new();
            let mut starts = Vec::with_capacity(SettingsSection::ALL.len());
            for (ix, section) in SettingsSection::ALL.into_iter().enumerate() {
                // Child 0 is the status line.
                starts.push(blocks.len() + 1);
                blocks.extend(self.section_blocks(section, ix == 0, stacked, cx));
            }
            self.section_starts = starts;
            let kept = self.kept_heights(blocks.len());
            blocks
                .into_iter()
                .zip(kept)
                .map(|(block, kept)| match kept {
                    Some(height) => Err(height),
                    None => Ok(block),
                })
                .collect()
        };
        let status = self.render_status(cx);

        let nav = if narrow {
            div()
                .w_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap_2()
                .px(px(12.0))
                .pt(px(10.0))
                .pb(px(8.0))
                .border_b_1()
                .border_color(rgb(theme::border()))
                .bg(rgb(theme::toolbar_bg()))
                .child(self.render_search_field(&input))
                .child(
                    div()
                        .id("settings-nav-row")
                        .w_full()
                        .flex()
                        // Wrapped rather than scrolled sideways: cut at the
                        // window's edge, the later sections looked missing.
                        .flex_wrap()
                        .gap_1()
                        .children(SettingsSection::ALL.into_iter().map(|section| self.render_nav_item(section, true, cx))),
                )
        } else {
            div()
                .w(px(nav_width))
                .flex_shrink_0()
                .h_full()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .p(px(12.0))
                .border_r_1()
                .border_color(rgb(theme::border()))
                .bg(rgb(theme::toolbar_bg()))
                // Flex, so the field takes the full width: in a plain block
                // its `w_full` resolved to its content's width.
                .child(div().pb(px(10.0)).flex().flex_col().child(self.render_search_field(&input)))
                .children(SettingsSection::ALL.into_iter().map(|section| self.render_nav_item(section, false, cx)))
        };

        div()
            .size_full()
            .flex()
            .map(|this| if narrow { this.flex_col() } else { this.flex_row() })
            .bg(rgb(theme::bg()))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|page, event: &KeyDownEvent, _window, cx| page.record_key(event, cx)))
            // The sidebar's edge, dragged anywhere over the page.
            .on_mouse_move(cx.listener(|page, event: &gpui::MouseMoveEvent, _window, cx| page.drag_nav(event, cx)))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|page, _: &gpui::MouseUpEvent, _window, cx| page.end_nav_drag(cx)),
            )
            .child(nav)
            .when(!narrow, |this| this.child(self.nav_handle(cx)))
            // The scroll area and its bar, always shown, beside each other in
            // a relative box: the bar is drawn over the box's right edge, in
            // the gutter the area's own padding leaves free.
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .child(self.wheel_catcher(cx))
                    .child(self.render_content(narrow, status, blocks, cx))
                    .child(
                        gpui_component::scroll::Scrollbar::vertical(&self.scroll)
                            .id("settings-scrollbar")
                            .scrollbar_show(gpui_component::scroll::ScrollbarShow::Always),
                    ),
            )
    }
}

impl SettingsPage {
    // The strip right of the sidebar: dragged, it sets the sidebar's width;
    // a double click puts the width back.
    fn nav_handle(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let dragging = self.nav_drag.is_some();
        div()
            .id("settings-nav-handle")
            .w(px(NAV_HANDLE))
            .h_full()
            .flex_shrink_0()
            .cursor_col_resize()
            .when(dragging, |this| this.bg(rgb(theme::accent())))
            .when(!dragging, |this| this.hover(|style| style.bg(rgb(theme::accent_subtle()))))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|page, event: &gpui::MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        page.nav_drag = None;
                        page.nav_width = NAV_WIDTH;
                        save_nav_width(NAV_WIDTH, cx);
                    } else {
                        page.nav_drag = Some((f32::from(event.position.x), page.nav_width));
                    }
                    cx.notify();
                }),
            )
    }

    fn drag_nav(&mut self, event: &gpui::MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((start, width)) = self.nav_drag else {
            return;
        };
        // The button came up outside the window: the drag is over.
        if event.pressed_button != Some(gpui::MouseButton::Left) {
            self.end_nav_drag(cx);
            return;
        }
        let next = (width + f32::from(event.position.x) - start).clamp(NAV_MIN, NAV_MAX).round();
        if next != self.nav_width {
            self.nav_width = next;
            cx.notify();
        }
    }

    fn end_nav_drag(&mut self, cx: &mut Context<Self>) {
        if self.nav_drag.take().is_some() {
            save_nav_width(self.nav_width, cx);
            cx.notify();
        }
    }

    // Catches a mouse wheel over the column before gpui's own scrolling
    // does, and hands its notches to the glide. A touchpad's pixels and
    // Shift/Ctrl+wheel go on to gpui untouched.
    fn wheel_catcher(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let entity = cx.entity().downgrade();
        gpui::canvas(
            // A hitbox of its own, so a menu or tooltip over the column
            // keeps its wheel.
            |bounds, window, _cx| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
            move |bounds, hitbox, window, _cx| {
                window.on_mouse_event(move |event: &gpui::ScrollWheelEvent, phase, window, cx| {
                    if phase != gpui::DispatchPhase::Capture
                        || !bounds.contains(&event.position)
                        || !hitbox.is_hovered(window)
                        || event.modifiers.shift
                        || event.modifiers.secondary()
                    {
                        return;
                    }
                    let gpui::ScrollDelta::Lines(_) = event.delta else { return };
                    let delta = event.delta.pixel_delta(window.line_height()).y;
                    if entity.update(cx, |page, cx| page.smooth_wheel(delta, cx)).unwrap_or(false) {
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    // The scrolled column: the status line, then each body (every section in
    // order, or the search results) as its own child of the scroll area, so
    // the handle knows where each section starts.
    fn render_content(
        &self,
        narrow: bool,
        status: Option<Div>,
        blocks: Vec<Result<Block, gpui::Pixels>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        // Centred by a flex row in each child, where the column grows up to
        // its maximum width. The area itself is a plain block: as a flex
        // column it fitted its children to its own height, and the cards were
        // spaced out or stretched to fill it (06/11/2026).
        let centred = |inner: Div| {
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(div().flex_1().min_w(px(0.0)).max_w(px(1280.0)).flex().flex_col().child(inner))
        };
        // Room under the last section for its heading to reach the top, so
        // the glide can bring it there and the side list can light it like
        // any other; without it the column stopped with it halfway down.
        let view_height = self.scroll.bounds().size.height;
        let spacer = match (self.section_starts.last(), self.drawn) {
            (Some(&start), Some((_, count))) if blocks.len() > 1 => {
                let first = self.scroll.bounds_for_item(start);
                let last = self.scroll.bounds_for_item(count);
                match (first, last) {
                    (Some(first), Some(last)) => (view_height - (last.bottom() - first.top())).max(px(48.0)),
                    _ => view_height,
                }
            }
            _ => px(48.0),
        };
        div()
            .id("settings-content")
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            // What reaches gpui's own scrolling (a touchpad, Shift+wheel)
            // takes over from a glide under way.
            .on_scroll_wheel(cx.listener(|page, _event, _window, _cx| page.glide = None))
            .pl(px(if narrow { 14.0 } else { 32.0 }))
            // Room for the bar on the right.
            .pr(px(if narrow { 20.0 } else { 36.0 }))
            .child(centred(div().children(status.map(|status| status.mt(px(24.0))))))
            .children(blocks.into_iter().map(move |block| match block {
                Ok(block) => centred(block.body).pt(px(block.pad)),
                // Off screen: only its place, padding included.
                Err(height) => div().w_full().h(height),
            }))
            .child(div().w_full().h(spacer))
    }
}

impl crate::Page for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        <Self as Render>::render(self, window, cx).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn search_ignores_case_and_accents() {
        assert_eq!(super::fold("Áudio nos ÍCONES"), "audio nos icones");
        assert!(super::fold("Configuração").contains(&super::fold("configuracao")));
    }

    #[test]
    fn a_dragged_group_takes_the_place_it_is_dropped_on() {
        use prime_files_core::config::SidebarSection::{Bookmarks, Drives, Recent, Tags};
        let order = [Recent, Bookmarks, Drives];
        // Down: it lands after the target, which moves up.
        assert_eq!(super::moved_section(&order, Recent, Drives), vec![Bookmarks, Drives, Recent]);
        assert_eq!(super::moved_section(&order, Recent, Bookmarks), vec![Bookmarks, Recent, Drives]);
        // Up: before the target, which moves down.
        assert_eq!(super::moved_section(&order, Drives, Recent), vec![Drives, Recent, Bookmarks]);
        // On itself, or on a group not listed: nothing moves.
        assert_eq!(super::moved_section(&order, Drives, Drives), order.to_vec());
        assert_eq!(super::moved_section(&order, Drives, Tags), order.to_vec());
    }
}

