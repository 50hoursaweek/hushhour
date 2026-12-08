//! Slowpage: a quiet Markdown editor for Linux, built with iced.

mod atomic;
mod backdrop;
mod editor;
mod focus;
mod frost;
mod highlight;
mod palette;
mod pointer;
mod prefs;
mod preview;
mod recent;
mod sound;
mod update;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::advanced::text::editor::{Cursor, Edit, LineEnding, Motion};
use iced::advanced::text::{LineHeight, Wrapping};
use iced::keyboard::{self, Key, Modifiers};
use iced::keyboard::key::Named;
use iced::widget::{
    button, center, column, container, scrollable, mouse_area, opaque, pick_list, row, rule, slider, space, stack, text, toggler,
};
use iced::window;

use editor::widget::{self as text_editor, TextEditor};
use focus::{Control, Focus, ring};
use hushhour_core::history::{History, position_at};
use hushhour_core::{history, music, stats};
use iced::{Background, Border, Color, Element, Font, Length, Padding, Shadow, Subscription, Task, Theme, Vector};

use highlight::{FocusMode, MarkdownHighlighter, Settings as HlSettings, sentence_at};
use iced::advanced::text::editor::Position;
use palette::{ThemeKind, mix};
use music::{Music, MusicDirs};
use prefs::{Backdrop, FontKind, UpdateCheck, MAX_LINE_HEIGHT, MAX_SIZE, MAX_TRANSPARENCY, MIN_LINE_HEIGHT, MIN_SIZE, Preferences, SoundSet, ViewMode};
use stats::Stats;

const APP_NAME: &str = "Slowpage";
/// Incremented by build.rs on every build; see the About section of the menu.
const BUILD: &str = env!("SLOWPAGE_BUILD");
/// The dark icon is the window and launcher icon; the About dialog uses the light one in the
/// light and sepia themes.
const APP_ICON: &[u8] = include_bytes!("../assets/icon-256.png");
const APP_ICON_LIGHT: &[u8] = include_bytes!("../assets/icon-light-256.png");

/// The About icon for a theme. Made once: every `Handle::from_bytes` gets a new id, so a
/// handle built in `view` looked like a new image on each redraw (the caret blinks twice a
/// second) and the icon flickered while iced loaded it again.
fn about_icon(theme: ThemeKind) -> iced::widget::image::Handle {
    use iced::widget::image::Handle;
    static DARK: std::sync::LazyLock<Handle> = std::sync::LazyLock::new(|| Handle::from_bytes(APP_ICON));
    static LIGHT: std::sync::LazyLock<Handle> = std::sync::LazyLock::new(|| Handle::from_bytes(APP_ICON_LIGHT));
    match theme {
        ThemeKind::Dark => DARK.clone(),
        ThemeKind::Light | ThemeKind::Sepia => LIGHT.clone(),
    }
}
const REPOSITORY: &str = "https://github.com/50hoursaweek/hushhour";
/// The menu and dialogs use Lato Regular (Light was too thin to read at a display scale
/// of 1); the editor uses Plex Mono, Plex Sans and Literata.
const UI_FONT: Font = Font {
    family: iced::font::Family::Name("Lato"),
    weight: iced::font::Weight::Normal,
    stretch: iced::font::Stretch::Normal,
    style: iced::font::Style::Normal,
};
const DRAG_STRIP: f32 = 28.0;
/// What the update question says, in the welcome dialog and in its own dialog.
/// The keyboard shortcuts, by group, as the Shortcuts dialog and the welcome list them.
const SHORTCUTS: [(&str, &[(&str, &str)]); 5] = [
    ("WRITING", &[
        ("Ctrl+Z", "Undo"),
        ("Ctrl+Shift+Z", "Redo"),
        ("Ctrl+D", "Spotlight"),
        ("Ctrl+T", "Anchor the caret line"),
    ]),
    ("FILE", &[
        ("Ctrl+N", "New"),
        ("Ctrl+O", "Open"),
        ("Ctrl+S", "Save"),
        ("Ctrl+Shift+S", "Save as"),
        ("Ctrl+Q", "Quit"),
    ]),
    ("LOOK", &[
        ("Ctrl+Shift+T", "Theme"),
        ("Ctrl+Shift+F", "Font"),
        ("Ctrl+=  Ctrl+-", "Zoom"),
        ("Ctrl+Shift+P", "Editor, split, preview"),
    ]),
    ("WINDOW", &[
        ("F11", "Fullscreen"),
        ("Ctrl+Shift+D", "Window decorations"),
    ]),
    ("MENU AND DIALOGS", &[
        ("Ctrl+,", "Menu"),
        ("F1", "These shortcuts"),
        ("Tab  Shift+Tab", "Next, previous control"),
        ("Enter", "Press a button"),
        ("←  →", "Change a setting"),
        ("Esc", "Close"),
    ]),
];

/// Pages of the welcome: hello, sound and music, shortcuts, before you start.
const WELCOME_PAGES: usize = 4;

const UPDATE_QUESTION: &str = "Slowpage can check GitHub once a day for a new version and tell you in the status bar. It sends nothing about you or your documents.";
/// Status bar text fades this far towards the page colour: 4.5:1 or better in every theme.
const STATUS_FADE: f32 = 0.3;
// Text column layout. The measure is set in characters of the window's base size
// (not the zoomed size), so zooming reflows text inside a column whose margins
// stay put; effective width = min(window width - 2 * padding, MEASURE_CH ch), centred.
/// Maximum line length in characters of running text at the base size.
const MEASURE_CH: f32 = 66.0;
/// Minimum horizontal padding on each side of the text, in em of the body size.
const SIDE_PADDING_EM: f32 = 1.75;
/// Body size steps with window width: points added to the preferred size at or above each width.
/// With the default 18 pt this gives 18 px below 900, 20 px from 900 and 22 px from 1400.
const SIZE_STEPS: [(f32, f32); 2] = [(900.0, 2.0), (1400.0, 4.0)];
/// The size the column is measured against before the user's zoom is applied.
const BASE_SIZE: f32 = 18.0;
const EDGE: f32 = 6.0;
/// Corner radius of the undecorated window, matching typical desktop windows.
const CORNER_RADIUS: f32 = 12.0;
const WINDOW_SIZE: (f32, f32) = (1100.0, 780.0);

/// What the keyboard talks to while it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overlay {
    Menu,
    Dialog(Dialog),
}

/// The dialogs reachable from the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialog {
    Welcome,
    Shortcuts,
    Credits,
    /// Asks what to do with unsaved changes before `Pending` goes ahead.
    Unsaved(Pending),
    Appearance,
    Sound,
    About,
    /// Asks once whether Slowpage may check for updates (for users past the welcome dialog).
    Updates,
}

/// An action that would lose unsaved changes and therefore waits for the user's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Quit,
    New,
    Open,
    /// Open the file held in `Slowpage::pending_path`.
    OpenRecent,
    /// Replace the document with the already loaded file in `Slowpage::pending_open`.
    Replace,
}

/// What a "Don't save" answer permits: one Open request may replace one exact revision
/// of the document. An edit in between makes the permission void.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Authorisation {
    request: u64,
    generation: u64,
    edits: u64,
}

struct Slowpage {
    content: text_editor::Content,
    /// Cached copy of the document, kept in sync after every edit.
    text: String,
    /// The text as last loaded or saved; the document is dirty when `text` differs from it.
    saved_text: Arc<String>,
    history: History,
    path: Option<PathBuf>,
    dirty: bool,
    /// Bumped whenever the document is replaced; results of older requests are ignored.
    generation: u64,
    /// Bumped on every edit; lets a "Don't save" answer authorise one specific replacement.
    edits: u64,
    /// Each Open or read gets an id; only the latest outstanding one may replace the document.
    next_request: u64,
    open_request: Option<u64>,
    /// Set by "Don't save" for an Open: the request whose result may replace the document,
    /// and the revision the user agreed to lose. Any edit in between revokes it.
    replace_authorised: Option<Authorisation>,
    /// Set once quitting has begun: late results and attachments are then ignored.
    quitting: bool,
    /// False in tests and diagnostic runs: nothing is written under the config directory,
    /// neither preferences nor the recent list.
    persist: bool,
    /// Where the recent list is written when persisting; `None` keeps it in memory only.
    recent_store: Option<PathBuf>,
    /// The preview model, rebuilt from the text while a preview is on screen; empty otherwise.
    preview: hushhour_core::preview::Document,
    /// The caret line the preview was last scrolled to, so it only moves when the caret does.
    preview_synced_line: Option<usize>,
    /// Debug `--line=N`: where to put the caret once the file given on the command line is in.
    line_after_load: Option<usize>,
    /// Byte limit for the document: `MAX_DOCUMENT_BYTES`, smaller in tests. Every growing
    /// edit is checked against it, so the document always stays reopenable.
    size_limit: u64,
    /// A file that finished loading while the document had new changes; waits for an answer.
    pending_open: Option<(PathBuf, Arc<String>)>,
    /// True while a write is in flight; a second Save waits for it.
    saving: bool,
    prefs: Preferences,
    sound: sound::Sound,
    music_dirs: MusicDirs,
    /// Menu options for the music picker: the built-ins, then the files found in `music_dir`.
    music_options: Vec<Music>,
    menu_open: bool,
    dialog: Option<Dialog>,
    /// Set while a save is in flight on behalf of a pending action; it runs once the save succeeds.
    after_save: Option<Pending>,
    /// The recent file waiting behind the unsaved-changes dialog.
    pending_path: Option<PathBuf>,
    recent: Vec<PathBuf>,
    /// Compositor effects for the window; `None` until attached or when not on Wayland.
    frost: Option<frost::Frost>,
    frost_attach_started: bool,
    fullscreen: bool,
    maximized: bool,
    window_width: f32,
    window_height: f32,
    top_strip_hovered: bool,
    highlight: HlSettings,
    stats: Stats,
    notice: Option<String>,
    /// The background's clock, brought to a stop while the user types.
    motion: backdrop::Motion,
    backdrop_tick: Option<Instant>,
    last_typed: Option<Instant>,
    /// The mouse pointer is hidden from the first keystroke until the mouse moves.
    pointer_hidden: bool,
    /// The control picked with the keyboard in the open menu or dialog (by its place in
    /// reading order); `None`, or a different overlay, means the overlay's default.
    kb_focus: Option<(Overlay, usize)>,
    /// The page the welcome is on.
    welcome_page: usize,
    focused: bool,
    /// Debug: a `--screenshot` capture is pending.
    capturing: bool,
    /// A newer release than this build, found by the update check.
    update_available: Option<update::Release>,
    /// What the last update check said, for the About dialog.
    update_status: Option<String>,
    update_checking: bool,
    /// Debug `--check-update`: print the result of one check and quit.
    update_once: bool,
}

#[derive(Debug, Clone)]
enum Message {
    Edit(text_editor::Action),
    New,
    Open,
    /// A file finished loading (or failed) for the request that asked for it.
    Opened { request: u64, result: Result<(PathBuf, Arc<String>), String> },
    OpenRecent(PathBuf),
    Save,
    SaveAs,
    /// A write finished; carries the generation and the exact text that was written.
    Saved { generation: u64, text: Arc<String>, result: Result<PathBuf, String> },
    CycleFocus,
    ToggleTypewriter,
    CycleTheme,
    CycleFont,
    ZoomIn,
    ZoomOut,
    Undo,
    Redo,
    KeyPressed(Key, Modifiers),
    SelfTest,
    SoundTest,
    SetView(ViewMode),
    CycleView,
    /// A link clicked in the preview; only web and mail addresses are opened.
    OpenLink(String),
    /// Debug: capture the window into a PNG once it has settled, then quit.
    Screenshot(PathBuf),
    /// Debug: put the caret at the start of a line (after the file has loaded).
    CursorToLine(usize),
    ScreenshotTaken(PathBuf, window::Screenshot),
    CursorToEnd,
    DragWindow,
    ResizeWindow(window::Direction),
    TopStripHovered(bool),
    ToggleMaximize,
    Minimize,
    ToggleFullscreen,
    WindowResized(iced::Size),
    Maximized(bool),
    ToggleDecorations,
    ToggleMenu,
    OpenDialog(Dialog),
    /// Closes the menu and any dialog.
    CloseMenu,
    SetTheme(ThemeKind),
    SetFont(FontKind),
    SetSize(f32),
    SetLineHeight(f32),
    SetFocus(FocusMode),
    SetTypewriter(bool),
    SetTypingSound(bool),
    SetSoundSet(SoundSet),
    SetSoundVolume(f32),
    SetMusic(Music),
    SetMusicVolume(f32),
    SetShowWelcome(bool),
    /// Go to a page of the welcome.
    WelcomePage(usize),
    /// F1: show the keyboard shortcuts, or close them.
    ToggleShortcuts,
    OpenRepository,
    /// Carry out a pending action without saving.
    Discard(Pending),
    /// Save first, then carry out the pending action.
    SaveThen(Pending),
    FrostAttached(Option<frost::Frost>),
    /// Persist the preferences (sliders call this on release rather than on every tick).
    SavePrefs,
    OpenLicences,
    SetFrost(bool),
    SetFrostTransparency(f32),
    SetFrostThickness(f32),
    SetBackdrop(Backdrop),
    SetUpdateCheck(UpdateCheck),
    /// Time to see whether an update check is due.
    UpdateDue,
    /// Debug `--check-update`: check now, print the result and quit.
    CheckUpdateNow,
    UpdateChecked(Result<update::Release, String>),
    /// Advances the background animation (only while a pattern is shown and the window has focus).
    BackdropTick(Instant),
    WindowFocused(bool),
    /// The mouse moved, clicked or scrolled: show the pointer again.
    ShowPointer,
    Quit,
}

impl Slowpage {
    fn new() -> (Self, Task<Message>) {
        let music_dirs = MusicDirs::locate();
        // Create the user's folder so it is easy to find and drop tracks into.
        let _ = std::fs::create_dir_all(&music_dirs.user);
        let mut app = Self::fresh(Preferences::load(), recent::load(), music_dirs);
        app.dialog = first_dialog(&app.prefs);
        // The first update check waits until the window and the document have settled.
        let mut tasks = vec![
            iced::widget::operation::focus_next(),
            after(Duration::from_secs(10)).map(|_| Message::UpdateDue),
        ];
        let named = app.apply_args(std::env::args_os().skip(1), &mut tasks);
        // With no file named, carry on with the last one, caret at the end.
        let last = named.is_none().then(|| app.last_file()).flatten();
        let reopened = last.is_some();
        if let Some(path) = named.or(last) {
            let read = app.read(path);
            // `--line=N` and the caret at the end apply once the file is in, not to the
            // empty document before it.
            tasks.push(match app.line_after_load.take() {
                Some(line) => read.chain(Task::done(Message::CursorToLine(line))),
                None if reopened => read.chain(Task::done(Message::CursorToEnd)),
                None => read,
            });
        }
        (app, Task::batch(tasks))
    }

    /// The initial state, without touching the environment: tests build it directly.
    fn fresh(prefs: Preferences, recent: Vec<PathBuf>, music_dirs: MusicDirs) -> Self {
        let mut app = Self {
            content: text_editor::Content::new(),
            text: String::new(),
            saved_text: Arc::new(String::new()),
            history: History::default(),
            path: None,
            dirty: false,
            generation: 0,
            edits: 0,
            next_request: 0,
            open_request: None,
            replace_authorised: None,
            quitting: false,
            persist: true,
            recent_store: recent::path(),
            size_limit: MAX_DOCUMENT_BYTES,
            line_after_load: None,
            preview: hushhour_core::preview::Document::default(),
            preview_synced_line: None,
            pending_open: None,
            saving: false,
            sound: sound::Sound::start(music_dirs.clone()),
            prefs,
            music_dirs,
            music_options: Vec::new(),
            menu_open: false,
            dialog: None,
            after_save: None,
            pending_path: None,
            recent,
            frost: None,
            frost_attach_started: false,
            fullscreen: false,
            maximized: false,
            window_width: WINDOW_SIZE.0,
            window_height: WINDOW_SIZE.1,
            top_strip_hovered: false,
            highlight: HlSettings::default(),
            stats: Stats::default(),
            notice: None,
            motion: backdrop::Motion::default(),
            backdrop_tick: None,
            last_typed: None,
            pointer_hidden: false,
            kb_focus: None,
            welcome_page: 0,
            focused: true,
            capturing: false,
            update_available: None,
            update_status: None,
            update_checking: false,
            update_once: false,
        };
        app.update_available = app.known_update();
        app.refresh_music_options();
        // Music is never started automatically; only its volume is remembered.
        app.sound.set_music_volume(app.prefs.music_volume);
        app
    }

    /// The file to reopen at launch when none is named: the most recent one, if it is still
    /// there. Diagnostic and screenshot runs (which do not persist) start empty.
    fn last_file(&self) -> Option<PathBuf> {
        self.recent.first().filter(|path| self.persist && path.is_file()).cloned()
    }

    /// Apply command-line options; returns the file to open, if any.
    /// Options come before `--`; everything after it, and anything not starting with
    /// `--`, is a path. Paths stay as OS strings: Linux file names need not be UTF-8.
    fn apply_args(&mut self, args: impl Iterator<Item = std::ffi::OsString>, tasks: &mut Vec<Task<Message>>) -> Option<PathBuf> {
        let app = self;
        let mut options_done = false;
        let mut file: Option<PathBuf> = None;
        for arg in args {
            let option = (!options_done).then(|| arg.to_str().filter(|a| a.starts_with("--"))).flatten();
            match option {
                Some("--") => options_done = true,
                Some("--anchor") => app.prefs.typewriter = true,
                Some("--menu") => app.menu_open = true,
                Some("--dialog=appearance") => app.dialog = Some(Dialog::Appearance),
                Some("--dialog=sound") => app.dialog = Some(Dialog::Sound),
                Some("--dialog=about") => app.dialog = Some(Dialog::About),
                Some("--dialog=welcome") => app.dialog = Some(Dialog::Welcome),
                Some("--dialog=shortcuts") => app.dialog = Some(Dialog::Shortcuts),
                Some(s) if s.starts_with("--welcome-page=") => {
                    app.dialog = Some(Dialog::Welcome);
                    app.welcome_page = s["--welcome-page=".len()..].parse::<usize>().unwrap_or(0).min(WELCOME_PAGES - 1);
                }
                Some("--dialog=unsaved") => app.dialog = Some(Dialog::Unsaved(Pending::Quit)),
                Some("--dialog=updates") => app.dialog = Some(Dialog::Updates),
                Some("--check-update") => {
                    app.persist = false;
                    tasks.push(Task::done(Message::CheckUpdateNow));
                }
                // Diagnostic runs leave the configuration directory untouched.
                Some("--soundtest") => {
                    app.persist = false;
                    tasks.push(Task::done(Message::SoundTest));
                }
                Some("--end") => tasks.push(Task::done(Message::CursorToEnd)),
                // Read in `main` before the window exists; accepted here so it is not "unknown".
                Some(s) if s.starts_with("--size=") => {}
                Some(s) if s.starts_with("--line=") => app.line_after_load = s["--line=".len()..].parse().ok(),
                // Debug: start in another view (the view is not remembered between launches).
                Some(s) if s.starts_with("--view=") => {
                    if let Some(view) = ViewMode::ALL.into_iter().find(|v| v.label().eq_ignore_ascii_case(&s["--view=".len()..])) {
                        app.prefs.view = view;
                        app.refresh_preview();
                    }
                }
                Some(s) if s.starts_with("--screenshot=") => {
                    app.persist = false;
                    tasks.push(Task::done(Message::Screenshot(PathBuf::from(&s["--screenshot=".len()..]))));
                }
                Some("--selftest") => {
                    app.persist = false;
                    tasks.push(Task::done(Message::SelfTest));
                }
                Some(other) => {
                    eprintln!("slowpage: unknown option {other}");
                    std::process::exit(2);
                }
                None => {
                    // Only the first file opens; a second one would race the first.
                    if file.is_none() {
                        file = Some(PathBuf::from(arg));
                    } else {
                        eprintln!("slowpage: ignoring extra path {}", PathBuf::from(arg).display());
                    }
                }
            }
        }
        file
    }

    fn title(&self) -> String {
        let name = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".to_owned());
        let flag = if self.dirty { "•" } else { "" };
        format!("{flag}{name} — {APP_NAME}")
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        // Actions chosen from the menu close it; the result should be visible, not hidden behind the card.
        if matches!(
            message,
            Message::New
                | Message::Open
                | Message::OpenRecent(_)
                | Message::Save
                | Message::SaveAs
                | Message::ToggleFullscreen
                | Message::ToggleDecorations
        ) {
            self.menu_open = false;
        }
        match message {
            Message::Edit(action) => {
                // An edit that would take the document past the size limit is refused before
                // anything changes, so what the editor holds can always be saved and reopened.
                // Deletions are never refused.
                if let text_editor::Action::Edit(edit) = &action {
                    let added = self.added_bytes(edit);
                    if added > 0 && !edit_fits(self.text.len(), self.selected_bytes(), added, self.size_limit) {
                        let mb = self.size_limit / 1024 / 1024;
                        self.notice = Some(if matches!(edit, Edit::Paste(_)) {
                            format!("Paste refused: the document would exceed {mb} MB")
                        } else {
                            format!("The document is at its {mb} MB limit; nothing more can be added")
                        });
                        return Task::none();
                    }
                }
                let is_edit = action.is_edit();
                let key = match &action {
                    text_editor::Action::Edit(Edit::Enter) => Some(sound::Key::Enter),
                    text_editor::Action::Edit(Edit::Backspace | Edit::Delete) => Some(sound::Key::Backspace),
                    text_editor::Action::Edit(_) => Some(sound::Key::Character),
                    _ => None,
                };
                let before = self.content.cursor().position;
                self.content.perform(action);
                if let Some(key) = key
                    && self.prefs.typing_sound
                {
                    self.sound.play(key, self.prefs.sound_set, self.prefs.sound_volume);
                }
                if is_edit {
                    self.last_typed = Some(Instant::now());
                    self.pointer_hidden = true;
                    let new_text = self.content.text();
                    let after = self.content.cursor().position;
                    if self.history.record(&self.text, &new_text, core_pos(before), core_pos(after)) {
                        self.edits += 1;
                        self.notice = None;
                    }
                    self.stats = stats::compute(&new_text);
                    self.text = new_text;
                    self.update_dirty();
                    self.refresh_preview();
                }
                self.refresh_focus();
                self.sync_preview()
            }
            Message::Undo => {
                if let Some(d) = self.history.undo() {
                    self.apply(d.offset, d.inserted.len(), &d.removed, iced_pos(d.cursor_before));
                }
                self.sync_preview()
            }
            Message::Redo => {
                if let Some(d) = self.history.redo() {
                    self.apply(d.offset, d.removed.len(), &d.inserted, iced_pos(d.cursor_after));
                }
                self.sync_preview()
            }
            Message::New => {
                if self.dirty {
                    return self.ask_unsaved(Pending::New);
                }
                self.proceed(Pending::New)
            }
            Message::Open => {
                if self.dirty {
                    return self.ask_unsaved(Pending::Open);
                }
                self.proceed(Pending::Open)
            }
            Message::OpenRecent(path) => {
                if self.dirty {
                    self.pending_path = Some(path);
                    return self.ask_unsaved(Pending::OpenRecent);
                }
                self.read(path)
            }
            Message::Discard(pending) => {
                self.dialog = None;
                // The document is not marked clean here: if the replacement never happens
                // (cancelled chooser, unreadable file) its unsaved changes stay protected.
                // For an Open, the request started below is the one allowed to replace it.
                let task = self.proceed(pending);
                if matches!(pending, Pending::Open | Pending::OpenRecent) {
                    // The permission names the request and the revision it was given for:
                    // an edit made while the chooser or the read is pending revokes it.
                    self.replace_authorised = self
                        .open_request
                        .map(|request| Authorisation { request, generation: self.generation, edits: self.edits });
                }
                task
            }
            Message::SaveThen(pending) => {
                self.dialog = None;
                if self.saving {
                    // Not armed: a save that was not asked for here must not carry the action out.
                    self.notice = Some("Still saving…".to_owned());
                    return Task::none();
                }
                self.after_save = Some(pending);
                self.update(Message::Save)
            }
            Message::Opened { request, result } => {
                if self.quitting || self.open_request != Some(request) {
                    // Superseded by a later request, or the document was replaced meanwhile.
                    return Task::none();
                }
                self.open_request = None;
                let (path, text) = match result {
                    Ok(loaded) => loaded,
                    Err(e) => {
                        // Cancelled or unreadable: this request's permission dies with it.
                        if self.replace_authorised.is_some_and(|a| a.request == request) {
                            self.replace_authorised = None;
                        }
                        if !e.is_empty() {
                            self.notice = Some(e);
                        }
                        return Task::none();
                    }
                };
                let authorised = self
                    .replace_authorised
                    .take()
                    .is_some_and(|a| a.request == request && a.generation == self.generation && a.edits == self.edits);
                if self.dirty && !authorised {
                    // Edited since "Don't save" was answered (or never asked): ask again rather
                    // than replace silently. The loaded text waits for the answer.
                    self.pending_open = Some((path, text));
                    return self.ask_unsaved(Pending::Replace);
                }
                self.replace_with(path, &text);
                Task::none()
            }
            Message::Save => {
                if self.saving {
                    self.notice = Some("Still saving…".to_owned());
                    return Task::none();
                }
                match self.path.clone() {
                    Some(path) => self.write(path),
                    None => self.update(Message::SaveAs),
                }
            }
            Message::SaveAs => {
                if self.saving {
                    self.notice = Some("Still saving…".to_owned());
                    return Task::none();
                }
                self.saving = true;
                // As for Save: edits made while the chooser is open start a new undo step.
                self.history.end_group();
                let generation = self.generation;
                let text = Arc::new(self.content.text());
                let written = text.clone();
                let name = suggested_name(self.path.as_deref(), &text);
                Task::perform(save_dialog(text, name), move |result| Message::Saved { generation, text: written.clone(), result })
            }
            Message::Saved { generation, text, result } => {
                self.saving = false;
                if generation != self.generation {
                    // Belongs to a document that has since been replaced: ignore it.
                    self.after_save = None;
                    return Task::none();
                }
                match result {
                    Ok(path) => {
                        let recent_error = self.remember(&path);
                        self.path = Some(path);
                        self.saved_text = text;
                        self.history.end_group();
                        self.update_dirty();
                        let saved = if self.dirty { "Saved (edited since)" } else { "Saved" };
                        // A recent-list failure is shown alongside the result, never instead of it.
                        self.notice = Some(match recent_error {
                            Some(e) => format!("{saved}. {e}"),
                            None => saved.to_owned(),
                        });
                        match self.after_save.take() {
                            // Typed while the chooser was open: the new text is not saved, ask again.
                            Some(pending) if self.dirty => self.ask_unsaved(pending),
                            Some(pending) => self.proceed(pending),
                            None => Task::none(),
                        }
                    }
                    Err(e) => {
                        // A cancelled Save As also lands here: the pending action is dropped.
                        self.after_save = None;
                        self.notice = Some(format!("Save failed: {e}"));
                        Task::none()
                    }
                }
            }
            Message::CycleFocus => self.update(Message::SetFocus(self.prefs.focus.next())),
            Message::CycleView => self.update(Message::SetView(self.prefs.view.next())),
            Message::SetView(view) => {
                self.prefs.view = view;
                self.refresh_preview();
                // Scroll the preview to the caret on arrival, wherever it was.
                self.preview_synced_line = None;
                let sync = self.sync_preview();
                // Back to a view with the editor: give it the keyboard again.
                let focus = if view.shows_editor() { iced::widget::operation::focus_next() } else { Task::none() };
                Task::batch([sync, focus])
            }
            Message::OpenLink(url) => {
                if preview::openable(&url) {
                    let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
                }
                Task::none()
            }
            Message::ToggleTypewriter => self.update(Message::SetTypewriter(!self.prefs.typewriter)),
            Message::CycleTheme => self.update(Message::SetTheme(self.prefs.theme.next())),
            Message::CycleFont => self.update(Message::SetFont(self.prefs.font.next())),
            Message::ZoomIn => {
                let _ = self.update(Message::SetSize(self.prefs.size + 1.0));
                self.save_prefs()
            }
            Message::ZoomOut => {
                let _ = self.update(Message::SetSize(self.prefs.size - 1.0));
                self.save_prefs()
            }
            Message::SetFocus(focus) => {
                self.prefs.focus = focus;
                self.refresh_focus();
                self.save_prefs()
            }
            Message::SetTypewriter(on) => {
                self.prefs.typewriter = on;
                self.save_prefs()
            }
            Message::SetTypingSound(on) => {
                self.prefs.typing_sound = on;
                self.save_prefs()
            }
            Message::SetSoundSet(set) => {
                self.prefs.sound_set = set;
                self.sound.play(sound::Key::Character, set, self.prefs.sound_volume);
                self.save_prefs()
            }
            Message::SetSoundVolume(v) => {
                self.prefs.sound_volume = ((v * 20.0).round() / 20.0).clamp(0.0, 1.0);
                // Preview the new level right away.
                self.sound.play(sound::Key::Character, self.prefs.sound_set, self.prefs.sound_volume);
                Task::none()
            }
            Message::SetTheme(theme) => {
                self.prefs.theme = theme;
                self.apply_frost();
                self.save_prefs()
            }
            Message::SetFont(font) => {
                self.prefs.font = font;
                self.refresh_focus();
                self.save_prefs()
            }
            Message::SetSize(size) => {
                self.prefs.size = size.round().clamp(MIN_SIZE, MAX_SIZE);
                Task::none()
            }
            Message::SavePrefs => self.save_prefs(),
            Message::SetLineHeight(lh) => {
                self.prefs.line_height = ((lh * 20.0).round() / 20.0).clamp(MIN_LINE_HEIGHT, MAX_LINE_HEIGHT);
                Task::none()
            }
            Message::ToggleMenu => {
                self.kb_focus = None;
                self.dialog = None;
                self.menu_open = !self.menu_open;
                if self.menu_open {
                    self.refresh_music_options();
                }
                Task::none()
            }
            Message::SetMusic(music) => {
                self.prefs.music = music.clone();
                self.sound.set_music(music);
                self.save_prefs()
            }
            Message::OpenRepository => {
                // Hand the URL to the desktop's default browser.
                let _ = std::process::Command::new("xdg-open").arg(REPOSITORY).spawn();
                Task::none()
            }
            Message::WelcomePage(page) => {
                self.welcome_page = page.min(WELCOME_PAGES - 1);
                self.kb_focus = None;
                if self.welcome_page == 1 {
                    self.refresh_music_options();
                }
                Task::none()
            }
            Message::ToggleShortcuts => {
                if self.dialog == Some(Dialog::Shortcuts) {
                    self.update(Message::CloseMenu)
                } else {
                    self.update(Message::OpenDialog(Dialog::Shortcuts))
                }
            }
            Message::SetShowWelcome(show) => {
                self.prefs.show_welcome = show;
                self.save_prefs()
            }
            Message::SetMusicVolume(v) => {
                self.prefs.music_volume = ((v * 20.0).round() / 20.0).clamp(0.0, 1.0);
                self.sound.set_music_volume(self.prefs.music_volume);
                Task::none()
            }
            Message::OpenDialog(dialog) => {
                self.kb_focus = None;
                if dialog == Dialog::Welcome {
                    self.welcome_page = 0;
                }
                self.menu_open = false;
                self.dialog = Some(dialog);
                if dialog == Dialog::Sound {
                    self.refresh_music_options();
                }
                Task::none()
            }
            Message::CloseMenu => {
                self.kb_focus = None;
                self.menu_open = false;
                if matches!(self.dialog, Some(Dialog::Unsaved(_))) {
                    // Cancelling the unsaved-changes dialog cancels the transition behind it,
                    // including one attached to a save that is still in flight.
                    self.cancel_transition();
                }
                self.dialog = None;
                Task::none()
            }
            Message::DragWindow => window::latest().and_then(window::drag),
            Message::ResizeWindow(direction) => {
                window::latest().and_then(move |id| window::drag_resize(id, direction))
            }
            Message::TopStripHovered(hovered) => {
                self.top_strip_hovered = hovered;
                Task::none()
            }
            Message::ToggleMaximize => window::latest().and_then(window::toggle_maximize),
            Message::Minimize => window::latest().and_then(|id| window::minimize(id, true)),
            Message::ToggleDecorations => window::latest().and_then(window::toggle_decorations),
            // The compositor does not announce maximisation, so ask after every resize;
            // the corners are square while maximised or fullscreen.
            Message::WindowResized(size) => {
                self.window_width = size.width;
                self.window_height = size.height;
                let maximized = window::latest().and_then(window::is_maximized).map(Message::Maximized);
                if self.frost_attach_started || !self.prefs.frost {
                    return maximized;
                }
                // Frosted glass is on and the window exists: bind the compositor effects, once.
                Task::batch([maximized, self.attach_frost()])
            }
            Message::FrostAttached(frost) => {
                if self.quitting {
                    // Too late to use it; release it so nothing is sent after shutdown began.
                    if let Some(f) = frost {
                        f.release();
                    }
                    return Task::none();
                }
                self.frost = frost;
                self.apply_frost();
                Task::none()
            }
            Message::SetFrost(on) => {
                self.prefs.frost = on;
                self.apply_frost();
                let save = self.save_prefs();
                if on && !self.frost_attach_started {
                    // First use: only now does the compositor get asked for the effects.
                    return Task::batch([save, self.attach_frost()]);
                }
                save
            }
            Message::OpenLicences => {
                if let Some(dir) = licences_dir() {
                    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
                }
                Task::none()
            }
            Message::SetFrostTransparency(v) => {
                self.prefs.frost_transparency = ((v * 20.0).round() / 20.0).clamp(0.0, MAX_TRANSPARENCY);
                self.apply_frost();
                Task::none()
            }
            Message::SetUpdateCheck(choice) => {
                self.prefs.update_check = choice;
                if self.dialog == Some(Dialog::Updates) {
                    self.dialog = None;
                }
                if choice != UpdateCheck::On {
                    self.update_available = None;
                }
                let save = self.save_prefs();
                Task::batch([save, self.check_update_if_due()])
            }
            Message::UpdateDue => self.check_update_if_due(),
            Message::CheckUpdateNow => {
                self.update_once = true;
                Task::perform(update::check(), Message::UpdateChecked)
            }
            Message::UpdateChecked(result) => {
                self.update_checking = false;
                if self.update_once {
                    match &result {
                        Ok(r) => println!(
                            "UPDATE latest={} current={} newer={}",
                            r.label(),
                            env!("CARGO_PKG_VERSION"),
                            r.version > update::current()
                        ),
                        Err(e) => println!("UPDATE failed: {e}"),
                    }
                    return self.quit();
                }
                match result {
                    Ok(release) => {
                        self.prefs.update_latest = release.label();
                        self.update_status = Some(if release.version > update::current() {
                            format!("Version {} is available.", release.label())
                        } else {
                            "You have the latest version.".to_owned()
                        });
                        self.update_available = self.known_update();
                        self.save_prefs()
                    }
                    Err(e) => {
                        // Offline, say: nothing in the window; the next try is a day later.
                        eprintln!("slowpage: update check failed: {e}");
                        self.update_status = Some("The last check could not reach GitHub.".to_owned());
                        Task::none()
                    }
                }
            }
            Message::SetBackdrop(backdrop) => {
                self.prefs.backdrop = backdrop;
                self.backdrop_tick = None;
                self.save_prefs()
            }
            Message::BackdropTick(now) => {
                self.advance_backdrop(now);
                Task::none()
            }
            Message::ShowPointer => {
                self.pointer_hidden = false;
                Task::none()
            }
            Message::WindowFocused(focused) => {
                self.focused = focused;
                self.pointer_hidden &= focused;
                // Time spent unfocused is not animated: the next tick starts afresh.
                self.backdrop_tick = None;
                Task::none()
            }
            Message::SetFrostThickness(v) => {
                self.prefs.frost_thickness = ((v * 20.0).round() / 20.0).clamp(0.0, 1.0);
                self.apply_frost();
                Task::none()
            }
            Message::Maximized(maximized) => {
                self.maximized = maximized;
                Task::none()
            }
            Message::ToggleFullscreen => {
                self.fullscreen = !self.fullscreen;
                let mode = if self.fullscreen { window::Mode::Fullscreen } else { window::Mode::Windowed };
                window::latest().and_then(move |id| window::set_mode(id, mode))
            }
            Message::Quit => {
                if self.dirty {
                    return self.ask_unsaved(Pending::Quit);
                }
                self.quit()
            }
            Message::CursorToEnd => {
                self.content.perform(text_editor::Action::Move(Motion::DocumentEnd));
                self.refresh_focus();
                Task::none()
            }
            // Play a few keys at full volume and exit; used to check audio output.
            Message::SoundTest => {
                for key in [sound::Key::Character, sound::Key::Character, sound::Key::Enter, sound::Key::Backspace] {
                    self.sound.play(key, self.prefs.sound_set, 1.0);
                    std::thread::sleep(std::time::Duration::from_millis(180));
                }
                std::thread::sleep(std::time::Duration::from_millis(700));
                println!("SOUNDTEST DONE");
                self.quit()
            }
            Message::CursorToLine(line) => {
                let line = line.min(self.content.line_count().saturating_sub(1));
                self.content.move_to(Cursor { position: Position { line, column: 0 }, selection: None });
                self.refresh_focus();
                Task::none()
            }
            Message::Screenshot(path) => {
                // A still background: captures are repeatable, and iced's capture drops
                // the editor's text while a timer keeps the view updating.
                self.capturing = true;
                // Let the first frames, the fonts and the opened file settle, then capture.
                after(std::time::Duration::from_millis(1500)).then(move |_| {
                    let path = path.clone();
                    window::latest().and_then(window::screenshot).map(move |shot| Message::ScreenshotTaken(path.clone(), shot))
                })
            }
            Message::ScreenshotTaken(path, shot) => {
                let (w, h) = (shot.size.width, shot.size.height);
                match image::save_buffer(&path, &shot.rgba, w, h, image::ColorType::Rgba8) {
                    Ok(()) => println!("SCREENSHOT {} {w}x{h} scale {}", path.display(), shot.scale_factor),
                    Err(e) => eprintln!("slowpage: could not write {}: {e}", path.display()),
                }
                self.quit()
            }
            Message::SelfTest => match self.selftest() {
                Ok(()) => {
                    println!("SELFTEST PASS");
                    self.quit()
                }
                Err(e) => {
                    println!("SELFTEST FAIL: {e}");
                    // Ends the process at once, without unwinding or running any destructor:
                    // no Wayland object is touched on this path (see the frost invariant).
                    std::process::exit(1)
                }
            },
            Message::KeyPressed(key, modifiers) => {
                if let Some(overlay) = self.overlay()
                    && let Some(task) = self.overlay_key(overlay, &key, modifiers)
                {
                    return task;
                }
                match shortcut(&key, modifiers) {
                    Some(m) => self.update(m),
                    None => Task::none(),
                }
            }
        }
    }

    /// The menu or dialog receiving keys: a dialog over the menu wins.
    fn overlay(&self) -> Option<Overlay> {
        self.dialog.map(Overlay::Dialog).or(self.menu_open.then_some(Overlay::Menu))
    }

    /// The focus to build `overlay` with: the keyboard's pick if it was made there, else
    /// its default control (only for the overlay on top).
    fn focus_for(&self, overlay: Overlay) -> Focus {
        let top = self.overlay() == Some(overlay);
        match self.kb_focus {
            Some((o, i)) if top && o == overlay => Focus::new(Some(i), true),
            _ => Focus::new(None, top),
        }
    }

    /// The controls of `overlay` in reading order, from building it as `view` does.
    fn overlay_controls(&self, overlay: Overlay) -> Focus {
        let mut f = self.focus_for(overlay);
        let _ = match overlay {
            Overlay::Menu => self.menu(&mut f),
            Overlay::Dialog(dialog) => self.dialog(dialog, &mut f),
        };
        f
    }

    /// Keys while the menu or a dialog is open: Tab, Shift+Tab and the up and down arrows
    /// move the focus, Enter or Space activates, Left and Right change a choice, switch or
    /// slider, Esc closes (and answers "Don't check" to the update question). Other keys
    /// (the Ctrl shortcuts) are left to the caller.
    fn overlay_key(&mut self, overlay: Overlay, key: &Key, modifiers: Modifiers) -> Option<Task<Message>> {
        let f = self.overlay_controls(overlay);
        let current = f.current();
        let n = f.controls.len();
        let focused = current.and_then(|i| f.controls.get(i)).cloned().unwrap_or_default();
        let mut step = |forward: bool| {
            if n > 0 {
                let next = match current {
                    None if forward => 0,
                    None => n - 1,
                    Some(i) if forward => (i + 1) % n,
                    Some(i) => (i + n - 1) % n,
                };
                self.kb_focus = Some((overlay, next));
            }
            Some(Task::none())
        };
        match key.as_ref() {
            Key::Named(Named::Tab) => step(!modifiers.shift()),
            Key::Named(Named::ArrowDown) => step(true),
            Key::Named(Named::ArrowUp) => step(false),
            Key::Named(Named::Escape) => Some(match overlay {
                Overlay::Dialog(Dialog::Updates) => self.update(Message::SetUpdateCheck(UpdateCheck::Off)),
                _ => self.update(Message::CloseMenu),
            }),
            Key::Named(Named::Enter | Named::Space) => Some(match focused.activate {
                Some(message) => self.update(message),
                None => Task::none(),
            }),
            Key::Named(Named::ArrowLeft | Named::ArrowRight) => {
                let change = if matches!(key, Key::Named(Named::ArrowLeft)) { focused.left } else { focused.right };
                Some(match change {
                    Some(message) => {
                        let task = self.update(message);
                        Task::batch([task, self.update(Message::SavePrefs)])
                    }
                    None => Task::none(),
                })
            }
            Key::Character("d" | "D") if !modifiers.command() => match overlay {
                Overlay::Dialog(Dialog::Unsaved(pending)) => Some(self.update(Message::Discard(pending))),
                _ => None,
            },
            _ => None,
        }
    }

    /// The one way out: release the compositor effects, persist the settings, stop.
    /// Every exit that stops the event loop comes through here: Quit (clean or after the
    /// dialog), the close button, and the diagnostic runs. The self-test's failure path
    /// is the deliberate exception: `process::exit(1)` terminates without running any
    /// destructor, so no Wayland object is touched at all (see `frost.rs`).
    fn quit(&mut self) -> Task<Message> {
        if !self.quitting {
            self.quitting = true;
            if let Some(frost) = self.frost.take() {
                frost.release();
            }
            if self.persist {
                let _ = self.prefs.save();
            }
        }
        iced::exit()
    }

    /// Forget a document transition that was waiting on the unsaved-changes dialog.
    fn cancel_transition(&mut self) {
        self.after_save = None;
        self.pending_path = None;
        self.pending_open = None;
        self.replace_authorised = None;
    }

    /// Show the unsaved-changes dialog for `pending`, closing the menu.
    fn ask_unsaved(&mut self, pending: Pending) -> Task<Message> {
        self.menu_open = false;
        self.dialog = Some(Dialog::Unsaved(pending));
        Task::none()
    }

    /// Carry out an action that was waiting on the unsaved-changes dialog (or needed none).
    fn proceed(&mut self, pending: Pending) -> Task<Message> {
        match pending {
            Pending::Quit => self.quit(),
            Pending::New => {
                self.load(String::new());
                self.path = None;
                Task::none()
            }
            Pending::Open => {
                let request = self.start_request();
                Task::perform(open_dialog(), move |result| Message::Opened { request, result })
            }
            Pending::OpenRecent => match self.pending_path.take() {
                Some(path) => self.read(path),
                None => Task::none(),
            },
            Pending::Replace => match self.pending_open.take() {
                Some((path, text)) => {
                    self.replace_with(path, &text);
                    Task::none()
                }
                None => Task::none(),
            },
        }
    }

    /// Begin an Open request; any earlier outstanding one is superseded.
    fn start_request(&mut self) -> u64 {
        self.next_request += 1;
        self.open_request = Some(self.next_request);
        self.next_request
    }

    /// Start reading `path` as a new request.
    fn read(&mut self, path: PathBuf) -> Task<Message> {
        let request = self.start_request();
        Task::perform(read_file(path), move |result| Message::Opened { request, result })
    }

    /// Start writing the current text to `path`.
    fn write(&mut self, path: PathBuf) -> Task<Message> {
        self.saving = true;
        // Edits made while the write is in flight start a new undo step.
        self.history.end_group();
        let generation = self.generation;
        let text = Arc::new(self.content.text());
        let written = text.clone();
        Task::perform(write_file(path, text), move |result| Message::Saved { generation, text: written.clone(), result })
    }

    /// Replace the document with a loaded file.
    fn replace_with(&mut self, path: PathBuf, text: &str) {
        self.load(text.replace("\r\n", "\n"));
        self.notice = self.remember(&path);
        self.path = Some(path);
    }

    /// Put `path` at the front of the recent list and, when persisting, write the list.
    /// Returns the notice to show if the write failed; the menu is updated either way.
    fn remember(&mut self, path: &Path) -> Option<String> {
        recent::remember(&mut self.recent, path);
        if !self.persist {
            return None;
        }
        let store = self.recent_store.as_deref()?;
        recent::save_to(store, &self.recent).err()
    }

    /// Bytes of the current selection, which a paste replaces.
    fn selected_bytes(&self) -> usize {
        self.content.selection().map_or(0, |s| s.len())
    }

    /// Bytes an edit adds to the document, before what it replaces is subtracted.
    fn added_bytes(&self, edit: &Edit) -> usize {
        match edit {
            Edit::Insert(c) => c.len_utf8(),
            Edit::Paste(text) => text.len(),
            // A line without an ending yet gets the default one when the text is joined.
            Edit::Enter => match self.content.line_ending() {
                Some(ending) if ending != LineEnding::None => ending.as_str().len(),
                _ => LineEnding::default().as_str().len(),
            },
            // Not produced by this editor's key handling; counted generously should it be.
            Edit::Indent => 4 * (1 + self.content.selection().map_or(0, |s| s.matches('\n').count())),
            Edit::Unindent | Edit::Backspace | Edit::Delete => 0,
        }
    }

    /// Dirty means the text differs from what was last loaded or saved, so undoing back
    /// to the saved revision makes the document clean again.
    fn update_dirty(&mut self) {
        self.dirty = self.text != *self.saved_text;
    }

    /// Bind the compositor effects to the window (a short synchronous roundtrip).
    fn attach_frost(&mut self) -> Task<Message> {
        self.frost_attach_started = true;
        window::latest().and_then(|id| window::run(id, |w| frost::Frost::attach(w))).map(Message::FrostAttached)
    }

    /// The welcome dialog's update question: two buttons until answered, then what was chosen.
    /// The welcome: four short pages, so the first launch is not a wall of text.
    fn welcome(&self, f: &mut Focus) -> Element<'_, Message> {
        let paragraph = |s: &'static str| text(s).size(15.0).font(UI_FONT).width(Length::Fill);
        let title = |s: &'static str| text(s).size(20.0).font(UI_FONT);
        let page: Element<'_, Message> = match self.welcome_page {
            0 => column![
                iced::widget::image(about_icon(self.prefs.theme)).width(80.0).height(80.0),
                text("Welcome to Slowpage").size(24.0).font(UI_FONT),
                muted("A quiet place to write.".to_owned()),
                space().height(8),
                paragraph("The page is the whole window. There is no toolbar and no title bar, only what you write."),
                paragraph("Everything else is in the menu: the ☰ button in the top-left corner, or Ctrl+, from the keyboard."),
                paragraph("Press F1 at any time to see the keyboard shortcuts."),
            ]
            .spacing(10)
            .align_x(iced::Alignment::Center)
            .into(),
            1 => column![
                title("Sound and music"),
                paragraph("A soft typewriter sound as you type, and something to listen to: music loops, generated soundscapes (rain, crickets, a train, a breeze, a drone), or your own tracks."),
                space().height(4),
                setting("Typing sound", switch(self.prefs.typing_sound, Message::SetTypingSound, f)),
                setting("Sound", pick(&SoundSet::ALL, self.prefs.sound_set, Message::SetSoundSet, f)),
                setting("Music", pick(&self.music_options, self.prefs.music.clone(), Message::SetMusic, f)),
                space().height(4),
                muted(format!("Your own tracks (mp3, ogg, flac, wav) go in\n{}", self.music_dirs.user.display())),
                muted("Volumes are in Sound and music, in the menu.".to_owned()),
            ]
            .spacing(10)
            .into(),
            2 => column![title("Keyboard shortcuts"), shortcut_table(), muted("F1 shows this list at any time.".to_owned())]
                .spacing(12)
                .into(),
            _ => column![
                title("Before you start"),
                heading("UPDATES"),
                self.update_question(paragraph(UPDATE_QUESTION), f),
                space().height(4),
                divider(),
                {
                    let hide = |checked: bool| Message::SetShowWelcome(!checked);
                    let focused = f.add(Control::switch(!self.prefs.show_welcome, hide));
                    ring(
                        iced::widget::checkbox(!self.prefs.show_welcome)
                            .label("Don't show this welcome again")
                            .on_toggle(hide)
                            .size(16.0)
                            .text_size(14.0)
                            .font(UI_FONT),
                        focused,
                    )
                },
                muted("It can be opened again from About.".to_owned()),
            ]
            .spacing(10)
            .into(),
        };
        // Every page has the same height, so the buttons stay put while paging.
        container(page).height(WELCOME_HEIGHT).width(Length::Fill).into()
    }

    /// Page dots, Back, and Next (Start writing on the last page), which has the focus;
    /// Left and Right on it turn the pages.
    fn welcome_buttons(&self, f: &mut Focus) -> Element<'_, Message> {
        let page = self.welcome_page;
        let last = page + 1 == WELCOME_PAGES;
        let dots = row((0..WELCOME_PAGES).map(|i| {
            container(space().width(8).height(8))
                .style(move |theme: &Theme| {
                    let p = theme.palette();
                    let color = if i == page { p.text } else { mix(p.text, p.background, 0.8) };
                    container::Style { background: Some(Background::Color(color)), border: Border::default().rounded(4.0), ..container::Style::default() }
                })
                .into()
        }))
        .spacing(8);
        let back = (page > 0).then(|| Message::WelcomePage(page - 1));
        let next = if last { Message::CloseMenu } else { Message::WelcomePage(page + 1) };
        let mut buttons = row![dots, space().width(Length::Fill)].spacing(8).align_y(iced::Alignment::Center);
        if let Some(back) = back.clone() {
            buttons = buttons.push(dialog_button("Back", back, f));
        }
        let control = Control { left: back, right: (!last).then(|| next.clone()), ..Control::default_button(next.clone()) };
        let focused = f.add(control);
        buttons = buttons.push(ring(raised(if last { "Start writing" } else { "Next" }, next), focused));
        buttons.width(Length::Fill).into()
    }

    fn update_question<'a>(&self, question: iced::widget::Text<'a>, f: &mut Focus) -> Element<'a, Message> {
        match self.prefs.update_check {
            UpdateCheck::Ask => column![
                question,
                row![
                    dialog_button("Don't check", Message::SetUpdateCheck(UpdateCheck::Off), f),
                    dialog_button("Check once a day", Message::SetUpdateCheck(UpdateCheck::On), f),
                ]
                .spacing(8),
            ]
            .spacing(8)
            .into(),
            UpdateCheck::On => muted_text("Slowpage checks GitHub for a new version once a day. You can turn this off in About."),
            UpdateCheck::Off => muted_text("Slowpage does not check for updates. You can turn this on in About."),
        }
    }

    /// The About dialog's switch for update checks, with what the last check said.
    fn update_setting(&self, f: &mut Focus) -> Element<'_, Message> {
        let on = self.prefs.update_check == UpdateCheck::On;
        let set = |on| Message::SetUpdateCheck(if on { UpdateCheck::On } else { UpdateCheck::Off });
        let switch_focused = f.add(Control::switch(on, set));
        let status = match (&self.update_status, on) {
            (_, false) => "Not checking for updates.".to_owned(),
            (Some(status), true) => status.clone(),
            (None, true) if self.prefs.update_latest.is_empty() => "Not checked yet.".to_owned(),
            (None, true) => match &self.update_available {
                Some(r) => format!("Version {} is available.", r.label()),
                None => "You have the latest version.".to_owned(),
            },
        };
        // The status bar's notice needs a click; here the new version is a link the
        // keyboard reaches too.
        let get = match (&self.update_available, on) {
            (Some(r), true) => link_button(format!("Get version {}", r.label()), Message::OpenLink(r.url.clone()), f),
            _ => space().height(0).into(),
        };
        column![
            ring(
                toggler(on).label("Check for updates once a day").on_toggle(set).size(16.0).text_size(13.0).font(UI_FONT),
                switch_focused,
            ),
            muted_text(status),
            get,
        ]
        .spacing(4)
        .align_x(iced::Alignment::Center)
        .padding(Padding::new(0.0).top(8.0))
        .into()
    }

    /// Update checks run only when the user said yes, outside tests and debug captures. The
    /// Flatpak checks too: it is a bundle from the GitHub release, which `flatpak update`
    /// cannot update.
    fn update_checks_allowed(&self) -> bool {
        self.prefs.update_check == UpdateCheck::On && self.persist
    }

    /// Start an update check if checks are on and the last one is a day old.
    fn check_update_if_due(&mut self) -> Task<Message> {
        if !self.update_checks_allowed() {
            return Task::none();
        }
        match self.start_update_check(update::now_secs()) {
            Some(check) => Task::batch([self.save_prefs(), check]),
            None => Task::none(),
        }
    }

    /// The check itself, at most once a day: the attempt's time is recorded before it
    /// runs, so a failed check (offline, say) is not retried until a day has passed.
    fn start_update_check(&mut self, now: u64) -> Option<Task<Message>> {
        let due = now.saturating_sub(self.prefs.update_checked) >= update::INTERVAL_SECS;
        if self.update_checking || !due {
            return None;
        }
        self.update_checking = true;
        self.prefs.update_checked = now;
        Some(Task::perform(update::check(), Message::UpdateChecked))
    }

    /// The newest release the last check found, if it is newer than this build.
    fn known_update(&self) -> Option<update::Release> {
        if self.prefs.update_check != UpdateCheck::On {
            return None;
        }
        let version = update::parse_version(&self.prefs.update_latest)?;
        (version > update::current()).then(|| update::Release {
            version,
            url: format!("{REPOSITORY}/releases/tag/v{}", self.prefs.update_latest),
        })
    }

    /// The background pattern is drawn unless it is off or the frosted glass is on (the
    /// desktop showing through the page would compete with it).
    fn backdrop_shown(&self) -> bool {
        self.prefs.backdrop != Backdrop::Off && !self.prefs.frost
    }

    /// Move the background on by the time since the last tick, slowed by recent typing.
    fn advance_backdrop(&mut self, now: Instant) {
        let Some(last) = self.backdrop_tick.replace(now) else { return };
        let since_typed = self.last_typed.map(|t| now.saturating_duration_since(t).as_secs_f32());
        self.motion.advance(now.saturating_duration_since(last).as_secs_f32(), since_typed);
    }

    /// Push the current frost settings to the compositor, if attached.
    fn apply_frost(&self) {
        let Some(frost) = &self.frost else { return };
        let bg = self.prefs.theme.theme().palette().background;
        frost.apply(frost::Settings {
            enabled: self.prefs.frost,
            transparency: self.prefs.frost_transparency,
            thickness: self.prefs.frost_thickness,
            tint: [(bg.r * 255.0) as u8, (bg.g * 255.0) as u8, (bg.b * 255.0) as u8],
        });
    }

    /// Rescan the music folder for the picker.
    fn refresh_music_options(&mut self) {
        // Off, then the bundled tracks, then the generated soundscapes, then the user's own files.
        let (bundled, own): (Vec<Music>, Vec<Music>) =
            self.music_dirs.choices().into_iter().partition(|m| matches!(m, Music::Bundled(_)));
        self.music_options = vec![Music::Off];
        self.music_options.extend(bundled);
        self.music_options.extend(Music::BUILT_IN.iter().filter(|m| **m != Music::Off).cloned());
        self.music_options.extend(own);
    }

    /// Persist the preferences; a failure is reported in the status bar rather than fatal.
    fn save_prefs(&mut self) -> Task<Message> {
        if !self.persist {
            return Task::none();
        }
        if let Err(e) = self.prefs.save() {
            self.notice = Some(format!("Could not save preferences: {e}"));
        }
        Task::none()
    }

    /// Replace the document, resetting history and statistics.
    fn load(&mut self, text: String) {
        self.content = text_editor::Content::with_text(&text);
        self.stats = stats::compute(&text);
        self.saved_text = Arc::new(text.clone());
        self.text = text;
        self.history.clear();
        self.dirty = false;
        self.generation += 1;
        self.edits = 0;
        self.open_request = None;
        self.replace_authorised = None;
        self.pending_open = None;
        self.notice = None;
        self.preview_synced_line = None;
        self.refresh_preview();
        self.refresh_focus();
    }

    /// Rebuild the preview model from the text, but only while a preview is shown:
    /// in the editor-only view nothing is parsed.
    fn refresh_preview(&mut self) {
        self.preview = if self.prefs.view.shows_preview() {
            hushhour_core::preview::parse(&self.text)
        } else {
            hushhour_core::preview::Document::default()
        };
    }

    /// Keep the preview roughly level with the caret: when the caret moves to another
    /// line, scroll the preview to the same fraction of the document.
    fn sync_preview(&mut self) -> Task<Message> {
        if !self.prefs.view.shows_preview() {
            return Task::none();
        }
        let line = self.content.cursor().position.line;
        if self.preview_synced_line == Some(line) {
            return Task::none();
        }
        self.preview_synced_line = Some(line);
        let last = self.content.line_count().saturating_sub(1).max(1);
        let y = (line as f32 / last as f32).clamp(0.0, 1.0);
        iced::widget::operation::snap_to(
            iced::widget::Id::new(preview::SCROLL_ID),
            iced::widget::operation::RelativeOffset { x: None, y: Some(y) },
        )
    }

    /// Replace `remove_len` bytes at `offset` with `insert`, then place the cursor.
    /// Used to apply undo and redo steps through the editor's own actions.
    fn apply(&mut self, offset: usize, remove_len: usize, insert: &str, cursor: Position) {
        let start = iced_pos(position_at(&self.text, offset));
        // Collapse any selection first; a stale one would be replaced by the paste.
        self.content.perform(text_editor::Action::Move(Motion::Left));
        if remove_len > 0 {
            let end = iced_pos(position_at(&self.text, offset + remove_len));
            self.content.move_to(Cursor { position: start, selection: Some(end) });
            self.content.perform(text_editor::Action::Edit(Edit::Delete));
        } else {
            self.content.move_to(Cursor { position: start, selection: None });
        }
        if !insert.is_empty() {
            self.content
                .perform(text_editor::Action::Edit(Edit::Paste(Arc::new(insert.to_owned()))));
        }
        self.content.move_to(Cursor { position: cursor, selection: None });
        self.text = self.content.text();
        self.stats = stats::compute(&self.text);
        self.refresh_preview();
        self.edits += 1;
        self.update_dirty();
        self.refresh_focus();
    }

    /// Scripted end-to-end check of typing, selection replacement, undo and redo
    /// through the real editor. Run with `--selftest`.
    fn selftest(&mut self) -> Result<(), String> {
        use text_editor::Action;
        let step = |app: &mut Self, msg: Message, want: &str, label: &str| -> Result<(), String> {
            let _ = app.update(msg);
            let got = app.content.text();
            if got == want { Ok(()) } else { Err(format!("{label}: got {got:?}, want {want:?}")) }
        };
        let edit = |e: Edit| Message::Edit(Action::Edit(e));

        self.load("Hello world.\nSecond line.".to_owned());
        let _ = self.update(Message::CursorToEnd);
        for c in " More".chars() {
            let _ = self.update(edit(Edit::Insert(c)));
        }
        step(self, Message::Edit(Action::Move(Motion::End)), "Hello world.\nSecond line. More", "typed")?;
        step(self, edit(Edit::Enter), "Hello world.\nSecond line. More\n", "enter")?;
        for c in "New".chars() {
            let _ = self.update(edit(Edit::Insert(c)));
        }
        step(self, Message::Edit(Action::Move(Motion::End)), "Hello world.\nSecond line. More\nNew", "typed 2")?;

        step(self, Message::Undo, "Hello world.\nSecond line. More\n", "undo word")?;
        step(self, Message::Undo, "Hello world.\nSecond line. More", "undo enter")?;
        step(self, Message::Undo, "Hello world.\nSecond line.", "undo ' More'")?;
        step(self, Message::Undo, "Hello world.\nSecond line.", "undo at bottom is a no-op")?;
        step(self, Message::Redo, "Hello world.\nSecond line. More", "redo 1")?;
        step(self, Message::Redo, "Hello world.\nSecond line. More\n", "redo 2")?;
        step(self, Message::Redo, "Hello world.\nSecond line. More\nNew", "redo 3")?;
        let c = self.content.cursor().position;
        if (c.line, c.column) != (2, 3) {
            return Err(format!("cursor after redo: {:?}", (c.line, c.column)));
        }

        // Replace a selection, then undo it.
        self.content.move_to(Cursor { position: Position { line: 0, column: 6 }, selection: Some(Position { line: 0, column: 11 }) });
        self.refresh_focus();
        step(self, edit(Edit::Insert('X')), "Hello X.\nSecond line. More\nNew", "replace selection")?;
        step(self, Message::Undo, "Hello world.\nSecond line. More\nNew", "undo replace")?;
        step(self, Message::Redo, "Hello X.\nSecond line. More\nNew", "redo replace")?;

        // Backspace coalescing and multi-byte text.
        let _ = self.update(Message::CursorToEnd);
        for c in "è!".chars() {
            let _ = self.update(edit(Edit::Insert(c)));
        }
        step(self, Message::Edit(Action::Move(Motion::End)), "Hello X.\nSecond line. More\nNewè!", "unicode typed")?;
        step(self, edit(Edit::Backspace), "Hello X.\nSecond line. More\nNewè", "bs 1")?;
        step(self, edit(Edit::Backspace), "Hello X.\nSecond line. More\nNew", "bs 2")?;
        step(self, Message::Undo, "Hello X.\nSecond line. More\nNewè!", "undo both backspaces")?;

        // Quitting, New and Open with unsaved changes must ask instead of acting.
        for (msg, pending) in [(Message::Quit, Pending::Quit), (Message::New, Pending::New), (Message::Open, Pending::Open)] {
            self.dialog = None;
            let _ = self.update(msg);
            if self.dialog != Some(Dialog::Unsaved(pending)) {
                return Err(format!("{pending:?} with unsaved changes did not ask"));
            }
            if self.content.text().is_empty() {
                return Err("document was lost".to_owned());
            }
        }
        self.dialog = None;

        // "Don't save" then a cancelled chooser must leave the changes protected.
        let _ = self.update(Message::Discard(Pending::Open));
        let request = self.open_request.ok_or("Discard(Open) did not start a request")?;
        let _ = self.update(Message::Opened { request, result: Err(String::new()) });
        if !self.dirty || self.replace_authorised.is_some() {
            return Err("cancelled Open after Discard marked the document clean or kept its permission".to_owned());
        }
        // A stale save result (older generation) must be ignored.
        let stale = Message::Saved { generation: self.generation + 100, text: Arc::new(String::new()), result: Ok(PathBuf::from("/nonexistent")) };
        let _ = self.update(stale);
        if !self.dirty || self.path.is_some() {
            return Err("stale save result was applied".to_owned());
        }
        // A save of older text must not mark newer text clean.
        let older = Arc::new("older".to_owned());
        let _ = self.update(Message::Saved { generation: self.generation, text: older, result: Ok(PathBuf::from("/nonexistent/x.md")) });
        if !self.dirty {
            return Err("save of older text marked newer text clean".to_owned());
        }
        // A save of the current text makes it clean; undo past it makes it dirty again;
        // redo back to it makes it clean.
        let current = Arc::new(self.content.text());
        let _ = self.update(Message::Saved { generation: self.generation, text: current, result: Ok(PathBuf::from("/nonexistent/x.md")) });
        if self.dirty {
            return Err("save of current text left the document dirty".to_owned());
        }
        step(self, Message::Undo, "Hello X.\nSecond line. More\nNew", "undo past save")?;
        if !self.dirty {
            return Err("undo past the saved revision is not dirty".to_owned());
        }
        step(self, Message::Redo, "Hello X.\nSecond line. More\nNewè!", "redo to saved")?;
        if self.dirty {
            return Err("redo back to the saved revision is still dirty".to_owned());
        }
        // A file that finished loading while the document is dirty must ask, not replace.
        let _ = self.update(edit(Edit::Insert('!')));
        let request = self.start_request();
        let loaded = Message::Opened { request, result: Ok((PathBuf::from("/nonexistent/y.md"), Arc::new("other".to_owned()))) };
        let _ = self.update(loaded);
        if self.dialog != Some(Dialog::Unsaved(Pending::Replace)) || self.content.text() == "other" {
            return Err("late Open result replaced an edited document".to_owned());
        }
        self.dialog = None;
        self.pending_open = None;
        self.path = None;
        Ok(())
    }

    /// Points added to sizes for the current window width, so text fills more of a large screen.
    fn size_step(&self) -> f32 {
        SIZE_STEPS
            .iter()
            .filter(|(min_width, _)| self.window_width >= *min_width)
            .map(|(_, step)| *step)
            .last()
            .unwrap_or(0.0)
    }

    /// The size the column width and padding are derived from: depends on the window only.
    fn base_size(&self) -> f32 {
        BASE_SIZE + self.size_step()
    }

    /// The size text is drawn at: the preferred size plus the window step.
    fn body_size(&self) -> f32 {
        (self.prefs.size + self.size_step()).min(MAX_SIZE)
    }

    /// Recompute the paragraph and sentence under the cursor for the spotlight.
    fn refresh_focus(&mut self) {
        let cursor = self.content.cursor();
        let line = cursor.position.line;
        let col = cursor.position.column;

        if self.prefs.focus == FocusMode::Off {
            // Nothing is dimmed: skip the per-line scan.
            self.highlight = HlSettings {
                family: self.prefs.font.family(),
                focus: FocusMode::Off,
                paragraph: 0..0,
                cursor_line: line,
                sentence: 0..0,
            };
            return;
        }

        let blank: Vec<bool> = self.content.lines().map(|l| l.text.trim().is_empty()).collect();
        let mut start = line;
        while start > 0 && !blank[start - 1] {
            start -= 1;
        }
        let mut end = line + 1;
        while end < blank.len() && !blank[end] {
            end += 1;
        }

        let sentence = self
            .content
            .line(line)
            .map(|l| sentence_at(&l.text, col))
            .unwrap_or(0..0);

        self.highlight = HlSettings {
            family: self.prefs.font.family(),
            focus: self.prefs.focus,
            paragraph: start..end,
            cursor_line: line,
            sentence,
        };
    }

    /// The menu: a drop-down under the ☰ button with file actions, entries that open
    /// the settings dialogs, the writing and window sections, and About.
    fn menu(&self, f: &mut Focus) -> Element<'_, Message> {
        // Built in reading order: the keyboard's Tab order follows it.
        let file = column![
            heading("FILE"),
            action("New", "Ctrl+N", Message::New, f),
            action("Open…", "Ctrl+O", Message::Open, f),
            action("Save", "Ctrl+S", Message::Save, f),
            action("Save As…", "Ctrl+Shift+S", Message::SaveAs, f),
        ]
        .spacing(4);
        let mut recent_items = column![].spacing(4);
        if !self.recent.is_empty() {
            recent_items = recent_items.push(divider()).push(heading("RECENT"));
            for path in &self.recent {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                recent_items =
                    recent_items.push(action(name, recent::folder_label(path), Message::OpenRecent(path.clone()), f));
            }
        }
        let card = column![
            file,
            recent_items,
            divider(),
            heading("SETTINGS"),
            action("Appearance…", "", Message::OpenDialog(Dialog::Appearance), f),
            action("Sound and music…", "", Message::OpenDialog(Dialog::Sound), f),
            divider(),
            heading("WRITING"),
            setting("Spotlight", pick(&FocusMode::ALL, self.prefs.focus, Message::SetFocus, f)),
            setting("Anchor", switch(self.prefs.typewriter, Message::SetTypewriter, f)),
            setting("View", pick(&ViewMode::ALL, self.prefs.view, Message::SetView, f)),
            divider(),
            heading("WINDOW"),
            action("Fullscreen", "F11", Message::ToggleFullscreen, f),
            action("Toggle decorations", "Ctrl+Shift+D", Message::ToggleDecorations, f),
            action("Quit", "Ctrl+Q", Message::Quit, f),
            divider(),
            action("Keyboard shortcuts", "F1", Message::OpenDialog(Dialog::Shortcuts), f),
            action("About Slowpage…", "", Message::OpenDialog(Dialog::About), f),
        ]
        .spacing(4)
        .width(300.0);

        // Scroll when the card is taller than the window, so nothing is clipped.
        let card = container(scrollable(container(card).padding(Padding::new(0.0).right(8.0))))
            .max_height((self.window_height - DRAG_STRIP - 24.0).max(200.0))
            .padding(Padding::new(16.0).right(8.0))
            .style(card_style);

        // The card hangs below the ☰ button; the backdrop swallows clicks so they
        // close the menu instead of reaching the editor.
        let anchored = container(opaque(card))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(Padding::new(0.0).top(DRAG_STRIP + 2.0).left(8.0));
        opaque(mouse_area(anchored).on_press(Message::CloseMenu))
    }

    /// A settings or about dialog, centred over the editor.
    fn dialog(&self, dialog: Dialog, f: &mut Focus) -> Element<'_, Message> {
        let size = self.prefs.size;
        let line_height = self.prefs.line_height;
        let volume = self.prefs.sound_volume;
        let music_volume = self.prefs.music_volume;
        let transparency = self.prefs.frost_transparency;
        let thickness = self.prefs.frost_thickness;

        let paragraph = |s: &'static str| text(s).size(14.0).font(UI_FONT).width(Length::Fill);
        let (title, body): (&str, Element<'_, Message>) = match dialog {
            Dialog::Welcome => ("", self.welcome(f)),
            Dialog::Shortcuts => ("Keyboard shortcuts", shortcut_table()),
            Dialog::Appearance => (
                "Appearance",
                column![
                    setting("Theme", pick(&ThemeKind::ALL, self.prefs.theme, Message::SetTheme, f)),
                    setting("Font", pick(&FontKind::ALL, self.prefs.font, Message::SetFont, f)),
                    setting("Size", slider_row(MIN_SIZE..=MAX_SIZE, size, 1.0, Message::SetSize, format!("{size:.0} pt"), f)),
                    setting(
                        "Line height",
                        slider_row(
                            MIN_LINE_HEIGHT..=MAX_LINE_HEIGHT,
                            line_height,
                            0.05,
                            Message::SetLineHeight,
                            format!("{line_height:.2}"),
                            f,
                        ),
                    ),
                    setting("Background", pick(&Backdrop::ALL, self.prefs.backdrop, Message::SetBackdrop, f)),
                    muted(if self.prefs.frost && self.prefs.backdrop != Backdrop::Off {
                        "The background pattern rests while the frosted glass is on.".to_owned()
                    } else {
                        "A slow, faint pattern behind the page. It comes to a stop while you type.".to_owned()
                    }),
                    divider(),
                    heading("FROSTED GLASS"),
                    setting("Frosted glass", switch(self.prefs.frost, Message::SetFrost, f)),
                    setting(
                        "Transparency",
                        slider_row(
                            0.0..=MAX_TRANSPARENCY,
                            transparency,
                            0.05,
                            Message::SetFrostTransparency,
                            format!("{:.0}%", transparency * 100.0),
                            f,
                        ),
                    ),
                    setting(
                        "Thickness",
                        slider_row(0.0..=1.0, thickness, 0.05, Message::SetFrostThickness, format!("{:.0}%", thickness * 100.0), f),
                    ),
                    muted(match self.frost.as_ref().map(frost::Frost::blur_supported) {
                        Some(true) => "The desktop behind the window is blurred by the compositor.".to_owned(),
                        Some(false) => "This desktop cannot blur behind windows (KDE Plasma can), so only the transparency applies.".to_owned(),
                        None if self.prefs.frost => "Checking what this desktop supports…".to_owned(),
                        None => "Blur behind the window depends on the desktop: KDE Plasma can, COSMIC and GNOME apply the transparency only.".to_owned(),
                    }),
                ]
                .spacing(8)
                .into(),
            ),
            Dialog::Sound => (
                "Sound and music",
                column![
                    heading("TYPING SOUND"),
                    setting("Enabled", switch(self.prefs.typing_sound, Message::SetTypingSound, f)),
                    setting("Sound", pick(&SoundSet::ALL, self.prefs.sound_set, Message::SetSoundSet, f)),
                    setting(
                        "Volume",
                        slider_row(0.0..=1.0, volume, 0.05, Message::SetSoundVolume, format!("{:.0}%", volume * 100.0), f),
                    ),
                    divider(),
                    heading("MUSIC"),
                    setting("Music", pick(&self.music_options, self.prefs.music.clone(), Message::SetMusic, f)),
                    setting(
                        "Volume",
                        slider_row(
                            0.0..=1.0,
                            music_volume,
                            0.05,
                            Message::SetMusicVolume,
                            format!("{:.0}%", music_volume * 100.0),
                            f,
                        ),
                    ),
                    muted(format!("Add your own tracks (mp3, ogg, flac, wav) in\n{}", self.music_dirs.user.display())),
                ]
                .spacing(8)
                .into(),
            ),
            Dialog::Unsaved(_) => (
                "Unsaved changes",
                column![
                    text(match self.path.as_ref().and_then(|p| p.file_name()) {
                        Some(name) => format!("Save the changes to {}?", name.to_string_lossy()),
                        None => "This document has not been saved yet. Save it?".to_owned(),
                    })
                    .size(14.0)
                    .font(UI_FONT)
                    .width(Length::Fill)
                ]
                .into(),
            ),
            Dialog::Credits => (
                "Credits and licences",
                column![
                    paragraph("Slowpage is released under the MIT License."),
                    paragraph("Fonts: IBM Plex Mono and IBM Plex Sans (IBM), Literata (TypeTogether for Google Fonts) and Lato (Łukasz Dziedzic), all under the SIL Open Font License 1.1."),
                    paragraph("Typing sounds: cut from Keyboard Soundpack #1 by unicaegames (OpenGameArt), CC0 1.0."),
                    paragraph("Music loops generated with Google Lyria 3 (AI, SynthID watermark). Dedicated to the public domain under CC0, to the extent any rights exist. Soundscapes are synthesised in code."),
                    paragraph("Built with iced (MIT); the text editor widget is iced's, extended. Full licence texts ship with the app."),
                ]
                .spacing(10)
                .into(),
            ),
            Dialog::Updates => (
                "Check for updates?",
                column![
                    paragraph(UPDATE_QUESTION),
                    muted("You can change this later in About.".to_owned()),
                ]
                .spacing(10)
                .into(),
            ),
            Dialog::About => (
                "",
                column![
                    iced::widget::image(about_icon(self.prefs.theme))
                    .width(96.0)
                    .height(96.0),
                    text(APP_NAME).size(20.0).font(UI_FONT),
                    muted(format!("Version {} · build {BUILD}", env!("CARGO_PKG_VERSION"))),
                    muted("© 2026 Grunt".to_owned()),
                    link_button(REPOSITORY.trim_start_matches("https://"), Message::OpenRepository, f),
                    row![
                        link_button("Welcome", Message::OpenDialog(Dialog::Welcome), f),
                        link_button("Credits and licences", Message::OpenDialog(Dialog::Credits), f),
                        link_button("Licence folder", Message::OpenLicences, f),
                    ]
                    .spacing(2),
                    self.update_setting(f),
                ]
                .spacing(6)
                .align_x(iced::Alignment::Center)
                .width(Length::Fill)
                .into(),
            ),
        };

        let width = match dialog {
            Dialog::About => 300.0,
            Dialog::Unsaved(_) => 360.0,
            Dialog::Welcome => 520.0,
            Dialog::Shortcuts => 600.0,
            Dialog::Credits => 440.0,
            Dialog::Updates => 400.0,
            _ => 380.0,
        };
        let mut card = column![].spacing(14).width(width);
        if !title.is_empty() {
            card = card.push(text(title).size(17.0).font(UI_FONT));
        }
        // Each dialog's buttons; the default one has the focus when it opens, so Enter does
        // what the dialog is for.
        let buttons: Element<'_, Message> = if let Dialog::Unsaved(pending) = dialog {
            row![
                dialog_button("Don't save (D)", Message::Discard(pending), f),
                space().width(Length::Fill),
                dialog_button("Cancel (Esc)", Message::CloseMenu, f),
                default_button("Save (Enter)", Message::SaveThen(pending), f),
            ]
            .spacing(8)
            .width(Length::Fill)
            .into()
        } else if dialog == Dialog::Updates {
            row![
                space().width(Length::Fill),
                default_button("Don't check (Esc)", Message::SetUpdateCheck(UpdateCheck::Off), f),
                dialog_button("Check once a day", Message::SetUpdateCheck(UpdateCheck::On), f),
            ]
            .spacing(8)
            .width(Length::Fill)
            .into()
        } else if dialog == Dialog::Welcome {
            self.welcome_buttons(f)
        } else {
            row![space().width(Length::Fill), default_button("Done", Message::CloseMenu, f)].width(Length::Fill).into()
        };
        let card = card.push(body).push(buttons);
        let card = container(card).padding(20).style(card_style);
        // Clicking the backdrop closes the dialog, like the menu.
        opaque(mouse_area(center(opaque(card))).on_press(Message::CloseMenu))
    }

    fn subscription(&self) -> Subscription<Message> {
        let keys = keyboard::listen().filter_map(|event| match event {
            keyboard::Event::KeyPressed { key, modifiers, .. } => Some(Message::KeyPressed(key, modifiers)),
            _ => None,
        });
        let resizes = window::events().filter_map(|(_, event)| match event {
            window::Event::Resized(size) => Some(Message::WindowResized(size)),
            window::Event::Focused => Some(Message::WindowFocused(true)),
            window::Event::Unfocused => Some(Message::WindowFocused(false)),
            _ => None,
        });
        // The window's close button goes through the unsaved-changes guard too.
        let closes = window::close_requests().map(|_| Message::Quit);
        // The background ticks at 15 frames a second, slower once typing has stopped it.
        let backdrop = if self.backdrop_shown() && self.focused && !self.capturing {
            let interval = if self.motion.is_resting() { backdrop::RESTING_INTERVAL_MS } else { backdrop::FRAME_INTERVAL_MS };
            iced::time::every(Duration::from_millis(interval)).map(Message::BackdropTick)
        } else {
            Subscription::none()
        };
        // An hourly look at whether the daily update check is due.
        let updates = if self.update_checks_allowed() {
            iced::time::every(Duration::from_secs(60 * 60)).map(|_| Message::UpdateDue)
        } else {
            Subscription::none()
        };
        Subscription::batch([keys, resizes, closes, backdrop, updates])
    }

    fn view(&self) -> Element<'_, Message> {
        let font = self.prefs.font.font();
        let menu_open = self.menu_open || self.dialog.is_some();
        let size = self.body_size();
        let base = self.base_size();
        let side_padding = base * SIDE_PADDING_EM;
        let measure = base * self.prefs.font.char_em() * MEASURE_CH;

        let editor = TextEditor::new(&self.content)
            .placeholder("Start writing…")
            .typewriter(self.prefs.typewriter)
            .font(font)
            .size(size)
            .line_height(LineHeight::Relative(self.prefs.line_height))
            .padding(Padding::new(64.0).top(64.0 - DRAG_STRIP).left(side_padding).right(side_padding))
            .wrapping(Wrapping::Word)
            .height(Length::Fill)
            .highlight_with::<MarkdownHighlighter>(self.highlight.clone(), highlight::to_format)
            .key_binding(move |press| {
                use text_editor::Binding;
                if menu_open {
                    // Keys go to the menu or dialog, through the global listener (`overlay_key`).
                    return None;
                }
                if let Some(m) = shortcut(&press.key, press.modifiers) {
                    return Some(Binding::Custom(m));
                }
                Binding::from_key_press(press)
            })
            .on_action(Message::Edit)
            .style(|theme: &Theme, _status| {
                let p = theme.palette();
                text_editor::Style {
                    // The page container paints the (possibly translucent) background.
                    background: Background::Color(Color::TRANSPARENT),
                    border: Border::default(),
                    // Reads at 4.5:1 even over the strongest background pattern.
                    placeholder: mix(p.text, p.background, backdrop::MAX_SECONDARY_FADE),
                    value: p.text,
                    selection: Color { a: 0.35, ..p.primary },
                }
            });

        // The column is capped at the measure; the outer container centres it, so the
        // margins stay equal and grow together as the window widens.
        let column = container(editor)
            .width(Length::Fill)
            .max_width(measure + 2.0 * side_padding)
            .height(Length::Fill);
        let editor_page = container(column).center_x(Length::Fill).height(Length::Fill);
        let preview_page = || {
            preview::view(
                &self.preview,
                preview::Look::new(&self.prefs.theme.theme(), self.prefs.font.family(), size, self.prefs.line_height),
                Padding::new(64.0).top(64.0 - DRAG_STRIP).left(side_padding).right(side_padding),
                measure + 2.0 * side_padding,
            )
        };
        let page: Element<'_, Message> = match self.prefs.view {
            ViewMode::Editor => editor_page.into(),
            ViewMode::Preview => preview_page(),
            ViewMode::Split => {
                let divider = rule::vertical(1).style(|theme: &Theme| {
                    let p = theme.palette();
                    rule::Style {
                        color: mix(p.text, p.background, 0.88),
                        radius: 0.0.into(),
                        fill_mode: rule::FillMode::Padded(24),
                        snap: true,
                    }
                });
                row![
                    container(editor_page).width(Length::FillPortion(1)),
                    divider,
                    container(preview_page()).width(Length::FillPortion(1)),
                ]
                .height(Length::Fill)
                .into()
            }
        };

        // The background pattern sits behind the page only: the top strip and the status
        // bar keep the plain page colour, so their small text keeps its contrast.
        let page: Element<'_, Message> = match self.prefs.backdrop.pattern() {
            Some(pattern) if self.backdrop_shown() => {
                let palette = self.prefs.theme.theme().palette();
                let backdrop = iced::widget::shader(backdrop::Program {
                    pattern,
                    background: palette.background,
                    text: palette.text,
                    time: self.motion.clock,
                })
                .width(Length::Fill)
                .height(Length::Fill);
                stack![backdrop, page].width(Length::Fill).height(Length::Fill).into()
            }
            _ => page,
        };

        // Without window decorations this strip is the handle for moving the
        // window; double-click maximises, like a title bar would.
        let window_button = |label: &'static str, msg: Message| {
            button(text(label).size(14.0).center().width(Length::Fill).height(Length::Fill))
                .width(DRAG_STRIP + 8.0)
                .height(DRAG_STRIP)
                .padding(0)
                .on_press(msg)
                .style(|theme: &Theme, status| {
                    let p = theme.palette();
                    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                    button::Style {
                        background: hovered.then(|| iced::Background::Color(mix(p.text, p.background, 0.85))),
                        text_color: mix(p.text, p.background, if hovered { 0.0 } else { 0.45 }),
                        border: Border::default().rounded(4.0),
                        ..button::Style::default()
                    }
                })
        };
        // Window controls appear only while the pointer is in the top strip.
        let controls: Element<'_, Message> = if self.top_strip_hovered {
            row![
                window_button("–", Message::Minimize),
                window_button("□", Message::ToggleMaximize),
                window_button("×", Message::Quit),
            ]
            .spacing(2)
            .padding(Padding::new(0.0).right(8.0))
            .into()
        } else {
            space().width(0).into()
        };
        let drag_handle = mouse_area(space().width(Length::Fill).height(DRAG_STRIP))
            .on_press(Message::DragWindow)
            .on_double_click(Message::ToggleMaximize)
            .interaction(iced::mouse::Interaction::Grab);
        // The menu button is always visible and drawn as three bars, darker than the window
        // controls, so the menu is easy to find (the ☰ glyph renders too small to see).
        let bar = || {
            container(space().width(16).height(2)).style(|theme: &Theme| {
                let p = theme.palette();
                container::Style {
                    background: Some(Background::Color(mix(p.text, p.background, 0.25))),
                    border: Border::default().rounded(1.0),
                    ..container::Style::default()
                }
            })
        };
        let menu_button = button(center(column![bar(), bar(), bar()].spacing(4)))
            .width(DRAG_STRIP + 8.0)
            .height(DRAG_STRIP)
            .padding(0)
            .on_press(Message::ToggleMenu)
            .style(|theme: &Theme, status| {
                let p = theme.palette();
                let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: hovered.then(|| iced::Background::Color(mix(p.text, p.background, 0.85))),
                    border: Border::default().rounded(4.0),
                    ..button::Style::default()
                }
            });
        let menu_button = container(menu_button).padding(Padding::new(0.0).left(8.0));
        let drag_strip = mouse_area(row![menu_button, drag_handle, controls].height(DRAG_STRIP))
            .on_enter(Message::TopStripHovered(true))
            .on_exit(Message::TopStripHovered(false));

        let muted = |s: String| {
            text(s).size(13.0).style(|theme: &Theme| {
                let p = theme.palette();
                text::Style { color: Some(mix(p.text, p.background, STATUS_FADE)) }
            })
        };
        // Status bar items that act as flat buttons: muted text, highlighted on hover.
        let item = |label: String, active: bool, msg: Message| {
            button(text(label).size(13.0))
                .padding(Padding::new(2.0).left(6.0).right(6.0))
                .on_press(msg)
                .style(move |theme: &Theme, status| {
                    let p = theme.palette();
                    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                    let color = if hovered || active {
                        p.text
                    } else {
                        mix(p.text, p.background, STATUS_FADE)
                    };
                    button::Style {
                        background: hovered.then(|| iced::Background::Color(mix(p.text, p.background, 0.9))),
                        text_color: color,
                        border: Border::default().rounded(4.0),
                        ..button::Style::default()
                    }
                })
        };

        let status = row![
            muted(format!("{} words", self.stats.words)),
            muted("·".into()),
            muted(format!("{} characters", self.stats.characters)),
            muted("·".into()),
            muted(self.stats.reading_time()),
            space().width(Length::Fill),
            muted(self.notice.clone().unwrap_or_default()),
            space().width(16),
            match &self.update_available {
                Some(r) => Element::from(item(format!("Slowpage {} is available", r.label()), true, Message::OpenLink(r.url.clone()))),
                None => space().width(0).into(),
            },
            item(
                format!("Spotlight: {}", self.prefs.focus.label()),
                self.prefs.focus != FocusMode::Off,
                Message::CycleFocus,
            ),
            item(
                format!("Anchor: {}", if self.prefs.typewriter { "On" } else { "Off" }),
                self.prefs.typewriter,
                Message::ToggleTypewriter,
            ),
            item(self.prefs.view.label().to_owned(), self.prefs.view != ViewMode::Editor, Message::CycleView),
            item(self.prefs.font.label().to_owned(), false, Message::CycleFont),
            item(self.prefs.theme.label().to_owned(), false, Message::CycleTheme),
        ]
        .spacing(4)
        .align_y(iced::Alignment::Center)
        .padding(Padding::new(4.0).left(16.0).right(12.0));

        let status = mouse_area(status).on_press(Message::DragWindow);
        let layout_column = column![drag_strip, page, status].height(Length::Fill);

        // Invisible resize handles along the edges and corners of the window.
        let handles = {
            use iced::mouse::Interaction as I;
            use window::Direction as D;
            let h = |w: Length, hgt: Length, dir: D, cursor: I| {
                mouse_area(space().width(w).height(hgt))
                    .on_press(Message::ResizeWindow(dir))
                    .interaction(cursor)
            };
            let (edge, fill) = (Length::Fixed(EDGE), Length::Fill);
            column![
                row![
                    h(edge, edge, D::NorthWest, I::ResizingDiagonallyDown),
                    h(fill, edge, D::North, I::ResizingVertically),
                    h(edge, edge, D::NorthEast, I::ResizingDiagonallyUp),
                ],
                row![
                    h(edge, fill, D::West, I::ResizingHorizontally),
                    space().width(fill).height(fill),
                    h(edge, fill, D::East, I::ResizingHorizontally),
                ]
                .height(fill),
                row![
                    h(edge, edge, D::SouthWest, I::ResizingDiagonallyUp),
                    h(fill, edge, D::South, I::ResizingVertically),
                    h(edge, edge, D::SouthEast, I::ResizingDiagonallyDown),
                ],
            ]
            .width(fill)
            .height(fill)
        };
        let mut layout = stack![layout_column, handles].width(Length::Fill).height(Length::Fill);
        if self.menu_open {
            let mut f = self.focus_for(Overlay::Menu);
            layout = layout.push(self.menu(&mut f));
        }
        if let Some(dialog) = self.dialog {
            let mut f = self.focus_for(Overlay::Dialog(dialog));
            layout = layout.push(self.dialog(dialog, &mut f));
        }

        // The window itself is transparent; this container paints the rounded page,
        // translucent when the frosted glass is on.
        let radius = if self.maximized || self.fullscreen { 0.0 } else { CORNER_RADIUS };
        let page_alpha = if self.prefs.frost { 1.0 - self.prefs.frost_transparency } else { 1.0 };
        let page = container(layout).width(Length::Fill).height(Length::Fill).style(move |theme: &Theme| {
            container::Style {
                background: Some(Background::Color(Color { a: page_alpha, ..theme.palette().background })),
                border: Border::default().rounded(radius),
                ..container::Style::default()
            }
        });
        pointer::HideWhileTyping::new(page, self.pointer_hidden, Message::ShowPointer).into()
    }
}

/// Where the licence texts are installed: `../share/licenses/slowpage` next to the
/// executable (AppImage and Flatpak layouts), else the source tree.
fn licences_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let candidates = [
        exe.parent()?.join("../share/licenses/slowpage"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")),
    ];
    candidates.into_iter().find(|p| p.is_dir())
}

/// Dimmed secondary text.
fn muted<'a>(s: String) -> iced::widget::Text<'a> {
    text(s).size(13.0).font(UI_FONT).style(|theme: &Theme| {
        let p = theme.palette();
        text::Style { color: Some(mix(p.text, p.background, 0.32)) }
    })
}

/// Small caps-style section heading.
/// The dialog shown at launch: the welcome until dismissed for good, else the one-off
/// update question while it is unanswered.
fn first_dialog(prefs: &Preferences) -> Option<Dialog> {
    if prefs.show_welcome {
        Some(Dialog::Welcome)
    } else if prefs.update_check == UpdateCheck::Ask {
        Some(Dialog::Updates)
    } else {
        None
    }
}

/// Height of every welcome page.
const WELCOME_HEIGHT: f32 = 400.0;

/// The shortcut list in two columns: writing, file and window on the left, look and the
/// menu on the right.
fn shortcut_table<'a>() -> Element<'a, Message> {
    let group = |(name, keys): (&'static str, &'static [(&'static str, &'static str)])| {
        let mut col = column![heading(name)].spacing(5);
        for (key, what) in keys {
            col = col.push(
                row![
                    container(keycap(key)).width(112.0),
                    text(*what).size(13.0).font(UI_FONT).width(Length::Fill),
                ]
                .align_y(iced::Alignment::Center),
            );
        }
        col
    };
    let [writing, file, look, window, menu] = SHORTCUTS;
    row![
        column![group(writing), group(file), group(window)].spacing(14).width(Length::Fill),
        column![group(look), group(menu)].spacing(14).width(Length::Fill),
    ]
    .spacing(20)
    .into()
}

/// A key combination drawn as a small key.
fn keycap<'a>(keys: &'static str) -> Element<'a, Message> {
    container(text(keys).size(12.0).font(UI_FONT))
        .padding(Padding::new(2.0).left(6.0).right(6.0))
        .style(|theme: &Theme| {
            let p = theme.palette();
            container::Style {
                background: Some(Background::Color(mix(p.text, p.background, 0.91))),
                border: Border::default().rounded(4.0).width(1.0).color(mix(p.text, p.background, 0.8)),
                ..container::Style::default()
            }
        })
        .into()
}

/// Small secondary text in a dialog.
fn muted_text<'a>(s: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    text(s)
        .size(13.0)
        .font(UI_FONT)
        .style(|theme: &Theme| {
            let p = theme.palette();
            text::Style { color: Some(mix(p.text, p.background, 0.32)) }
        })
        .into()
}

fn heading<'a>(s: &'static str) -> iced::widget::Text<'a> {
    text(s).size(12.0).font(UI_FONT).style(|theme: &Theme| {
        let p = theme.palette();
        text::Style { color: Some(mix(p.text, p.background, 0.42)) }
    })
}

/// A full-width flat menu entry with an optional shortcut hint on the right.
fn action<'a>(label: impl Into<String>, hint: impl Into<String>, msg: Message, f: &mut Focus) -> Element<'a, Message> {
    let focused = f.add(Control::button(msg.clone()));
    let entry = button(
        row![text(label.into()).size(14.0).font(UI_FONT), space().width(Length::Fill), muted(hint.into())]
            .align_y(iced::Alignment::Center),
    )
    .width(Length::Fill)
    .padding(Padding::new(5.0).left(8.0).right(8.0))
    .on_press(msg)
    .style(|theme: &Theme, status| {
        let p = theme.palette();
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: hovered.then(|| Background::Color(mix(p.text, p.background, 0.9))),
            text_color: p.text,
            border: Border::default().rounded(4.0),
            ..button::Style::default()
        }
    });
    ring(entry, focused).width(Length::Fill).into()
}

fn divider<'a>() -> Element<'a, Message> {
    rule::horizontal(1)
        .style(|theme: &Theme| {
            let p = theme.palette();
            rule::Style {
                color: mix(p.text, p.background, 0.85),
                radius: 0.0.into(),
                fill_mode: rule::FillMode::Full,
                snap: false,
            }
        })
        .into()
}

/// The raised card used by the menu and the dialogs.
fn card_style(theme: &Theme) -> container::Style {
    let p = theme.palette();
    container::Style {
        background: Some(Background::Color(p.background)),
        border: Border::default().rounded(10.0).width(1.0).color(mix(p.text, p.background, 0.8)),
        shadow: Shadow {
            color: Color { a: 0.25, ..Color::BLACK },
            offset: Vector::new(0.0, 6.0),
            blur_radius: 24.0,
        },
        ..container::Style::default()
    }
}

/// A slider with its current value shown on the right; saved when released.
fn slider_row<'a>(
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    step: f32,
    set: fn(f32) -> Message,
    label: String,
    f: &mut Focus,
) -> Element<'a, Message> {
    let focused = f.add(Control::slider(value, *range.start(), *range.end(), step, set));
    let control = slider(range, value, set).step(step).on_release(Message::SavePrefs);
    row![ring(control, focused), muted(label).width(44.0)].spacing(8).align_y(iced::Alignment::Center).into()
}

/// An on/off switch.
fn switch<'a>(on: bool, set: fn(bool) -> Message, f: &mut Focus) -> Element<'a, Message> {
    let focused = f.add(Control::switch(on, set));
    ring(toggler(on).on_toggle(set).size(18.0), focused).into()
}

/// Text that behaves like a hyperlink.
fn link_button<'a>(label: impl Into<String>, msg: Message, f: &mut Focus) -> Element<'a, Message> {
    let focused = f.add(Control::button(msg.clone()));
    let link = button(text(label.into()).size(13.0).font(UI_FONT))
        .padding(Padding::new(2.0).left(4.0).right(4.0))
        .on_press(msg)
        .style(|theme: &Theme, status| {
            let p = theme.palette();
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: None,
                // Underline-free links: the readable link colour, the text colour on hover.
                text_color: if hovered { p.text } else { palette::link(&p) },
                border: Border::default(),
                ..button::Style::default()
            }
        });
    ring(link, focused).into()
}

/// A raised button for dialogs.
fn dialog_button<'a>(label: &'static str, msg: Message, f: &mut Focus) -> Element<'a, Message> {
    raised_button(label, msg, false, f)
}

/// The dialog's default button: it has the focus when the dialog opens.
fn default_button<'a>(label: &'static str, msg: Message, f: &mut Focus) -> Element<'a, Message> {
    raised_button(label, msg, true, f)
}

fn raised_button<'a>(label: &'static str, msg: Message, default: bool, f: &mut Focus) -> Element<'a, Message> {
    let focused = f.add(if default { Control::default_button(msg.clone()) } else { Control::button(msg.clone()) });
    ring(raised(label, msg), focused).into()
}

/// The look of a dialog button.
fn raised<'a>(label: &'static str, msg: Message) -> button::Button<'a, Message> {
    button(text(label).size(14.0).font(UI_FONT))
        .padding(Padding::new(5.0).left(14.0).right(14.0))
        .on_press(msg)
        .style(|theme: &Theme, status| {
            let p = theme.palette();
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(Background::Color(mix(p.text, p.background, if hovered { 0.8 } else { 0.88 }))),
                text_color: p.text,
                border: Border::default().rounded(6.0),
                ..button::Style::default()
            }
        })
}

/// A labelled preference row in the menu.
fn setting<'a>(label: &'static str, control: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    row![text(label).size(14.0).font(UI_FONT).width(110.0), control.into()]
        .align_y(iced::Alignment::Center)
        .spacing(8)
        .padding(Padding::new(0.0).left(8.0).right(8.0))
        .into()
}

/// A drop-down for one of the enum preferences, sized to match the menu text.
fn pick<'a, T>(options: &'a [T], selected: T, on_select: impl Fn(T) -> Message + 'a, f: &mut Focus) -> Element<'a, Message>
where
    T: ToString + PartialEq + Clone + 'a,
{
    let focused = f.add(Control::choice(options, &selected, &on_select));
    let list = pick_list(options, Some(selected), on_select).text_size(14.0).font(UI_FONT).width(Length::Fill);
    ring(list, focused).width(Length::Fill).into()
}

/// Keyboard shortcuts, shared by the editor key binding and the global listener.
fn shortcut(key: &Key, modifiers: Modifiers) -> Option<Message> {
    match key {
        Key::Named(Named::F11) => return Some(Message::ToggleFullscreen),
        Key::Named(Named::F1) => return Some(Message::ToggleShortcuts),
        _ => {}
    }
    if !modifiers.command() {
        return None;
    }
    let shift = modifiers.shift();
    match key.as_ref() {
        Key::Character(",") => Some(Message::ToggleMenu),
        Key::Character("/") | Key::Character("?") => Some(Message::ToggleShortcuts),
        Key::Character("s") if shift => Some(Message::SaveAs),
        Key::Character("s") => Some(Message::Save),
        Key::Character("S") => Some(Message::SaveAs),
        Key::Character("o") => Some(Message::Open),
        Key::Character("n") => Some(Message::New),
        Key::Character("d") if shift => Some(Message::ToggleDecorations),
        Key::Character("D") => Some(Message::ToggleDecorations),
        Key::Character("d") => Some(Message::CycleFocus),
        Key::Character("q") | Key::Character("w") => Some(Message::Quit),
        Key::Character("t") if shift => Some(Message::CycleTheme),
        Key::Character("T") => Some(Message::CycleTheme),
        Key::Character("t") => Some(Message::ToggleTypewriter),
        Key::Character("p") if shift => Some(Message::CycleView),
        Key::Character("P") => Some(Message::CycleView),
        Key::Character("f") if shift => Some(Message::CycleFont),
        Key::Character("F") => Some(Message::CycleFont),
        Key::Character("=") | Key::Character("+") => Some(Message::ZoomIn),
        Key::Character("-") => Some(Message::ZoomOut),
        Key::Character("z") if shift => Some(Message::Redo),
        Key::Character("Z") => Some(Message::Redo),
        Key::Character("z") => Some(Message::Undo),
        Key::Character("y") => Some(Message::Redo),
        _ => None,
    }
}

/// Documents larger than this are refused rather than loaded into the editor.
const MAX_DOCUMENT_BYTES: u64 = 20 * 1024 * 1024;

/// Resolves after `delay`, off the UI thread. Debug use only (screenshots).
fn after(delay: std::time::Duration) -> Task<()> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        let _ = tx.send(());
    });
    Task::future(async move {
        let _ = rx.await;
    })
}

/// `--size=WxH` in logical pixels, for screenshots; read before the window is created.
fn requested_size() -> Option<(f32, f32)> {
    std::env::args().find_map(|a| {
        let (w, h) = a.strip_prefix("--size=")?.split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    })
}

/// The shared history keeps its own caret type; the editor uses iced's. Same fields.
fn core_pos(p: Position) -> history::Position {
    history::Position { line: p.line, column: p.column }
}

fn iced_pos(p: history::Position) -> Position {
    Position { line: p.line, column: p.column }
}

/// Whether replacing `selected` bytes of a `current`-byte document with `added` bytes
/// keeps the document within `limit`. Overflow counts as too big.
fn edit_fits(current: usize, selected: usize, added: usize, limit: u64) -> bool {
    let kept = current.saturating_sub(selected) as u64;
    kept.checked_add(added as u64).is_some_and(|total| total <= limit)
}

/// An empty error means the chooser was cancelled; nothing to report.
async fn open_dialog() -> Result<(PathBuf, Arc<String>), String> {
    let handle = rfd::AsyncFileDialog::new()
        .add_filter("Markdown", &["md", "markdown", "txt"])
        .pick_file()
        .await
        .ok_or_else(String::new)?;
    read_file(handle.path().to_path_buf()).await
}

async fn read_file(path: PathBuf) -> Result<(PathBuf, Arc<String>), String> {
    load_file(path)
}

/// Read a document, refusing anything that is not a regular UTF-8 file of at most
/// `MAX_DOCUMENT_BYTES`. The limit is inclusive, matching the edit guard, so a document
/// the editor was allowed to build always reopens.
fn load_file(path: PathBuf) -> Result<(PathBuf, Arc<String>), String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let too_large = || format!("Cannot open {name}: larger than {} MB", MAX_DOCUMENT_BYTES / 1024 / 1024);
    // Looked at by name first, so a FIFO or a device is refused without opening it
    // (opening a FIFO for reading blocks until something writes to it).
    let meta = std::fs::metadata(&path).map_err(|e| format!("Cannot open {name}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("Cannot open {name}: not a regular file"));
    }
    use std::io::Read;
    let file = std::fs::File::open(&path).map_err(|e| format!("Cannot open {name}: {e}"))?;
    // Then judged again on the opened handle, so what was checked is what is read.
    let meta = file.metadata().map_err(|e| format!("Cannot open {name}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("Cannot open {name}: not a regular file"));
    }
    if meta.len() > MAX_DOCUMENT_BYTES {
        return Err(too_large());
    }
    // The size is advisory only (a file can grow after the check); the read itself is bounded.
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT_BYTES + 1).read_to_end(&mut bytes).map_err(|e| format!("Cannot open {name}: {e}"))?;
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(too_large());
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("Cannot open {name}: not UTF-8 text"))?;
    Ok((path, Arc::new(text)))
}

/// The name the Save dialog offers: the file's own name for Save As, and for a new
/// document the first five words of its first line (as the iPad names new documents),
/// else "Untitled.md". The dialog asks before replacing a file of the same name.
fn suggested_name(path: Option<&Path>, text: &str) -> String {
    if let Some(name) = path.and_then(Path::file_name) {
        return name.to_string_lossy().into_owned();
    }
    hushhour_core::title::suggest(text)
        .map(|title| format!("{title}.md"))
        .filter(|name| !hushhour_core::title::is_untitled(name))
        .unwrap_or_else(|| "Untitled.md".to_owned())
}

async fn save_dialog(contents: Arc<String>, name: String) -> Result<PathBuf, String> {
    let handle = rfd::AsyncFileDialog::new()
        .add_filter("Markdown", &["md", "markdown", "txt"])
        .set_file_name(name)
        .save_file()
        .await
        .ok_or_else(|| "cancelled".to_owned())?;
    write_file(handle.path().to_path_buf(), contents).await
}

/// Write atomically (see `atomic::write`): the old file is untouched unless the
/// new content is completely on disk. There is no in-place fallback.
async fn write_file(path: PathBuf, contents: Arc<String>) -> Result<PathBuf, String> {
    save_file(&path, &contents)?;
    Ok(path)
}

/// A save is never refused for size: the edit guard keeps the document within the
/// limit, and refusing to write what the user typed would be the one real way to lose it.
fn save_file(path: &Path, contents: &str) -> Result<(), String> {
    atomic::write(path, contents.as_bytes()).map_err(|e| e.to_string())
}

/// Draw on the integrated GPU unless `WGPU_POWER_PREF` says otherwise. iced asks wgpu for
/// the high-performance adapter, which on a hybrid laptop is the discrete card while the
/// screens hang off the integrated one: every frame then crosses between the two, and on
/// GNOME/Wayland with NVIDIA that hand-over has stalled, leaving the window showing an old
/// frame while the app kept running (2026-10, 2026-11-13). A text editor needs no more than
/// the integrated GPU, and the discrete one can stay asleep.
fn prefer_integrated_gpu() {
    if std::env::var_os("WGPU_POWER_PREF").is_none() {
        // SAFETY: called first thing in `main`, before any other thread exists.
        unsafe { std::env::set_var("WGPU_POWER_PREF", "low") };
    }
}

pub fn main() -> iced::Result {
    prefer_integrated_gpu();
    let size = requested_size().unwrap_or(WINDOW_SIZE);
    iced::application(Slowpage::new, Slowpage::update, Slowpage::view)
        .title(Slowpage::title)
        .theme(|app: &Slowpage| app.prefs.theme.theme())
        .style(|_app: &Slowpage, theme: &Theme| iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: theme.palette().text,
        })
        .subscription(Slowpage::subscription)
        .default_font(FontKind::Mono.font())
        .font(include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/IBMPlexMono-Bold.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/IBMPlexMono-Italic.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/IBMPlexMono-BoldItalic.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/IBMPlexSans-Bold.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/IBMPlexSans-Italic.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/IBMPlexSans-BoldItalic.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Literata-Regular.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Literata-Bold.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Literata-Italic.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Literata-BoldItalic.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Lato-Regular.ttf").as_slice())
        // Set first: the builder methods below extend these settings. The app id must
        // match the desktop file name so Wayland compositors can find the launcher icon.
        .window(window::Settings {
            icon: window::icon::from_file_data(APP_ICON, None).ok(),
            platform_specific: window::settings::PlatformSpecific {
                application_id: "io.github._50hoursaweek.hushhour".to_owned(),
                ..window::settings::PlatformSpecific::default()
            },
            ..window::Settings::default()
        })
        .window_size(size)
        .decorations(false)
        .transparent(true)
        .exit_on_close_request(false)
        .antialiasing(true)
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A headless app: default preferences, no sound, nothing persisted.
    fn app() -> Slowpage {
        let mut prefs = Preferences::default();
        prefs.typing_sound = false;
        let dirs = MusicDirs { bundled: None, user: std::env::temp_dir().join("slowpage-tests-music") };
        let mut app = Slowpage::fresh(prefs, Vec::new(), dirs);
        app.persist = false;
        app.recent_store = None;
        app
    }

    fn type_text(app: &mut Slowpage, s: &str) {
        for c in s.chars() {
            let edit = if c == '\n' { Edit::Enter } else { Edit::Insert(c) };
            let _ = app.update(Message::Edit(text_editor::Action::Edit(edit)));
        }
    }

    fn saved(app: &Slowpage, path: &Path) -> Message {
        Message::Saved { generation: app.generation, text: Arc::new(app.content.text()), result: Ok(path.to_owned()) }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("slowpage-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn loaded(request: u64, name: &str, text: &str) -> Message {
        Message::Opened { request, result: Ok((PathBuf::from(format!("/nonexistent/{name}")), Arc::new(text.to_owned()))) }
    }

    /// The scripted editor check (typing, selection replacement, undo/redo, the
    /// unsaved-changes guard and stale results) runs headless here too.
    #[test]
    fn scripted_selftest_passes() {
        app().selftest().unwrap();
    }

    /// Audit F04: a cancelled "Don't save" chooser must not let an older, unrelated
    /// load replace the edited document.
    #[test]
    fn cancelled_discard_does_not_authorise_an_older_load() {
        let mut a = app();
        // 1. A slow read for A starts from a clean document.
        let _ = a.update(Message::OpenRecent(PathBuf::from("/nonexistent/a.md")));
        let request_a = a.open_request.unwrap();
        // 2. Meanwhile the document is edited to B.
        type_text(&mut a, "B");
        assert!(a.dirty);
        // 3. Another Open, "Don't save", then the chooser is cancelled.
        let _ = a.update(Message::Open);
        assert_eq!(a.dialog, Some(Dialog::Unsaved(Pending::Open)));
        let _ = a.update(Message::Discard(Pending::Open));
        let request_b = a.open_request.unwrap();
        assert_ne!(request_a, request_b);
        let _ = a.update(Message::Opened { request: request_b, result: Err(String::new()) });
        // 4. A's read finishes: superseded, so B stays, dirty and unprompted.
        let _ = a.update(loaded(request_a, "a.md", "A"));
        assert_eq!(a.content.text(), "B");
        assert!(a.dirty);
        assert_eq!(a.dialog, None);
    }

    /// Audit F04 (second order): with two clean Opens outstanding, only the newest result counts.
    #[test]
    fn only_the_latest_open_request_can_replace() {
        let mut a = app();
        let _ = a.update(Message::OpenRecent(PathBuf::from("/nonexistent/one.md")));
        let first = a.open_request.unwrap();
        let _ = a.update(Message::OpenRecent(PathBuf::from("/nonexistent/two.md")));
        let second = a.open_request.unwrap();
        let _ = a.update(loaded(first, "one.md", "one"));
        assert_eq!(a.content.text(), "", "the superseded request must not load");
        let _ = a.update(loaded(second, "two.md", "two"));
        assert_eq!(a.content.text(), "two");
    }

    /// Audit F03: Cancel on the dialog disarms a pending save-then-quit, and a
    /// SaveThen while a save is in flight is refused rather than armed.
    #[test]
    fn cancel_disarms_a_pending_transition() {
        let mut a = app();
        type_text(&mut a, "x");
        let _ = a.update(Message::Quit);
        let _ = a.update(Message::SaveThen(Pending::Quit)); // starts Save As (in flight)
        assert!(a.saving);
        assert_eq!(a.after_save, Some(Pending::Quit));
        let _ = a.update(Message::Quit);
        assert_eq!(a.dialog, Some(Dialog::Unsaved(Pending::Quit)));
        let _ = a.update(Message::CloseMenu);
        assert_eq!(a.after_save, None, "Cancel must revoke the pending quit");
        // A second SaveThen while still saving is not armed.
        let _ = a.update(Message::Quit);
        let _ = a.update(Message::SaveThen(Pending::Quit));
        assert_eq!(a.after_save, None);
        // The save completing now must not quit.
        let text = Arc::new(a.content.text());
        let _ = a.update(Message::Saved { generation: a.generation, text, result: Ok(PathBuf::from("/nonexistent/x.md")) });
        assert!(!a.quitting);
        assert!(!a.dirty);
    }

    /// Audit F05: every exit goes through the cleanup path, including a clean Quit.
    #[test]
    fn clean_quit_runs_the_cleanup_path() {
        let mut a = app();
        let _ = a.update(Message::Quit);
        assert!(a.quitting);
        assert!(a.frost.is_none());
        let mut b = app();
        type_text(&mut b, "x");
        let _ = b.update(Message::Quit);
        let _ = b.update(Message::Discard(Pending::Quit));
        assert!(b.quitting);
    }

    /// Audit F13: the unsaved dialog answers to the keyboard: Escape cancels, D discards,
    /// Enter saves and then carries the action out.
    #[test]
    fn unsaved_dialog_keyboard_choices() {
        let mut a = app();
        type_text(&mut a, "x");
        let _ = a.update(Message::Quit);
        let _ = a.update(Message::KeyPressed(Key::Named(Named::Escape), Modifiers::default()));
        assert_eq!(a.dialog, None);
        assert!(!a.quitting);
        let _ = a.update(Message::Quit);
        let _ = a.update(Message::KeyPressed(Key::Character("d".into()), Modifiers::default()));
        assert!(a.quitting, "D discards and quits");

        let mut b = app();
        type_text(&mut b, "x");
        let _ = b.update(Message::Quit);
        let _ = b.update(Message::KeyPressed(Key::Named(Named::Enter), Modifiers::default()));
        assert_eq!(b.dialog, None);
        assert!(b.saving, "Enter starts the save (Save As for an untitled document)");
        assert_eq!(b.after_save, Some(Pending::Quit));
        assert!(!b.quitting, "the quit waits for the save");
        let msg = saved(&b, Path::new("/nonexistent/x.md"));
        let _ = b.update(msg);
        assert!(b.quitting, "and follows once it succeeds");
    }

    /// R11 note: edits during an in-flight save are a separate undo step.
    #[test]
    fn typing_during_a_save_starts_a_new_undo_step() {
        let mut a = app();
        a.path = Some(PathBuf::from("/nonexistent/x.md"));
        type_text(&mut a, "ab");
        let _ = a.update(Message::Save); // write in flight
        type_text(&mut a, "cd");
        let _ = a.update(Message::Undo);
        assert_eq!(a.content.text(), "ab");
    }

    /// Verification V05: Save As (and so Save on an untitled document) ends the typing
    /// group too, so edits made while the chooser is open undo separately.
    #[test]
    fn typing_during_a_save_as_starts_a_new_undo_step() {
        let mut a = app();
        type_text(&mut a, "ab");
        let _ = a.update(Message::SaveAs); // chooser open (in flight)
        assert!(a.saving);
        type_text(&mut a, "cd");
        let _ = a.update(Message::Undo);
        assert_eq!(a.content.text(), "ab");
        let mut b = app();
        type_text(&mut b, "ab");
        let _ = b.update(Message::Save); // untitled: goes through Save As
        type_text(&mut b, "cd");
        let _ = b.update(Message::Undo);
        assert_eq!(b.content.text(), "ab");
    }

    /// Verification V01: "Don't save" covers the revision it was answered for. An edit
    /// made while the chooser or the read is still pending revokes it, and the loaded
    /// file waits behind a new question instead of replacing the newer text.
    #[test]
    fn edits_after_discard_revoke_the_replacement() {
        let mut a = app();
        type_text(&mut a, "A");
        let _ = a.update(Message::Open);
        assert_eq!(a.dialog, Some(Dialog::Unsaved(Pending::Open)));
        let _ = a.update(Message::Discard(Pending::Open));
        let request = a.open_request.unwrap();
        type_text(&mut a, "B");
        let _ = a.update(loaded(request, "c.md", "C"));
        assert_eq!(a.content.text(), "AB", "the newer text must survive");
        assert!(a.dirty);
        assert_eq!(a.dialog, Some(Dialog::Unsaved(Pending::Replace)));
        assert!(a.replace_authorised.is_none(), "the stale permission is consumed, not kept");
        // Answering the new question completes the replacement.
        let _ = a.update(Message::Discard(Pending::Replace));
        assert_eq!(a.content.text(), "C");
        assert!(!a.dirty);

        // Same through the recent-files path, where the read starts at once.
        let mut b = app();
        type_text(&mut b, "A");
        let _ = b.update(Message::OpenRecent(PathBuf::from("/nonexistent/c.md")));
        let _ = b.update(Message::Discard(Pending::OpenRecent));
        let request = b.open_request.unwrap();
        type_text(&mut b, "B");
        let _ = b.update(loaded(request, "c.md", "C"));
        assert_eq!(b.content.text(), "AB");
        assert_eq!(b.dialog, Some(Dialog::Unsaved(Pending::Replace)));
        // Cancelling keeps the text and drops the loaded file.
        let _ = b.update(Message::CloseMenu);
        assert_eq!(b.content.text(), "AB");
        assert!(b.pending_open.is_none());
    }

    /// V01 complement: with no edit in between, the authorised load replaces the text
    /// once, without a second question.
    #[test]
    fn discard_without_further_edits_replaces_once() {
        let mut a = app();
        type_text(&mut a, "A");
        let _ = a.update(Message::Open);
        let _ = a.update(Message::Discard(Pending::Open));
        let request = a.open_request.unwrap();
        let _ = a.update(loaded(request, "c.md", "C"));
        assert_eq!(a.content.text(), "C");
        assert_eq!(a.dialog, None);
        assert!(!a.dirty);
        assert!(a.replace_authorised.is_none());
    }

    /// Verification V03: a non-persisting app never writes the recent list, even when it
    /// has a store; a persisting one writes to its own store only.
    #[test]
    fn recent_list_is_written_only_when_persisting() {
        let dir = temp_dir("recent");
        let store = dir.join("recent");
        let doc = dir.join("doc.md");
        std::fs::write(&doc, "x").unwrap();

        let mut a = app();
        a.recent_store = Some(store.clone());
        let msg = saved(&a, &doc);
        let _ = a.update(msg);
        assert_eq!(a.recent.len(), 1, "the menu is updated in memory");
        assert!(!store.exists(), "persist = false must not touch the file system");

        let mut b = app();
        b.persist = true;
        b.recent_store = Some(store.clone());
        let msg = saved(&b, &doc);
        let _ = b.update(msg);
        assert_eq!(b.notice.as_deref(), Some("Saved"));
        let expected = std::fs::canonicalize(&doc).unwrap();
        assert_eq!(recent::load_from(&store), vec![expected]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Verification V04: when the save succeeds but the recent list cannot be written,
    /// the notice says both; the save result is not hidden.
    #[test]
    fn save_notice_keeps_the_recent_list_error() {
        let mut a = app();
        a.persist = true;
        a.recent_store = Some(PathBuf::from("/nonexistent/dir/recent"));
        let msg = saved(&a, Path::new("/nonexistent/x.md"));
        let _ = a.update(msg);
        let notice = a.notice.clone().unwrap();
        assert!(notice.starts_with("Saved. "), "{notice}");
        assert!(notice.contains("recent files"), "{notice}");
        assert!(!a.dirty);
        assert_eq!(a.recent, vec![PathBuf::from("/nonexistent/x.md")]);
    }

    /// Verification V07: the paste limit counts what the paste replaces, and the
    /// selected byte count comes from the editor, multibyte and multiline included.
    #[test]
    fn paste_limit_accounts_for_the_selection() {
        let limit = MAX_DOCUMENT_BYTES as usize;
        let fits = |current, selected, added| edit_fits(current, selected, added, MAX_DOCUMENT_BYTES);
        assert!(fits(limit, limit, limit), "replacing a full document with one of equal size");
        assert!(fits(limit - 10, 0, 10));
        assert!(!fits(limit - 9, 0, 10));
        assert!(fits(100, 60, limit - 40));
        assert!(!fits(100, 60, limit - 39));
        assert!(!fits(usize::MAX, 0, usize::MAX), "no overflow");

        let mut a = app();
        let text = "héllo\nwörld";
        type_text(&mut a, text);
        assert_eq!(a.content.text(), text);
        assert_eq!(a.selected_bytes(), 0);
        let _ = a.update(Message::Edit(text_editor::Action::SelectAll));
        assert_eq!(a.selected_bytes(), text.len());
        let _ = a.update(Message::Edit(text_editor::Action::Move(Motion::DocumentStart)));
        let _ = a.update(Message::Edit(text_editor::Action::SelectWord));
        assert_eq!(a.selected_bytes(), "héllo".len());
    }

    /// Audit W01: every growing edit (typing, Enter, paste) is checked against the limit
    /// with the selection accounted for, deletions never are, and the document never
    /// exceeds the limit. A small limit stands in for the real one here; the real
    /// boundary is checked in `the_open_limit_is_inclusive`.
    #[test]
    fn edits_cannot_grow_the_document_past_the_limit() {
        let mut a = app();
        a.size_limit = 8;
        let edit = |a: &mut Slowpage, e: Edit| {
            let _ = a.update(Message::Edit(text_editor::Action::Edit(e)));
            assert!(a.text.len() as u64 <= a.size_limit, "the document must never exceed the limit");
        };
        type_text(&mut a, "abcdefg");
        a.notice = None;
        edit(&mut a, Edit::Insert('é')); // two bytes, one too many
        assert_eq!(a.content.text(), "abcdefg");
        assert!(a.notice.as_deref().is_some_and(|n| n.contains("limit")), "{:?}", a.notice);
        edit(&mut a, Edit::Insert('h')); // exactly at the limit: allowed
        assert_eq!(a.content.text(), "abcdefgh");
        edit(&mut a, Edit::Insert('i'));
        edit(&mut a, Edit::Enter);
        edit(&mut a, Edit::Paste(Arc::new("xy".to_owned())));
        assert_eq!(a.content.text(), "abcdefgh", "typing, Enter and paste are all refused at the limit");
        assert!(a.notice.as_deref().is_some_and(|n| n.starts_with("Paste refused")), "{:?}", a.notice);
        // Replacing a selection is judged on the result.
        let _ = a.update(Message::Edit(text_editor::Action::SelectAll));
        edit(&mut a, Edit::Paste(Arc::new("123456789".to_owned())));
        assert_eq!(a.content.text(), "abcdefgh", "nine bytes for eight: refused");
        edit(&mut a, Edit::Paste(Arc::new("12345678".to_owned())));
        assert_eq!(a.content.text(), "12345678");
        let _ = a.update(Message::Edit(text_editor::Action::SelectAll));
        edit(&mut a, Edit::Insert('z'));
        assert_eq!(a.content.text(), "z");
        type_text(&mut a, "1234567");
        assert_eq!(a.content.text(), "z1234567");
        // Deletions always go through, and make room again.
        edit(&mut a, Edit::Backspace);
        assert_eq!(a.content.text(), "z123456");
        edit(&mut a, Edit::Enter);
        assert_eq!(a.content.text(), "z123456\n");
        // Undo and redo move between states that were all within the limit.
        let _ = a.update(Message::Undo);
        let _ = a.update(Message::Redo);
        assert!(a.text.len() as u64 <= a.size_limit);
    }

    /// Preview: the view cycles Editor, Split, Preview; the model follows the text live
    /// while a preview is shown, and nothing is parsed in the editor-only view.
    #[test]
    fn preview_follows_the_text_and_the_view() {
        use hushhour_core::preview::{Block, plain};
        let mut a = app();
        type_text(&mut a, "# Hi");
        assert_eq!(a.prefs.view, ViewMode::Editor);
        assert!(a.preview.blocks.is_empty(), "no parsing while only the editor is shown");
        let _ = a.update(Message::CycleView);
        assert_eq!(a.prefs.view, ViewMode::Split);
        assert!(matches!(&a.preview.blocks[..], [Block::Heading { level: 1, inlines, .. }] if plain(inlines) == "Hi"));
        // Live: typing updates the model at once, undo too.
        type_text(&mut a, "\n\n- item");
        assert!(matches!(&a.preview.blocks[..], [Block::Heading { .. }, Block::List { .. }]), "{:?}", a.preview.blocks);
        // Undo steps move the model with the text, back to the heading alone.
        while a.content.text() != "# Hi" {
            let _ = a.update(Message::Undo);
            assert_eq!(a.preview, hushhour_core::preview::parse(&a.content.text()));
        }
        assert_eq!(a.preview.blocks.len(), 1, "{:?}", a.preview.blocks);
        let _ = a.update(Message::CycleView);
        assert_eq!(a.prefs.view, ViewMode::Preview);
        assert_eq!(a.preview.blocks.len(), 1);
        // A new document clears it.
        let _ = a.update(Message::Discard(Pending::New));
        assert!(a.preview.blocks.is_empty());
        let _ = a.update(Message::CycleView);
        assert_eq!(a.prefs.view, ViewMode::Editor);
    }

    /// Preview: with the editor hidden, shortcuts still arrive through the window's
    /// key events: Ctrl+Shift+P leaves the preview and Ctrl+S still saves.
    #[test]
    fn shortcuts_work_while_the_preview_hides_the_editor() {
        let mut a = app();
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        let _ = a.update(Message::KeyPressed(Key::Character("P".into()), ctrl_shift));
        assert_eq!(a.prefs.view, ViewMode::Split);
        let _ = a.update(Message::KeyPressed(Key::Character("p".into()), ctrl_shift));
        assert_eq!(a.prefs.view, ViewMode::Preview);
        type_text(&mut a, "x");
        let _ = a.update(Message::KeyPressed(Key::Character("s".into()), Modifiers::CTRL));
        assert!(a.saving, "Ctrl+S starts a save (Save As for an untitled document)");
    }

    /// Background: it moves with the ticks, comes to a stop while typing, starts again
    /// after a pause, and is not drawn while the frosted glass is on.
    #[test]
    fn background_moves_and_rests_while_typing() {
        let mut a = app();
        assert!(!a.backdrop_shown(), "off by default");
        let _ = a.update(Message::SetBackdrop(Backdrop::Waves));
        assert!(a.backdrop_shown());
        let start = Instant::now();
        let tick = |a: &mut Slowpage, ms: u64| a.advance_backdrop(start + Duration::from_millis(ms));
        tick(&mut a, 0);
        let c0 = a.motion.clock;
        tick(&mut a, 200);
        assert!(a.motion.clock - c0 > 0.15, "moves while nobody types");
        // Typing brings it to a stop within about a second.
        a.last_typed = Some(start + Duration::from_millis(200));
        for ms in (266..=1400).step_by(66) {
            tick(&mut a, ms);
        }
        let stopped = a.motion.clock;
        tick(&mut a, 1466);
        assert!(a.motion.clock - stopped < 0.01, "at rest while typing");
        // A few seconds after the last key it is moving again.
        for ms in (1532..=6000).step_by(66) {
            tick(&mut a, ms);
        }
        let c1 = a.motion.clock;
        tick(&mut a, 6066);
        assert!(a.motion.clock - c1 > 0.04, "moving again after a pause");
        let _ = a.update(Message::SetFrost(true));
        assert!(!a.backdrop_shown(), "the frosted glass replaces it");
    }

    /// Small secondary text reads at 4.5:1 in every theme: the status bar over the plain
    /// page (the pattern stays out of it), the placeholder over the strongest pattern peak,
    /// and links.
    #[test]
    fn secondary_text_keeps_its_contrast() {
        use palette::contrast;
        let drift_peak = 3.0 * hushhour_core::backdrop::STRENGTH;
        for theme in ThemeKind::ALL {
            let p = theme.theme().palette();
            let status = contrast(mix(p.text, p.background, STATUS_FADE), p.background);
            assert!(status >= 4.5, "{theme}: status bar {status:.2}");
            let ground = mix(p.background, p.text, drift_peak);
            let placeholder = contrast(mix(p.text, p.background, backdrop::MAX_SECONDARY_FADE), ground);
            assert!(placeholder >= 4.5, "{theme}: placeholder {placeholder:.2}");
            let link = contrast(palette::link(&p), p.background);
            assert!(link >= 4.5, "{theme}: links {link:.2}");
        }
    }

    /// Updates: asked in the welcome dialog, or once in its own dialog for users past the
    /// welcome; nothing is checked until the answer is yes, and never in tests.
    #[test]
    fn update_check_is_asked_before_anything_is_checked() {
        let mut prefs = Preferences::default();
        assert_eq!(prefs.update_check, UpdateCheck::Ask);
        assert_eq!(first_dialog(&prefs), Some(Dialog::Welcome));
        prefs.show_welcome = false;
        assert_eq!(first_dialog(&prefs), Some(Dialog::Updates));
        prefs.update_check = UpdateCheck::Off;
        assert_eq!(first_dialog(&prefs), None, "answered: not asked again");

        let mut a = app();
        a.dialog = Some(Dialog::Updates);
        let _ = a.update(Message::SetUpdateCheck(UpdateCheck::On));
        assert_eq!((a.prefs.update_check, a.dialog), (UpdateCheck::On, None));
        let _ = a.update(Message::UpdateDue);
        assert!(!a.update_checking, "no network in tests (persist is off)");

        // A newer release found earlier shows in the status bar, and only while checks are on.
        a.prefs.update_latest = "99.0.0".to_owned();
        let r = a.known_update().expect("newer release");
        assert_eq!(r.url, format!("{REPOSITORY}/releases/tag/v99.0.0"));
        a.prefs.update_latest = env!("CARGO_PKG_VERSION").to_owned();
        assert_eq!(a.known_update(), None, "this version is not an update");
        a.prefs.update_latest = "99.0.0".to_owned();
        let _ = a.update(Message::SetUpdateCheck(UpdateCheck::Off));
        assert_eq!((a.known_update(), a.update_available.clone()), (None, None));
    }

    /// Updates: one request a day at most, failed or not (the privacy page promises it).
    #[test]
    fn update_checks_run_at_most_once_a_day() {
        let mut a = app();
        let day = update::INTERVAL_SECS;
        let t0 = 2_000_000_000;
        assert!(a.start_update_check(t0).is_some(), "never checked: due");
        assert_eq!(a.prefs.update_checked, t0, "the attempt is recorded before it runs");
        let _ = a.update(Message::UpdateChecked(Err("offline".into())));
        assert!(a.start_update_check(t0 + 3600).is_none(), "a failure is not retried within the day");
        assert!(a.start_update_check(t0 + day - 1).is_none());
        assert!(a.start_update_check(t0 + day).is_some(), "due again a day later");
        assert!(a.start_update_check(t0 + 2 * day).is_none(), "one check at a time");
    }

    /// A new document's Save dialog offers its first line's first five words as the name;
    /// Save As offers the file's own name.
    #[test]
    fn save_dialog_suggests_a_name() {
        let text = "# Letter to Anna, about the trip\n\nDear Anna";
        assert_eq!(suggested_name(None, text), "Letter to Anna, about the.md");
        assert_eq!(suggested_name(None, ""), "Untitled.md");
        assert_eq!(suggested_name(None, "---\n***"), "Untitled.md");
        assert_eq!(suggested_name(None, "Untitled 3"), "Untitled.md", "not a name New would give");
        assert_eq!(suggested_name(Some(Path::new("/notes/Ideas.md")), text), "Ideas.md");
    }

    /// Preview links open only web and mail addresses.
    #[test]
    fn only_web_and_mail_links_open() {
        for url in ["https://example.com", "HTTP://x.y", "mailto:a@b.c", "  https://padded"] {
            assert!(preview::openable(url), "{url}");
        }
        for url in ["file:///etc/passwd", "javascript:alert(1)", "/home/me/doc.md", "x-scheme:run", ""] {
            assert!(!preview::openable(url), "{url}");
        }
    }

    /// Audit W01: the Open limit is inclusive and matches the edit guard: a document of
    /// exactly the limit saves through the real writer and reopens through the real
    /// reader; one byte more is refused.
    #[test]
    fn the_open_limit_is_inclusive() {
        let dir = temp_dir("limit");
        let path = dir.join("max.md");
        let text = "x".repeat(MAX_DOCUMENT_BYTES as usize);
        save_file(&path, &text).unwrap();
        let (_, loaded) = load_file(path.clone()).unwrap();
        assert_eq!(loaded.len(), text.len());
        std::fs::write(&path, format!("{text}y")).unwrap();
        let err = load_file(path).unwrap_err();
        assert!(err.contains("larger than"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn about_icon_is_the_same_image_on_every_redraw() {
        assert_eq!(about_icon(ThemeKind::Dark).id(), about_icon(ThemeKind::Dark).id());
        assert_eq!(about_icon(ThemeKind::Light).id(), about_icon(ThemeKind::Sepia).id());
        assert_ne!(about_icon(ThemeKind::Dark).id(), about_icon(ThemeKind::Light).id());
    }

    #[test]
    fn pointer_hides_while_typing() {
        let mut a = app();
        assert!(!a.pointer_hidden);
        let _ = a.update(Message::Edit(text_editor::Action::Move(text_editor::Motion::Right)));
        assert!(!a.pointer_hidden, "moving the caret is not typing");
        type_text(&mut a, "Hi");
        assert!(a.pointer_hidden);
        let _ = a.update(Message::ShowPointer);
        assert!(!a.pointer_hidden, "the mouse brings it back");
        type_text(&mut a, "!");
        let _ = a.update(Message::WindowFocused(false));
        assert!(!a.pointer_hidden, "never left hidden behind another window");
        let _ = a.update(Message::WindowFocused(true));
        assert!(!a.pointer_hidden);
    }

    fn press(a: &mut Slowpage, key: Key, modifiers: Modifiers) {
        let _ = a.update(Message::KeyPressed(key, modifiers));
    }

    fn tab(a: &mut Slowpage) {
        press(a, Key::Named(Named::Tab), Modifiers::default());
    }

    /// The focused control of the open menu or dialog.
    fn focused(a: &Slowpage) -> Control {
        let f = a.overlay_controls(a.overlay().expect("an overlay is open"));
        f.current().map(|i| f.controls[i].clone()).unwrap_or_default()
    }

    /// The whole app from the keyboard alone (a kiosk with the touchpad off): every dialog
    /// opens with its default button focused, so Enter does what it is for and Esc backs out.
    #[test]
    fn dialogs_work_from_the_keyboard() {
        let mut a = app();
        // The welcome: Enter pages through to Start writing; Left goes back a page.
        let _ = a.update(Message::OpenDialog(Dialog::Welcome));
        press(&mut a, Key::Named(Named::Enter), Modifiers::default());
        press(&mut a, Key::Named(Named::Enter), Modifiers::default());
        assert_eq!(a.welcome_page, 2);
        press(&mut a, Key::Named(Named::ArrowLeft), Modifiers::default());
        assert_eq!(a.welcome_page, 1);
        press(&mut a, Key::Named(Named::Enter), Modifiers::default());
        press(&mut a, Key::Named(Named::Enter), Modifiers::default());
        assert_eq!(a.welcome_page, WELCOME_PAGES - 1);
        assert!(matches!(focused(&a).activate, Some(Message::CloseMenu)), "Start writing");
        press(&mut a, Key::Named(Named::Enter), Modifiers::default());
        assert_eq!(a.dialog, None);
        // Opened again (from About), it starts on the first page.
        let _ = a.update(Message::OpenDialog(Dialog::Welcome));
        assert_eq!(a.welcome_page, 0);
        press(&mut a, Key::Named(Named::Escape), Modifiers::default());
        assert_eq!(a.dialog, None);

        // F1 shows the shortcuts from anywhere, and F1 again (or Esc) closes them.
        press(&mut a, Key::Named(Named::F1), Modifiers::default());
        assert_eq!(a.dialog, Some(Dialog::Shortcuts));
        press(&mut a, Key::Named(Named::F1), Modifiers::default());
        assert_eq!(a.dialog, None);
        let _ = a.update(Message::ToggleMenu);
        press(&mut a, Key::Named(Named::F1), Modifiers::default());
        assert_eq!((a.menu_open, a.dialog), (false, Some(Dialog::Shortcuts)));
        press(&mut a, Key::Named(Named::Escape), Modifiers::default());
        assert_eq!(a.dialog, None);

        // The update question: Esc means no, and so does Enter on its default button.
        a.dialog = Some(Dialog::Updates);
        press(&mut a, Key::Named(Named::Escape), Modifiers::default());
        assert_eq!((a.dialog, a.prefs.update_check), (None, UpdateCheck::Off));
        a.prefs.update_check = UpdateCheck::Ask;
        a.dialog = Some(Dialog::Updates);
        press(&mut a, Key::Named(Named::Enter), Modifiers::default());
        assert_eq!(a.prefs.update_check, UpdateCheck::Off);
        a.dialog = Some(Dialog::Updates);
        tab(&mut a);
        press(&mut a, Key::Named(Named::Space), Modifiers::default());
        assert_eq!((a.dialog, a.prefs.update_check), (None, UpdateCheck::On), "Tab, then Space on Check once a day");

        // Tab wraps from the last control to the first; Shift+Tab goes back.
        a.dialog = Some(Dialog::Appearance);
        let theme = a.prefs.theme;
        tab(&mut a);
        assert!(matches!(focused(&a).right, Some(Message::SetTheme(_))), "Done wraps to Theme");
        press(&mut a, Key::Named(Named::ArrowRight), Modifiers::default());
        assert_ne!(a.prefs.theme, theme, "Right picks the next theme");
        press(&mut a, Key::Named(Named::ArrowLeft), Modifiers::default());
        assert_eq!(a.prefs.theme, theme);
        press(&mut a, Key::Named(Named::Tab), Modifiers::SHIFT);
        assert!(matches!(focused(&a).activate, Some(Message::CloseMenu)), "back to Done");
        press(&mut a, Key::Named(Named::Escape), Modifiers::default());
        assert_eq!(a.dialog, None);
    }

    #[test]
    fn menu_works_from_the_keyboard() {
        let mut a = app();
        let _ = a.update(Message::ToggleMenu);
        assert!(a.menu_open);
        assert!(focused(&a).activate.is_none(), "no ring until the keyboard is used");
        press(&mut a, Key::Named(Named::ArrowDown), Modifiers::default());
        assert!(matches!(focused(&a).activate, Some(Message::New)));
        // Down to the Anchor switch and turn it on with Right.
        for _ in 0..20 {
            if matches!(focused(&a).right, Some(Message::SetTypewriter(_))) {
                break;
            }
            press(&mut a, Key::Named(Named::ArrowDown), Modifiers::default());
        }
        assert!(!a.prefs.typewriter);
        press(&mut a, Key::Named(Named::ArrowRight), Modifiers::default());
        assert!(a.prefs.typewriter);
        // Up from the top wraps to About, and Enter opens it with Done focused.
        for _ in 0..20 {
            if matches!(focused(&a).activate, Some(Message::OpenDialog(Dialog::About))) {
                break;
            }
            press(&mut a, Key::Named(Named::ArrowUp), Modifiers::default());
        }
        press(&mut a, Key::Named(Named::Enter), Modifiers::default());
        assert_eq!((a.menu_open, a.dialog), (false, Some(Dialog::About)));
        assert!(matches!(focused(&a).activate, Some(Message::CloseMenu)));
        // The unsaved-changes dialog keeps its D for Don't save.
        type_text(&mut a, "x");
        a.dialog = Some(Dialog::Unsaved(Pending::New));
        assert!(matches!(focused(&a).activate, Some(Message::SaveThen(Pending::New))));
        press(&mut a, Key::Character("d".into()), Modifiers::default());
        assert_eq!((a.dialog, a.text.as_str()), (None, ""));
    }

    /// Launch with no file named: the most recent file comes back, if it still exists, and
    /// never in a diagnostic run.
    #[test]
    fn last_file_is_reopened_at_launch() {
        let dir = temp_dir("last");
        let kept = dir.join("kept.md");
        std::fs::write(&kept, "draft").unwrap();
        let mut a = app();
        a.recent = vec![kept.clone(), dir.join("other.md")];
        a.persist = true;
        assert_eq!(a.last_file(), Some(kept.clone()));
        a.persist = false;
        assert_eq!(a.last_file(), None, "screenshot and test runs start empty");
        a.persist = true;
        a.recent = vec![dir.join("gone.md"), kept];
        assert_eq!(a.last_file(), None, "a file deleted since the list was loaded is not reopened");
        a.recent.clear();
        assert_eq!(a.last_file(), None);
    }
}
