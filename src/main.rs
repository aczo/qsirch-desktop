//! Qsirch search — desktop app.
//!
//! Session handling and API usage follow the Qsirch web client's flow (see
//! `qnap.rs`). The app opens directly on the search screen; connection
//! parameters and font sizes are configured in a settings window (gear icon,
//! top right) and persisted via `settings.rs` (password in the OS keyring).

// GUI subsystem on Windows: no console window next to the app. The `eprintln!`
// diagnostics stay harmless — with detached std handles std silently discards
// writes instead of failing.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod platform;
mod qnap;
mod settings;

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use eframe::egui;
use qnap::{human_size, Item, Qnap};
use settings::Settings;

// ---------------------------------------------------------------------------
// Command-line arguments
//   qsirch-desktop [QUERY] [--url URL] [--user USER] [--password PASS] [-k]
// Environment fallbacks: QNAP_URL, QNAP_USER, QNAP_PASSWORD
// Command line / environment override the stored settings for this run only.
// ---------------------------------------------------------------------------

struct Args {
    /// Password from the QNAP_PASSWORD environment variable (legacy).
    env_password: String,
    url: String,
    user: String,
    password: String,
    insecure: bool,
    query: String,
}

fn parse_args() -> Args {
    let mut url = std::env::var("QNAP_URL").unwrap_or_default();
    let mut user = std::env::var("QNAP_USER").unwrap_or_default();
    // Environment password is a legacy convenience; it never overrides a
    // stored (keyring/file) password and is reported as its own source.
    let env_password = std::env::var("QNAP_PASSWORD").unwrap_or_default();
    let mut password = String::new();
    let mut insecure = false;
    let mut query = String::new();

    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--url" => {
                i += 1;
                if i < argv.len() {
                    url = argv[i].clone();
                }
            }
            "--user" => {
                i += 1;
                if i < argv.len() {
                    user = argv[i].clone();
                }
            }
            "--password" => {
                i += 1;
                if i < argv.len() {
                    password = argv[i].clone();
                }
            }
            "-k" | "--insecure" => insecure = true,
            other if !other.starts_with('-') && query.is_empty() => query = other.to_string(),
            _ => {}
        }
        i += 1;
    }

    Args {
        env_password,
        url,
        user,
        password,
        insecure,
        query,
    }
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

enum Msg {
    LoginOk(Arc<Mutex<Qnap>>),
    SearchOk(Vec<Item>),
    Fail(String),
}

const ERROR_COLOR: egui::Color32 = egui::Color32::from_rgb(240, 110, 110);
const GEAR: char = '\u{2699}';
/// Shown in the settings window so any machine can identify the build.
const APP_BUILD: &str = "2026-12-17x";
/// Margin kept right of the status message, about one scrollbar width.
const RIGHT_MARGIN: f32 = 12.0;

/// File-type narrowing. Anything but `All` appends `category:<option>` to
/// the query sent to Qsirch — appended invisibly, the text field keeps
/// showing only what the user typed. The token must stay glued to its value
/// (`category:Videos`, no space) and keep the option's capitalisation:
/// Qsirch parses it as a filter only in that exact shape.
#[derive(PartialEq, Clone, Copy)]
enum FileType {
    All,
    Videos,
    Images,
    Documents,
}

impl FileType {
    const OPTIONS: [(FileType, &str); 4] = [
        (FileType::All, "All"),
        (FileType::Videos, "Videos"),
        (FileType::Images, "Images"),
        (FileType::Documents, "Documents"),
    ];

    /// Qsirch category token; empty for `All` (nothing appended).
    fn category(self) -> &'static str {
        match self {
            FileType::All => "",
            FileType::Videos => "Videos",
            FileType::Images => "Images",
            FileType::Documents => "Documents",
        }
    }
}

/// The query actually sent: the typed text plus the hidden category
/// narrowing (unless the file type is `All`).
fn build_query(query: &str, file_type: FileType) -> String {
    let q = query.trim();
    let cat = file_type.category();
    if cat.is_empty() {
        q.to_string()
    } else if q.is_empty() {
        format!("category:{cat}")
    } else {
        format!("{q} category:{cat}")
    }
}

/// Table-cell text: paints its galley left-aligned and vertically centred
/// inside the allocated rect, ellipsised when wider than the column.
/// (`egui::Label` via `add_sized` centres the content, and a plain label
/// shrinks to content width — neither gives fixed columns with left
/// alignment.)
struct CellLabel {
    rt: egui::RichText,
    /// Untruncated value, shown as a hover tooltip when the cell elides.
    full: String,
}

impl egui::Widget for CellLabel {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let rect = ui.max_rect();
        // Let egui lay out the galley (truncation included), then ignore its
        // placement and paint at the rect's left edge instead.
        let (_pos, galley, _resp) = egui::Label::new(self.rt).truncate().layout_in_ui(ui);
        let elided = galley.elided;
        let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
        ui.painter()
            .galley(pos, galley, ui.visuals().text_color());
        let resp = ui.allocate_rect(rect, egui::Sense::hover());
        if elided {
            return resp.on_hover_text(self.full.clone());
        }
        resp
    }
}

struct QsirchApp {
    /// Applied settings; font sizes are edited live in the settings window.
    settings: Settings,
    /// In-memory password (keyring / fallback file / command line).
    password: String,
    /// Description of the password storage backend, shown in the settings.
    store: &'static str,
    /// Keyring error message, shown in the settings window when non-empty.
    keyring_error: Option<String>,
    /// Active sort column (0 name, 1 path, 2 size) and direction.
    sort_col: Option<usize>,
    sort_desc: bool,

    // draft copy while the settings window is open (discarded on Cancel)
    draft: Settings,
    draft_password: String,
    draft_armed: bool,

    settings_open: bool,
    save_note: Option<(String, bool)>,
    /// Frames left to keep re-requesting focus for the search field (start-up
    /// and post-search); stops once the field holds focus or the budget runs
    /// out, so it never steals focus from the user.
    focus_wait: u32,
    /// Previous OS-window focus state, to retry when focus arrives late.
    prev_os_focused: bool,
    /// Frame counter for the QSIRCH_DUMP_EVENTS diagnostic.
    frame_no: u64,
    /// Last query value printed by the QSIRCH_DUMP_EVENTS diagnostic.
    dumped_query: String,

    query: String,
    file_type: FileType,
    items: Vec<Item>,
    searched: bool,
    /// (text, is_error)
    status: Option<(String, bool)>,
    searching: bool,
    logging_in: bool,
    qnap: Option<Arc<Mutex<Qnap>>>,
    initial_query: String,

    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl QsirchApp {
    fn new(args: Args, tx: Sender<Msg>, rx: Receiver<Msg>) -> Self {
        let mut settings = Settings::load();
        if !args.url.is_empty() {
            settings.url = args.url;
        }
        if !args.user.is_empty() {
            settings.user = args.user;
        }
        if args.insecure {
            settings.insecure = true;
        }
        let (stored, store, keyring_error) = platform::load_password();
        // Explicit --password wins; otherwise a stored (keyring/file)
        // password is preferred over the legacy QNAP_PASSWORD env var.
        let (password, store) = if !args.password.is_empty() {
            (args.password, "command line (not stored)")
        } else if !stored.is_empty() {
            (stored, store)
        } else if !args.env_password.is_empty() {
            (args.env_password, "environment variable (not stored)")
        } else {
            (stored, store)
        };

        Self {
            settings,
            password,
            store,
            keyring_error,
            sort_col: None,
            sort_desc: false,
            draft: Settings::default(),
            draft_password: String::new(),
            draft_armed: false,
            settings_open: false,
            save_note: None,
            focus_wait: 0,
            prev_os_focused: false,
            frame_no: 0,
            dumped_query: String::new(),
            query: args.query.clone(),
            file_type: FileType::All,
            items: Vec::new(),
            searched: false,
            status: None,
            searching: false,
            logging_in: false,
            qnap: None,
            initial_query: args.query,
            tx,
            rx,
        }
    }

    /// Search is possible only when the connection parameters are complete.
    fn can_search(&self) -> bool {
        !self.settings.url.trim().is_empty()
            && !self.settings.user.trim().is_empty()
            && !self.password.is_empty()
    }

    // ----- background work -------------------------------------------------

    fn start_login(&mut self) {
        if self.logging_in || self.searching {
            return;
        }
        if !self.can_search() {
            return;
        }
        self.logging_in = true;
        self.status = Some(("Signing in…".to_string(), false));

        let url = self.settings.url.trim().to_string();
        let user = self.settings.user.trim().to_string();
        let password = self.password.clone();
        let insecure = self.settings.insecure;
        let tx = self.tx.clone();

        std::thread::spawn(move || {
            let result = (|| -> Result<Qnap, String> {
                let mut q = Qnap::new(&url, &user, &password, !insecure)?;
                q.login(&user, &password)?;
                Ok(q)
            })();
            match result {
                Ok(q) => {
                    let _ = tx.send(Msg::LoginOk(Arc::new(Mutex::new(q))));
                }
                Err(e) => {
                    let _ = tx.send(Msg::Fail(e));
                }
            }
        });
    }

    fn start_search(&mut self, q: String) {
        if self.searching || self.logging_in {
            return;
        }
        if !self.can_search() {
            return;
        }
        self.searching = true;
        self.status = None;

        let tx = self.tx.clone();
        match self.qnap.clone() {
            Some(qnap) => {
                std::thread::spawn(move || {
                    let result = {
                        let mut guard = qnap.lock().unwrap();
                        guard.search(&q)
                    };
                    match result {
                        Ok(value) => {
                            let items = qnap::map_to_list(&value);
                            let _ = tx.send(Msg::SearchOk(items));
                        }
                        Err(e) => {
                            let _ = tx.send(Msg::Fail(e));
                        }
                    }
                });
            }
            None => {
                // Not signed in yet (first search, or credentials changed):
                // sign in, then search — lazy session, credentials only when
                // needed.
                let url = self.settings.url.trim().to_string();
                let user = self.settings.user.trim().to_string();
                let password = self.password.clone();
                let insecure = self.settings.insecure;
                std::thread::spawn(move || {
                    let qnap = (|| -> Result<Box<Qnap>, String> {
                        let mut q = Qnap::new(&url, &user, &password, !insecure)?;
                        q.login(&user, &password)?;
                        Ok(Box::new(q))
                    })();
                    let shared = match qnap {
                        Ok(q) => Arc::new(Mutex::new(*q)),
                        Err(e) => {
                            let _ = tx.send(Msg::Fail(e));
                            return;
                        }
                    };
                    let _ = tx.send(Msg::LoginOk(shared.clone()));
                    let result = {
                        let mut guard = shared.lock().unwrap();
                        guard.search(&q)
                    };
                    match result {
                        Ok(value) => {
                            let items = qnap::map_to_list(&value);
                            let _ = tx.send(Msg::SearchOk(items));
                        }
                        Err(e) => {
                            let _ = tx.send(Msg::Fail(e));
                        }
                    }
                });
            }
        }
    }

    fn poll_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::LoginOk(qnap) => {
                    self.logging_in = false;
                    self.qnap = Some(qnap);
                    // Explicitly hand focus to the search field right after
                    // sign-in (the start-up retry may already be spent).
                    self.focus_wait = 0;
                    if !self.searching && !self.initial_query.trim().is_empty() {
                        let q = std::mem::take(&mut self.initial_query);
                        self.start_search(q);
                    } else {
                        self.status = Some(("Signed in".to_string(), false));
                    }
                }
                Msg::SearchOk(items) => {
                    self.searching = false;
                    self.searched = true;
                    self.status = Some((format!("Found {} result(s)", items.len()), false));
                    self.items = items;
                    self.focus_wait = 0;
                }
                Msg::Fail(e) => {
                    self.logging_in = false;
                    self.searching = false;
                    self.status = Some((e, true));
                    self.focus_wait = 0;
                }
            }
        }
    }

    // ----- settings window -------------------------------------------------

    fn apply_settings(&mut self) {
        self.settings.url = self.draft.url.trim().to_string();
        self.settings.user = self.draft.user.trim().to_string();
        self.settings.insecure = self.draft.insecure;

        let mut ok = self.settings.save().is_ok();
        let password = self.draft_password.clone();
        if password.is_empty() {
            platform::clear_password();
            self.password = String::new();
            self.store = "—";
            self.keyring_error = None;
        } else {
            let (backend, err) =
                platform::save_password(&password, self.settings.allow_password_file);
            self.store = backend;
            self.keyring_error = err;
            self.password = password;
            if backend == platform::BACKEND_NONE {
                ok = false;
            }
        }
        if ok {
            // A successful save closes the window.
            self.settings_open = false;
            self.save_note = None;
        } else {
            self.save_note = Some((
                "Save incomplete — see the keyring error above.".to_string(),
                true,
            ));
        }

        // Credentials may have changed: drop the old session and re-sign-in.
        self.qnap = None;
        if self.can_search() {
            self.start_login();
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        // Arm a fresh draft each time the window opens.
        if self.settings_open && !self.draft_armed {
            self.draft_armed = true;
            self.draft = self.settings.clone();
            self.draft_password = self.password.clone();
            self.save_note = None;
        }
        if !self.settings_open {
            self.draft_armed = false;
        }

        let mut do_save = false;
        let mut close = false;

        egui::Window::new("Qsirch search - settings")
            .resizable(false)
            .collapsible(false)
            .default_width(400.0)
            .open(&mut self.settings_open)
            .show(ctx, |ui| {
                ui.strong("Connection");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_sized(egui::vec2(90.0, 0.0), egui::Label::new("Server URL"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft.url)
                            .hint_text("http://192.0.2.1:8080")
                            .desired_width(270.0),
                    );
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_sized(egui::vec2(90.0, 0.0), egui::Label::new("Username"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft.user)
                            .hint_text("admin")
                            .desired_width(270.0),
                    );
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_sized(egui::vec2(90.0, 0.0), egui::Label::new("Password"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft_password)
                            .password(true)
                            .hint_text("NAS password")
                            .desired_width(270.0),
                    );
                });
                ui.add_space(6.0);
                let insecure_resp =
                    ui.checkbox(&mut self.draft.insecure, "Ignore SSL certificate errors");
                let _ = insecure_resp.on_hover_text(
                    "Skip TLS certificate and hostname checks; needed for NASes with self-signed certificates.",
                );
                ui.add_space(6.0);
                let allow_resp = ui.checkbox(
                    &mut self.settings.allow_password_file,
                    "Allow plaintext password file fallback",
                );
                if allow_resp.changed() {
                    // Session-only until Save is pressed.
                }
                let _ = allow_resp.on_hover_text(
                    "When the OS keyring is unavailable, store the password in a local file readable only by your user; keep disabled to leave it session-only.",
                );

                // Password storage status (and any keyring error) right below
                // the fallback toggle.
                ui.add_space(6.0);
                ui.colored_label(
                    ui.visuals().weak_text_color(),
                    format!("Password storage: {}", self.store),
                );
                if let Some(err) = &self.keyring_error {
                    ui.colored_label(ERROR_COLOR, format!("Keyring error: {err}"));
                    let lowered = err.to_lowercase();
                    if lowered.contains("platform storage")
                        || lowered.contains("ss error")
                        || lowered.contains("collection")
                        || lowered.contains("object locked")
                    {
                        ui.colored_label(
                            ui.visuals().weak_text_color(),
                            "Hint: the keyring service exposed no collections — this \
                             account's keyring is uninitialized or locked. Initialize it \
                             (Seahorse, or log out and back in) or enable the fallback \
                             toggle above. The password is kept in memory for this session \
                             only.",
                        );
                    }
                }

                ui.add_space(12.0);
                ui.strong("Appearance");
                ui.add_space(2.0);
                if ui.checkbox(&mut self.settings.dark_mode, "Dark mode").changed() {
                    apply_visuals(ctx, self.settings.dark_mode);
                }
                let ui_changed = ui
                    .add(
                        egui::Slider::new(&mut self.settings.ui_font_size, 10.0..=22.0)
                            .text("UI text"),
                    )
                    .changed();
                let table_changed = ui
                    .add(
                        egui::Slider::new(&mut self.settings.table_font_size, 8.0..=18.0)
                            .text("Table text"),
                    )
                    .changed();
                if ui_changed || table_changed {
                    apply_font_sizes(ctx, self.settings.ui_font_size);
                }


                if let Some((note, is_error)) = &self.save_note {
                    let color = if *is_error {
                        ERROR_COLOR
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.add_space(8.0);
                    ui.colored_label(color, note);
                }
                ui.add_space(12.0);
                let btn_h = self.settings.ui_font_size * 1.2
                    + 2.0 * ui.spacing().button_padding.y
                    + 2.0;
                ui.horizontal(|ui| {
                    if ui
                        .add_sized(egui::vec2(100.0, btn_h), egui::Button::new("Save"))
                        .clicked()
                    {
                        do_save = true;
                    }
                    if ui
                        .add_sized(egui::vec2(100.0, btn_h), egui::Button::new("Close"))
                        .clicked()
                    {
                        close = true;
                    }
                });
                ui.add_space(6.0);
                ui.colored_label(
                    ui.visuals().weak_text_color(),
                    format!("Build {APP_BUILD}"),
                );
            });

        if close {
            self.settings_open = false;
        }
        if do_save {
            self.apply_settings();
        }
    }

    // ----- main screen ------------------------------------------------------

    fn main_screen(&mut self, ui: &mut egui::Ui) {
        let mut button_pressed = false;
        let mut clicked_path: Option<String> = None;

        // ----- search bar -----
        egui::Panel::top("search_bar").show(ui, |ui| {
            ui.add_space(16.0); // top margin below the window border
            // Exact sizes everywhere: field, Search and gear share one height
            // and the widths sum to the available width, so the gear lands
            // flush with the row's right edge — aligned with the table below.
            // (No ui::with_layout here: it mis-sizes Panel::top in 0.38.)
            ui.horizontal(|ui| {
                let fs = self.settings.ui_font_size;
                // Match the natural button height (line + padding + stroke).
                let btn_h = fs * 1.2 + 2.0 * ui.spacing().button_padding.y + 2.0;
                let search_w = 40.0 + 4.0 * fs;
                let gear_w = btn_h;
                let spinner_w = if self.searching { 24.0 } else { 0.0 };
                let spacing = ui.spacing().item_spacing.x;
                let n_spacings = if self.searching { 3 } else { 2 };
                let field_w = (ui.available_width()
                    - (search_w + gear_w + spinner_w + n_spacings as f32 * spacing))
                    .max(120.0);
                let field_resp = ui.add_sized(
                    egui::vec2(field_w, btn_h),
                    egui::TextEdit::singleline(&mut self.query).hint_text("Search for files..."),
                );
                // Start with the cursor in the search field, and hand focus
                // back after every finished search so retyping needs no
                // click. Keep re-requesting until the field actually holds
                // focus (bounded), so a single dropped request can never
                // leave the field unfocused at start-up. Never while the
                // settings window is open.
                let field_id = field_resp.id;
                let field_focused = ui.memory(|m| m.focused()) == Some(field_id);
                let os_focused = ui.input(|i| i.focused);
                // A window manager may focus us late (some compositors defer it): every
                // false→true edge restarts the retry budget.
                if os_focused && !self.prev_os_focused {
                    self.focus_wait = 0;
                }
                self.prev_os_focused = os_focused;
                if field_focused {
                    self.focus_wait = 0;
                } else if !self.settings_open {
                    // The budget must not run out while the window manager has
                    // not given us focus yet (some compositors focus the new
                    // window late or never until asked); once the OS window is
                    // focused, a bounded budget keeps us from stealing focus
                    // from user clicks.
                    let limit = if os_focused { 60 } else { 100_000 };
                    if self.focus_wait < limit {
                        field_resp.request_focus();
                        self.focus_wait += 1;
                        if !os_focused && (self.focus_wait == 1 || self.focus_wait % 60 == 1) {
                            // Ask the window manager to activate our window.
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                        }
                    }
                }

                // Esc clears the search text and keeps (or regains) focus in
                // the field.
                if !self.settings_open
                    && ui.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    self.query.clear();
                    self.focus_wait = 0;
                }

                // Little "x" at the field's right edge: clears the query.
                if !self.query.is_empty() {
                    let s = fs + 10.0;
                    let x_rect = egui::Rect::from_min_size(
                        egui::pos2(
                            field_resp.rect.right() - s - 4.0,
                            field_resp.rect.center().y - s / 2.0,
                        ),
                        egui::vec2(s, s),
                    );
                    let x_resp = ui.place(
                        x_rect,
                        egui::Button::new(
                            egui::RichText::new('×').size(fs + 4.0).color(
                                ui.visuals().weak_text_color(),
                            ),
                        )
                        .frame(false),
                    );
                    // The field underneath sets an I-beam on hover; override
                    // it so the x shows the same cursor as every other
                    // button (the platform default arrow).
                    if x_resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
                    }
                    if x_resp.clicked() {
                        self.query.clear();
                        self.focus_wait = 0;
                    }
                }

                let mut search_resp: Option<egui::Response> = None;
                ui.add_enabled_ui(self.can_search(), |ui| {
                    search_resp = Some(ui.add_sized(
                        egui::vec2(search_w, btn_h),
                        egui::Button::new(if self.searching { "Searching…" } else { "Search" }),
                    ));
                });
                if search_resp.is_some_and(|r| r.clicked()) {
                    button_pressed = true;
                }
                if self.searching {
                    ui.add(egui::Spinner::new().size(16.0));
                }

                // Glyph at the same size as the button text: equal natural
                // frame heights for field, Search and gear.
                let gear_resp = ui.add_sized(
                    egui::vec2(gear_w, btn_h),
                    egui::Button::new(egui::RichText::new(GEAR).size(fs)),
                );
                if gear_resp.clicked() {
                    self.settings_open = true;
                }
            });

            // File-type radio group below the search bar, with the status
            // message on the same line, right-aligned: the status galley is
            // measured and an exact spacer inserted. When the line is too
            // narrow the status drops to its own line instead of colliding.
            ui.add_space(4.0);
            let status_opt: Option<(String, egui::Color32)> =
                if !self.can_search() && self.status.is_none() {
                    Some((
                        "Configure the connection with the gear icon to enable search."
                            .to_string(),
                        ui.visuals().weak_text_color(),
                    ))
                } else if let Some((text, is_error)) = &self.status {
                    Some((
                        text.clone(),
                        if *is_error {
                            ERROR_COLOR
                        } else {
                            ui.visuals().hyperlink_color
                        },
                    ))
                } else {
                    None
                };

            let mut fell_back = false;
            ui.horizontal(|ui| {
                let avail0 = ui.available_width();
                let w_radio = ui
                    .horizontal(|ui| {
                        ui.label("File type");
                        for (value, label) in FileType::OPTIONS {
                            ui.radio_value(&mut self.file_type, value, label);
                        }
                    })
                    .response
                    .rect
                    .width();
                if let Some((text, color)) = &status_opt {
                    let w_status = measure_text_width(ui, text, self.settings.ui_font_size);
                    // Keep RIGHT_MARGIN clear of the right edge so the status
                    // lines up like the table's scrollbar column below.
                    let gap = avail0 - w_radio - w_status - 8.0 - RIGHT_MARGIN;
                    if gap >= 0.0 {
                        ui.add_space(gap);
                        ui.colored_label(*color, text);
                    } else {
                        fell_back = true;
                    }
                }
            });
            if fell_back {
                if let Some((text, color)) = &status_opt {
                    ui.add_space(4.0);
                    ui.colored_label(*color, text);
                }
            }
            ui.add_space(4.0);
        });

        let enter_pressed = ui.ctx().input(|i| i.key_pressed(egui::Key::Enter));

        // ----- results table -----
        let table_size = self.settings.table_font_size;
        egui::CentralPanel::default_margins().show(ui, |ui| {
            if !self.searched {
                ui.vertical_centered(|ui| {
                    ui.add_space(96.0);
                    ui.colored_label(
                        ui.visuals().weak_text_color(),
                        "Type a search phrase and press Enter.",
                    );
                });
                return;
            }
            if self.items.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(96.0);
                    ui.colored_label(ui.visuals().weak_text_color(), "No results found.");
                });
                return;
            }

            // Hand-rolled striped rows instead of egui_extras' TableBuilder:
            // its body always clips to the allocated width, so horizontal
            // overflow never reaches an outer scroll area. Plain rows inside
            // ScrollArea::both() make the horizontal bar appear exactly when
            // the columns' minimum widths no longer fit the window.
            // Split: File name 40 %, Path 60 % of the remainder, fixed Size.
            const MIN_COL_W: f32 = 260.0;
            const SIZE_W: f32 = 90.0;
            // two 2px inter-column gaps
            const SEP_OVERHEAD: f32 = 4.0;
            let avail = ui.available_width();
            let rest = (avail - SIZE_W - SEP_OVERHEAD).max(2.0 * MIN_COL_W);
            // File name and Path get equal widths.
            let file_w = (rest * 0.5).max(MIN_COL_W);
            let path_w = file_w;
            let row_h = table_size + 2.0;
            let stripe = ui.visuals().faint_bg_color;
            let pad = egui::Margin::symmetric(6, 5);
            // Opaque rule colour so overlapping segment ends never seam.
            let rule_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
            // Sticky header (outside the vertical scroll) inside a shared
            // horizontal scroll area: columns stay aligned, header stays put.
            // Clicking a header cycles unsorted → asc → desc → unsorted.
            egui::ScrollArea::horizontal()
                .id_salt("results_h")
                .show(ui, |ui| {
                    egui::Frame::NONE.inner_margin(pad).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for (col, (label, width)) in
                                [("File name", file_w), ("Path", path_w), ("Size", SIZE_W)]
                                    .into_iter()
                                    .enumerate()
                            {
                                let label_text = match self.sort_col {
                                    Some(c) if c == col => format!(
                                        "{label}{}",
                                        if self.sort_desc { " ▼" } else { " ▲" }
                                    ),
                                    _ => label.to_string(),
                                };
                                let rt =
                                    egui::RichText::new(label_text).strong().size(table_size);
                                let resp = ui.add_sized(
                                    egui::vec2(width, row_h),
                                    egui::Button::new(rt).frame(false),
                                );
                                if resp.clicked() {
                                    match self.sort_col {
                                        None => {
                                            self.sort_col = Some(col);
                                            self.sort_desc = false;
                                        }
                                        Some(c) if c == col => {
                                            if self.sort_desc {
                                                self.sort_col = None;
                                            } else {
                                                self.sort_desc = true;
                                            }
                                        }
                                        Some(_) => {
                                            self.sort_col = Some(col);
                                            self.sort_desc = false;
                                        }
                                    }
                                }
                            }
                        });
                        // Column rules across the header row; extended past
                        // the header/rows seam so they read as continuous.
                        let hr = ui.min_rect();
                        let rule = egui::Stroke::new(1.0, rule_color);
                        let b1 = hr.left() + file_w + 1.0;
                        let b2 = b1 + path_w + 1.0;
                        let yr = egui::Rangef {
                            min: hr.top(),
                            max: hr.bottom() + 8.0,
                        };
                        ui.painter().vline(b1, yr, rule.clone());
                        ui.painter().vline(b2, yr, rule);
                    });
                    ui.separator();

                    // View order: sorted index copy when a column is active.
                    let mut order: Vec<usize> = (0..self.items.len()).collect();
                    if let Some(col) = self.sort_col {
                        order.sort_by(|a, b| {
                            let ord = match col {
                                0 => self.items[*a].title.cmp(&self.items[*b].title),
                                1 => self.items[*a].arg.cmp(&self.items[*b].arg),
                                _ => self
                                    .items[*a]
                                    .size
                                    .unwrap_or(0)
                                    .cmp(&self.items[*b].size.unwrap_or(0)),
                            };
                            if self.sort_desc { ord.reverse() } else { ord }
                        });
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("results_v")
                        .show(ui, |ui| {
                            for (idx, i) in order.iter().enumerate() {
                                let item = &self.items[*i];
                                let mut frame = egui::Frame::NONE.inner_margin(pad);
                                if idx % 2 == 1 {
                                    frame = frame.fill(stripe);
                                }
                                let resp = frame
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 2.0;
                                            let size_txt = item
                                                .size
                                                .map(human_size)
                                                .unwrap_or_default();
                                            // Path column shows the directory
                                            // only; the file name lives in the
                                            // first column (and in the copied
                                            // full path).
                                            let dir_part = item
                                                .arg
                                                .rsplit_once('/')
                                                .map_or(item.arg.as_str(), |(d, _)| d);
                                            ui.add_sized(
                                                egui::vec2(file_w, row_h),
                                                CellLabel {
                                                    rt: egui::RichText::new(&item.title)
                                                        .size(table_size),
                                                    full: item.title.clone(),
                                                },
                                            );
                                            ui.add_sized(
                                                egui::vec2(path_w, row_h),
                                                CellLabel {
                                                    rt: egui::RichText::new(dir_part)
                                                        .size(table_size),
                                                    full: dir_part.to_string(),
                                                },
                                            );
                                            ui.add_sized(
                                                egui::vec2(SIZE_W, row_h),
                                                CellLabel {
                                                    rt: egui::RichText::new(size_txt.clone())
                                                        .size(table_size),
                                                    full: size_txt,
                                                },
                                            );
                                        });
                                    })
                                    .response;
                                if resp.clicked() {
                                    clicked_path = Some(item.arg.clone());
                                }
                            }
                            // Column rules across the whole rows content
                            // (they scroll with it); extended up over the
                            // seam to meet the header rules seamlessly.
                            let rr = ui.min_rect();
                            let rule = egui::Stroke::new(1.0, rule_color);
                            let b1 = rr.left() + 6.0 + file_w + 1.0;
                            let b2 = b1 + path_w + 1.0;
                            let yr = egui::Rangef {
                                min: rr.top() - 8.0,
                                max: rr.bottom(),
                            };
                            ui.painter().vline(b1, yr, rule.clone());
                            ui.painter().vline(b2, yr, rule);
                        });
                });
        });

        // A category alone ("category: Videos") is a valid search too.
        if (button_pressed || enter_pressed) && self.can_search() {
            let q = build_query(&self.query, self.file_type);
            if !q.is_empty() && !self.searching {
                self.start_search(q);
            }
        }
        if let Some(path) = clicked_path {
            ui.ctx().copy_text(path);
            self.status = Some(("Path copied to clipboard".to_string(), false));
        }
    }
}

impl eframe::App for QsirchApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // AltGr reaches egui as a logical Enter key (winit/X11 quirk), which
        // makes the search field surrender focus and would fire our
        // Enter-means-search. Compensate: suppress that search, restore
        // focus, and insert the characters the widget dropped — exactly at
        // the cursor, with the cursor advanced, like the widget would.
        // Opt-in diagnostic: dump egui's input events (stderr) to identify
        // how a particular session maps unusual keys (e.g. AltGr over remote X),
        // and the query whenever it changes.
        if std::env::var("QSIRCH_DUMP_EVENTS").is_ok() {
            for e in ui.ctx().input(|i| i.events.clone()) {
                eprintln!("EV {e:?}");
            }
            if self.query != self.dumped_query {
                self.dumped_query = self.query.clone();
                eprintln!("QUERY frame={} {:?}", self.frame_no, self.query);
            }
        }

        let ctx = ui.ctx().clone();
        self.frame_no += 1;

        self.poll_messages();

        self.main_screen(ui);
        self.settings_window(&ctx);

        // Keep repainting while a background request is running.
        if self.logging_in || self.searching {
            ui.ctx().request_repaint();
        }
    }
}

// ---------------------------------------------------------------------------

/// Width `text` would occupy in the proportional font at `size` points.
fn measure_text_width(ui: &egui::Ui, text: &str, size: f32) -> f32 {
    let font_id = egui::FontId::new(size, egui::FontFamily::Proportional);
    ui.ctx()
        .fonts_mut(|f| f.layout_no_wrap(text.to_string(), font_id, egui::Color32::WHITE))
        .size()
        .x
}

/// Rescale every text style so the Body style matches `ui_size` points.
/// Idempotent: styles are rebuilt from the defaults before scaling.
fn apply_font_sizes(ctx: &egui::Context, ui_size: f32) {
    let base = egui::style::default_text_styles()
        .get(&egui::TextStyle::Body)
        .map(|font_id| font_id.size)
        .unwrap_or(13.0);
    let ratio = ui_size / base;
    ctx.all_styles_mut(|style| {
        style.text_styles = egui::style::default_text_styles();
        for font_id in style.text_styles.values_mut() {
            font_id.size = (font_id.size * ratio).round();
        }
        // Window titles use Heading; pin it to the body size so the settings
        // window title matches the main window's text size.
        if let Some(body_size) = style
            .text_styles
            .get(&egui::TextStyle::Body)
            .map(|f| f.size)
        {
            if let Some(head) = style.text_styles.get_mut(&egui::TextStyle::Heading) {
                head.size = body_size;
            }
        }
    });
}

/// Inter (latin + latin-ext for the Polish diacritics), first in the
/// Proportional family; egui's defaults stay as fallbacks.
fn setup_custom_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "inter".to_owned(),
        egui::FontData::from_static(include_bytes!("../assets/inter-regular.ttf")).into(),
    );
    fonts.font_data.insert(
        "inter-ext".to_owned(),
        egui::FontData::from_static(include_bytes!("../assets/inter-latin-ext.ttf")).into(),
    );
    let proportional = fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    proportional.insert(0, "inter-ext".to_owned());
    proportional.insert(0, "inter".to_owned());
    ctx.set_fonts(fonts);
}

/// Breathing room between widgets and inside buttons. Colours and rounding
/// live on `Visuals`, so they are applied per theme in `apply_visuals`.
fn setup_custom_style(ctx: &egui::Context) {
    // Spacing is theme-independent; 0.38 keeps one Style per theme.
    let tweak = |style: &mut egui::Style| {
        style.spacing.item_spacing = egui::vec2(10.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        style.spacing.window_margin = egui::Margin::same(10);
    };
    ctx.style_mut_of(egui::Theme::Dark, tweak);
    ctx.style_mut_of(egui::Theme::Light, tweak);
}

/// Magnifying-glass app icon, rasterised in code (64×64, 4×4 supersampled),
/// brand blue so it reads on both dark and light title bars.
fn magnifier_icon() -> egui::IconData {
    const N: u32 = 64;
    const SS: u32 = 4;
    let mut rgba = vec![0u8; (N * N * 4) as usize];
    for y in 0..N {
        for x in 0..N {
            let mut cov = 0.0f32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let px = x as f32 + (sx as f32 + 0.5) / SS as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / SS as f32;
                    // Lens ring: centre (26, 26), radius 13, wall 5.
                    let d_ring =
                        (((px - 26.0).powi(2) + (py - 26.0).powi(2)).sqrt() - 13.0).abs();
                    // Handle: segment (36.5, 36.5) → (52, 52), width 7.
                    // Starts outside the lens hole so the round cap cannot
                    // poke into it.
                    let t = (((px - 36.5) * 15.5 + (py - 36.5) * 15.5) / (15.5 * 15.5 * 2.0))
                        .clamp(0.0, 1.0);
                    let d_handle =
                        ((px - 36.5 - t * 15.5).powi(2) + (py - 36.5 - t * 15.5).powi(2)).sqrt();
                    if d_ring <= 2.5 || d_handle <= 3.5 {
                        cov += 1.0;
                    }
                }
            }
            let alpha = (cov / (SS * SS) as f32 * 255.0).round() as u8;
            let i = ((y * N + x) * 4) as usize;
            rgba[i] = 47;
            rgba[i + 1] = 111;
            rgba[i + 2] = 235;
            rgba[i + 3] = alpha;
        }
    }
    egui::IconData {
        rgba,
        width: N,
        height: N,
    }
}

fn apply_visuals(ctx: &egui::Context, dark: bool) {
    ctx.set_theme(if dark {
        egui::ThemePreference::Dark
    } else {
        egui::ThemePreference::Light
    });
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.selection.bg_fill = egui::Color32::from_rgb(47, 111, 235);

    // Soft, borderless widgets on a slightly deeper background.
    if dark {
        let fill = egui::Color32::from_rgb(24, 24, 27);
        visuals.window_fill = fill;
        visuals.panel_fill = fill;
        visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(39, 39, 42);
        visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(63, 63, 70);
        visuals.widgets.active.bg_fill = egui::Color32::from_rgb(82, 82, 91);
    } else {
        let fill = egui::Color32::from_rgb(250, 250, 250);
        visuals.window_fill = fill;
        visuals.panel_fill = fill;
        visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(228, 228, 231);
        visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(212, 212, 216);
        visuals.widgets.active.bg_fill = egui::Color32::from_rgb(199, 199, 204);
    }
    let radius = egui::CornerRadius::same(8);
    visuals.widgets.noninteractive.corner_radius = radius;
    visuals.widgets.inactive.corner_radius = radius;
    visuals.widgets.hovered.corner_radius = radius;
    visuals.widgets.active.corner_radius = radius;
    visuals.window_corner_radius = egui::CornerRadius::same(10);
    visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
    visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
    ctx.set_visuals(visuals);
}

fn main() -> eframe::Result {
    let args = parse_args();
    let (tx, rx) = mpsc::channel();
    let mut app = QsirchApp::new(args, tx, rx);

    // Fully configured (stored settings or command line)? Sign in right away
    // so the first search is instant.
    if app.can_search() {
        app.start_login();
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1024.0, 640.0])
            // 560 px keeps the radio group and a typical status message on
            // one line (no collision) at normal font sizes, while staying
            // narrow enough for the table's horizontal scrollbar to kick in.
            .with_min_inner_size([560.0, 360.0])
            .with_title("Qsirch search")
            .with_icon(magnifier_icon()),
        ..Default::default()
    };

    eframe::run_native(
        "Qsirch search",
        options,
        Box::new(move |cc| {
            // One-time setup at start-up, not per frame.
            setup_custom_fonts(&cc.egui_ctx);
            setup_custom_style(&cc.egui_ctx);
            apply_visuals(&cc.egui_ctx, app.settings.dark_mode);
            apply_font_sizes(&cc.egui_ctx, app.settings.ui_font_size);
            Ok(Box::new(app))
        }),
    )
}
#[cfg(test)]
mod tests {
    use super::{build_query, FileType};

    #[test]
    fn all_adds_nothing() {
        assert_eq!(build_query("rodzinka", FileType::All), "rodzinka");
        assert_eq!(build_query("  ", FileType::All), "");
    }

    #[test]
    fn category_appended_invisibly() {
        // Exact shape verified live against the NAS: "category:" glued to a
        // capitalised value; Qsirch ignores anything else.
        assert_eq!(
            build_query("rodzinka", FileType::Videos),
            "rodzinka category:Videos"
        );
        assert_eq!(
            build_query("rodzinka", FileType::Documents),
            "rodzinka category:Documents"
        );
        // A category alone is a valid search, too.
        assert_eq!(build_query("", FileType::Images), "category:Images");
    }
}
