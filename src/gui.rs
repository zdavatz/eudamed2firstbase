//! Cross-platform GUI (Windows + macOS) using egui/eframe.
//! Provides SRN input, credentials, and a one-click download & convert & push pipeline.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui;

use crate::download::{self, DownloadConfig, DownloadEvent, DownloadProgress};
use crate::{installer, update};

/// Live progress for the in-app GitHub updater, shared between the
/// install worker thread and the UI's banner renderer.
#[derive(Clone, Default)]
struct InstallProgress {
    /// 0.0–1.0 download fraction; 0.0 means "indeterminate / no length yet".
    fraction: f32,
    /// Current phase label (Downloading / Mounting / Staging / …).
    phase: String,
    /// Extra detail line (e.g. "12.3 / 41.0 MB").
    detail: String,
}

fn settings_path() -> PathBuf {
    download::app_data_dir().join("settings.json")
}

/// Pasted GTIN worklist of the GUI, one GTIN per line.
fn gtins_path() -> PathBuf {
    download::app_data_dir().join("gtins_gui.txt")
}

fn load_gtins() -> Vec<String> {
    std::fs::read_to_string(gtins_path())
        .map(|s| parse_gtins(&s).0)
        .unwrap_or_default()
}

fn save_gtins(gtins: &[String]) {
    let mut body = gtins.join("\n");
    if !body.is_empty() {
        body.push('\n');
    }
    let _ = std::fs::write(gtins_path(), body);
}

/// GTINs from pasted text: every run of 8-14 digits (any separator — lines,
/// spaces, commas, tabs from a spreadsheet column), left-padded to 14 digits
/// like EUDAMED's primaryDi, de-duplicated in paste order. Returns the GTINs and
/// the number of tokens that were not a GTIN (e.g. a header cell).
pub fn parse_gtins(text: &str) -> (Vec<String>, usize) {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut ignored = 0usize;
    for tok in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let tok = tok.trim_matches(|c: char| c == '"' || c == '\'');
        if tok.is_empty() {
            continue;
        }
        if tok.len() >= 8 && tok.len() <= 14 && tok.bytes().all(|b| b.is_ascii_digit()) {
            let g = format!("{:0>14}", tok);
            if seen.insert(g.clone()) {
                out.push(g);
            }
        } else {
            ignored += 1;
        }
    }
    (out, ignored)
}
fn logs_dir() -> PathBuf {
    download::app_data_dir().join("logs")
}

/// Messages from the worker thread to the GUI.
enum WorkerMsg {
    Log(String),
    Progress {
        step: String,
        detail: String,
    },
    Done {
        ok: bool,
        summary: String,
    },
    /// Raw Baileys QR string — GUI renders it as an image in a modal.
    QrCode(String),
    /// Live download progress for the status bar (phase, done, total).
    DownloadStatus {
        phase: String,
        done: usize,
        total: usize,
    },
}

/// Target system for push.
#[derive(Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
enum PushTarget {
    #[default]
    Firstbase,
    Swissdamed,
}

/// Environment for the GS1 firstbase Catalogue Item API.
#[derive(Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum FirstbaseEnv {
    #[default]
    Test,
    Production,
}

impl FirstbaseEnv {
    /// Base URL for the Catalogue Item API.
    pub fn api_base(&self) -> &'static str {
        match self {
            FirstbaseEnv::Test => "https://test-webapi-firstbase.gs1.ch:5443",
            FirstbaseEnv::Production => "https://webapi-firstbase.gs1.ch",
        }
    }
}

/// Persistent state saved between sessions.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub srns: String,
    /// GTIN worklist pasted into the GUI (v1.0.113). Kept out of settings.json
    /// (it can hold 28'000+ entries); persisted in `gtins_gui.txt`.
    #[serde(skip)]
    pub gtins: Vec<String>,
    pub limit: String,
    #[serde(default)]
    pub push_target: PushTarget,
    // GS1 firstbase credentials
    #[serde(default)]
    pub firstbase_email: String,
    #[serde(default)]
    pub firstbase_password: String,
    #[serde(default)]
    pub publish_to_gln: String,
    #[serde(default)]
    pub provider_gln: String,
    #[serde(default)]
    pub firstbase_env: FirstbaseEnv,
    // Swissdamed credentials
    #[serde(default)]
    pub swissdamed_client_id: String,
    #[serde(default)]
    pub swissdamed_client_secret: String,
    #[serde(default)]
    pub swissdamed_base_url: String,
    pub dry_run: bool,
    // WhatsApp: JID of the group/user to send logs to.
    #[serde(default)]
    pub whatsapp_jid: String,
}

impl Settings {
    /// Load the persisted settings.
    ///
    /// Never silently discards a settings file. The old implementation collapsed
    /// every failure (unreadable file, half-written file, a field a different
    /// build wrote) into `unwrap_or_default()`, i.e. it started with empty
    /// credentials and then overwrote the file on the next auto-save — the
    /// credentials were gone without a trace. Now a file that cannot be parsed
    /// is preserved as `settings.json.corrupt-<ts>` and reported in the log.
    fn load() -> (Self, Vec<String>) {
        let path = settings_path();
        let mut notes = Vec::new();
        if !path.exists() {
            notes.push(format!(
                "No settings file yet — it will be created at {}",
                path.display()
            ));
            return (Self::default(), notes);
        }
        let raw = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                notes.push(format!(
                    "WARNING: could not read {}: {} — starting with empty settings.",
                    path.display(),
                    e
                ));
                return (Self::default(), notes);
            }
        };
        match serde_json::from_str::<Settings>(&raw) {
            Ok(s) => {
                notes.push(format!("Settings loaded from {}", path.display()));
                (s, notes)
            }
            Err(e) => {
                let backup = path.with_file_name(format!(
                    "settings.json.corrupt-{}",
                    chrono::Local::now().format("%Y%m%d_%H%M%S")
                ));
                let kept = std::fs::copy(&path, &backup).is_ok();
                notes.push(format!(
                    "WARNING: {} could not be parsed ({}). {} Please re-enter your credentials.",
                    path.display(),
                    e,
                    if kept {
                        format!("A copy was kept as {}.", backup.display())
                    } else {
                        String::new()
                    }
                ));
                (Self::default(), notes)
            }
        }
    }

    /// Persist the settings atomically (temp file + rename).
    ///
    /// `fs::write` truncates first, so a crash / killed process (e.g. during an
    /// uninstall-reinstall) could leave a half-written `settings.json` that no
    /// longer parses — which used to mean "all credentials lost". A rename is
    /// atomic on every platform we ship (and replaces the target on Windows).
    fn save(&self) -> std::io::Result<()> {
        let path = settings_path();
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_file_name("settings.json.tmp");
        std::fs::write(&tmp, json.as_bytes())?;
        std::fs::rename(&tmp, &path)
    }
}

/// Persist `settings`, returning a log line when the write failed.
///
/// Free function (not an `&mut self` method) so it can be called from the
/// message-pump block, which already holds a field borrow of `self.rx`.
fn save_settings_to_disk(settings: &Settings) -> Option<String> {
    match settings.save() {
        Ok(()) => None,
        Err(e) => Some(format!(
            "WARNING: settings could NOT be saved to {}: {} — credentials will be gone on the next start.",
            settings_path().display(),
            e
        )),
    }
}

pub struct App {
    settings: Settings,
    last_saved_settings: String,
    log_lines: Vec<String>,
    running: bool,
    rx: Option<mpsc::Receiver<WorkerMsg>>,
    show_credentials: bool,
    icon_texture: Option<egui::TextureHandle>,
    /// Size of the settings panel, draggable splitter
    split_size: f32,
    /// true = horizontal (left/right), false = vertical (top/bottom)
    horizontal_split: bool,
    /// Pipeline mode: 0=full, 1=skip download (all files), 2=SRN filter only (no download)
    pipeline_mode: u8,
    /// If Some, an error dialog is shown with this message.
    error_dialog: Option<String>,
    /// Live download progress (phase, done, total) for the status bar.
    download_status: Option<(String, usize, usize)>,
    /// Live QR code from a WhatsApp pairing session (rendered as an egui texture).
    qr_texture: Option<egui::TextureHandle>,
    /// Raw QR data last received — kept so we can redraw without regenerating.
    qr_data: Option<String>,

    // --- GitHub in-app updater ---
    /// Receiver for the one-shot startup update check.
    update_rx: Option<mpsc::Receiver<Option<update::UpdateInfo>>>,
    /// The newest GitHub release found to be newer than the running build.
    update_info: Option<update::UpdateInfo>,
    /// User dismissed the update banner this session.
    update_dismissed: bool,
    /// Set when the run log reports that the EUDAMED datalake API does not
    /// answer; shown as a red banner until the next run starts.
    datalake_warning: Option<String>,
    /// Receiver for in-app install events (download/swap progress).
    install_rx: Option<mpsc::Receiver<installer::InstallEvent>>,
    /// True while the in-app update is downloading/swapping.
    installing: bool,
    /// Last install failure message (shown in the banner).
    install_error: Option<String>,
    /// Shared download/swap progress for the banner.
    install_progress: Arc<Mutex<InstallProgress>>,
    /// Paste target of the GTIN field; parsed into `settings.gtins` and cleared
    /// in the same frame, so 28'000 pasted lines never stay in a text widget.
    gtin_paste: String,
    /// Result line of the last paste ("+N GTINs, M ignored").
    gtin_note: String,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Light theme: white background, black text
        cc.egui_ctx.set_visuals(egui::Visuals::light());

        let (mut settings, mut settings_notes) = Settings::load();

        // Env vars override saved credentials
        if let Ok(v) = std::env::var("FIRSTBASE_EMAIL") {
            if !v.is_empty() {
                settings.firstbase_email = v;
            }
        }
        if let Ok(v) = std::env::var("FIRSTBASE_PASSWORD") {
            if !v.is_empty() {
                settings.firstbase_password = v;
            }
        }
        if settings.provider_gln.is_empty() || settings.publish_to_gln.is_empty() {
            // Fall back to the GLNs defined in config.toml rather than hardcoded values.
            // Both are filled: a fresh install (or a lost settings.json) used to leave
            // "Publish To GLN" empty while "Provider GLN" was auto-filled, so every push
            // failed with "Cannot push: Publish To GLN not set" — a field the user has no
            // reason to know about.
            let config_path = download::app_data_dir().join("config.toml");
            let config_path = if config_path.exists() {
                config_path
            } else {
                std::path::PathBuf::from("config.toml")
            };
            if let Ok(cfg) = crate::config::load_config(&config_path) {
                if settings.provider_gln.is_empty() {
                    settings.provider_gln = cfg.provider.gln;
                }
                if settings.publish_to_gln.is_empty() {
                    settings.publish_to_gln = cfg.provider.publish_gln;
                }
            }
        }
        if let Ok(v) = std::env::var("FIRSTBASE_PUBLISH_GLN") {
            if !v.is_empty() {
                settings.publish_to_gln = v;
            }
        }
        // Swissdamed env vars
        if let Ok(v) = std::env::var("SWISSDAMED_CLIENT_ID") {
            if !v.is_empty() {
                settings.swissdamed_client_id = v;
            }
        }
        if let Ok(v) = std::env::var("SWISSDAMED_CLIENT_SECRET") {
            if !v.is_empty() {
                settings.swissdamed_client_secret = v;
            }
        }
        if let Ok(v) = std::env::var("SWISSDAMED_BASE_URL") {
            if !v.is_empty() {
                settings.swissdamed_base_url = v;
            }
        }
        if settings.swissdamed_base_url.is_empty() {
            settings.swissdamed_base_url = "https://playground.swissdamed.ch".to_string();
        }

        let last_saved = serde_json::to_string(&settings).unwrap_or_default();
        settings_notes.push(format!(
            "Data directory: {}",
            download::app_data_dir().display()
        ));
        settings.gtins = load_gtins();
        if !settings.gtins.is_empty() {
            settings_notes.push(format!(
                "{} GTIN(s) loaded from {}",
                settings.gtins.len(),
                gtins_path().display()
            ));
        }
        App {
            settings,
            last_saved_settings: last_saved,
            log_lines: settings_notes,
            running: false,
            rx: None,
            show_credentials: false,
            icon_texture: None,
            split_size: 300.0,
            horizontal_split: false,
            pipeline_mode: 0,
            error_dialog: None,
            download_status: None,
            qr_texture: None,
            qr_data: None,
            update_rx: Some(spawn_update_check()),
            update_info: None,
            update_dismissed: false,
            datalake_warning: None,
            install_rx: None,
            installing: false,
            install_error: None,
            install_progress: Arc::new(Mutex::new(InstallProgress::default())),
            gtin_paste: String::new(),
            gtin_note: String::new(),
        }
    }

    /// GTIN field: paste any list (lines, spreadsheet column, comma separated);
    /// it is parsed into `settings.gtins` at once and the field is cleared.
    fn gtin_input_ui(&mut self, ui: &mut egui::Ui) {
        ui.label("GTINs (paste a list — any separator):");
        let resp = ui.add(
            egui::TextEdit::multiline(&mut self.gtin_paste)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text("04034342117337\n04034342368890"),
        );
        if resp.changed() && !self.gtin_paste.trim().is_empty() {
            let (new, ignored) = parse_gtins(&self.gtin_paste);
            let mut have: std::collections::HashSet<String> =
                self.settings.gtins.iter().cloned().collect();
            let before = self.settings.gtins.len();
            for g in new {
                if have.insert(g.clone()) {
                    self.settings.gtins.push(g);
                }
            }
            let added = self.settings.gtins.len() - before;
            self.gtin_note = if ignored > 0 {
                format!(
                    "+{} GTIN(s), {} entry/entries ignored (not 8-14 digits)",
                    added, ignored
                )
            } else {
                format!("+{} GTIN(s)", added)
            };
            self.gtin_paste.clear();
            save_gtins(&self.settings.gtins);
        }
        ui.horizontal(|ui| {
            ui.label(format!("{} GTIN(s) loaded", self.settings.gtins.len()));
            if !self.gtin_note.is_empty() {
                ui.label(egui::RichText::new(&self.gtin_note).weak());
            }
            if !self.settings.gtins.is_empty()
                && ui
                    .add_enabled(!self.running, egui::Button::new("Clear GTINs"))
                    .clicked()
            {
                self.settings.gtins.clear();
                self.gtin_note.clear();
                save_gtins(&self.settings.gtins);
            }
        });
    }

    /// Drain the one-shot update-check result and any in-flight install
    /// events. Called once per frame from `update()`.
    fn pump_update_events(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.update_rx {
            if let Ok(result) = rx.try_recv() {
                self.update_rx = None;
                self.update_info = result;
            }
        }

        if let Some(rx) = &self.install_rx {
            let mut done = false;
            let mut closed = false;
            loop {
                match rx.try_recv() {
                    Ok(installer::InstallEvent::Log(s)) => self.log_lines.push(s),
                    Ok(installer::InstallEvent::Phase(p)) => {
                        if let Ok(mut prog) = self.install_progress.lock() {
                            prog.phase = p;
                        }
                    }
                    Ok(installer::InstallEvent::DownloadProgress { bytes, total }) => {
                        if let Ok(mut prog) = self.install_progress.lock() {
                            prog.fraction = if total > 0 {
                                bytes as f32 / total as f32
                            } else {
                                0.0
                            };
                            prog.detail = if total > 0 {
                                format!(
                                    "{:.1} / {:.1} MB",
                                    bytes as f64 / 1_048_576.0,
                                    total as f64 / 1_048_576.0
                                )
                            } else {
                                format!("{:.1} MB", bytes as f64 / 1_048_576.0)
                            };
                        }
                    }
                    Ok(installer::InstallEvent::Done) => {
                        done = true;
                        break;
                    }
                    Ok(installer::InstallEvent::Error(e)) => {
                        self.install_error = Some(e);
                        self.installing = false;
                        closed = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        closed = true;
                        break;
                    }
                }
            }
            if done {
                // The swap helper is detached and waiting for this PID to
                // die. Show "Restarting…" briefly, then exit so the swap
                // + relaunch can run.
                if let Ok(mut prog) = self.install_progress.lock() {
                    prog.phase = "Restarting…".into();
                    prog.detail.clear();
                }
                self.log_lines
                    .push("Update staged — restarting to apply…".to_string());
                if let Some(w) = save_settings_to_disk(&self.settings) {
                    self.log_lines.push(w);
                }
                self.save_log();
                std::thread::sleep(std::time::Duration::from_millis(600));
                std::process::exit(0);
            }
            if closed {
                self.install_rx = None;
            }
            // Keep the banner's progress bar animating.
            if self.installing {
                ctx.request_repaint();
            }
        }
    }

    /// Kick off the in-app update: download the platform artifact, swap
    /// it next to the running binary, and relaunch. Runs on a worker
    /// thread; the banner shows progress.
    fn start_install(&mut self) {
        if self.installing {
            return;
        }
        let Some(info) = self.update_info.clone() else {
            return;
        };
        let Some(download_url) = info.download_url.clone() else {
            self.install_error =
                Some("This release has no artifact for the current platform yet.".into());
            return;
        };
        if !installer::can_in_app_update() {
            self.install_error = Some(
                "In-app update is not supported in this build context (e.g. `cargo run`). \
                 Open the release page to download manually."
                    .into(),
            );
            return;
        }

        self.install_error = None;
        if let Ok(mut p) = self.install_progress.lock() {
            *p = InstallProgress::default();
        }
        let (tx, rx) = mpsc::channel::<installer::InstallEvent>();
        self.install_rx = Some(rx);
        self.installing = true;
        self.log_lines
            .push(format!("Starting in-app update to {}…", info.pretty()));

        thread::spawn(move || {
            if let Err(e) = installer::install(&download_url, tx.clone()) {
                let _ = tx.send(installer::InstallEvent::Error(e));
            }
        });
    }

    /// Render the "update available" banner (and install progress).
    /// Returns nothing; mutates state when the user clicks a button.
    /// Red banner while the EUDAMED datalake API does not answer: the listing
    /// then hangs on timeouts and only cached devices are found.
    fn render_datalake_warning(&mut self, ui: &mut egui::Ui) {
        let Some(msg) = self.datalake_warning.clone() else {
            return;
        };
        egui::Frame::new()
            .fill(egui::Color32::from_rgb(255, 230, 230))
            .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(200, 0, 0)))
            .inner_margin(8.0)
            .corner_radius(4.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(160, 0, 0),
                        "⚠ Die EUDAMED Datalake-API antwortet nicht. Neue oder geänderte Geräte werden nicht gefunden; bitte später erneut versuchen.",
                    )
                    .on_hover_text(msg);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Ausblenden").clicked() {
                            self.datalake_warning = None;
                        }
                    });
                });
            });
    }

    fn render_update_banner(&mut self, ui: &mut egui::Ui) {
        if self.update_dismissed {
            return;
        }
        let Some(info) = self.update_info.clone() else {
            return;
        };
        let can_in_app = info.download_url.is_some() && installer::can_in_app_update();
        egui::Frame::new()
            .fill(egui::Color32::from_rgb(220, 240, 255))
            .stroke(egui::Stroke::new(
                1.0,
                egui::Color32::from_rgb(80, 130, 200),
            ))
            .inner_margin(8.0)
            .corner_radius(4.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(20, 60, 120),
                        format!(
                            "⬆ Neue Version verfügbar: {} (installiert: v{})",
                            info.pretty(),
                            env!("CARGO_PKG_VERSION")
                        ),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !self.installing && ui.button("Ausblenden").clicked() {
                            self.update_dismissed = true;
                        }
                        if can_in_app {
                            let label = if self.installing {
                                "Aktualisiere…"
                            } else {
                                "Jetzt aktualisieren"
                            };
                            let resp = ui.add_enabled(!self.installing, egui::Button::new(label));
                            if resp.clicked() {
                                self.start_install();
                            }
                        } else if ui.button("Release-Seite öffnen").clicked() {
                            let _ = open::that(&info.url);
                        }
                    });
                });
                if self.installing {
                    let p = self
                        .install_progress
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    let bar = if p.fraction > 0.0 {
                        egui::ProgressBar::new(p.fraction)
                            .show_percentage()
                            .animate(true)
                    } else {
                        egui::ProgressBar::new(0.0).animate(true)
                    };
                    let phase_label = if p.phase.is_empty() {
                        "Arbeite…".to_string()
                    } else {
                        p.phase.clone()
                    };
                    ui.add_space(4.0);
                    ui.add(bar.text(phase_label));
                    if !p.detail.is_empty() {
                        ui.label(egui::RichText::new(p.detail).weak().small());
                    }
                }
                if let Some(err) = self.install_error.clone() {
                    ui.add_space(4.0);
                    ui.colored_label(
                        egui::Color32::from_rgb(160, 30, 30),
                        format!("Update fehlgeschlagen: {}", err),
                    );
                }
            });
        ui.add_space(6.0);
    }

    /// Render a download progress bar while a download phase is active, so the
    /// user sees listing/detail/basic advancing (esp. during the now-paced,
    /// rate-limited download that can take a while on large SRN sets).
    fn render_download_status_bar(&self, ui: &mut egui::Ui) {
        if !self.running {
            return;
        }
        if let Some((phase, done, total)) = &self.download_status {
            let frac = if *total > 0 {
                (*done as f32 / *total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            ui.add(
                egui::ProgressBar::new(frac)
                    .text(format!("{}: {}/{}", phase, done, total))
                    .animate(true),
            );
            ui.add_space(2.0);
        }
    }

    fn save_log(&self) {
        if self.log_lines.is_empty() {
            return;
        }
        let log_dir = logs_dir();
        let _ = std::fs::create_dir_all(&log_dir);
        let timestamp = chrono::Local::now().format("%Y-%m-%d_%H%M%S");
        let path = log_dir.join(format!("{}.log", timestamp));
        if let Ok(mut f) = std::fs::File::create(&path) {
            for line in &self.log_lines {
                let _ = writeln!(f, "{}", line);
            }
        }
    }

    /// Find the most recent push-log HTML file across the env subdirs.
    /// Also falls back to loose files in the top-level log/ dir (legacy layout).
    fn latest_push_log() -> Option<PathBuf> {
        let log_root = download::app_data_dir().join("log");
        let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
        let mut scan = |dir: &PathBuf| {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) != Some("html") {
                    continue;
                }
                let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) else {
                    continue;
                };
                match &best {
                    Some((t, _)) if *t >= mtime => {}
                    _ => best = Some((mtime, p)),
                }
            }
        };
        scan(&log_root.join("firstbase_prod"));
        scan(&log_root.join("firstbase_test"));
        scan(&log_root); // legacy un-subdir'd logs
        best.map(|(_, p)| p)
    }

    /// Find the most recent push-log HTML for a specific firstbase environment.
    fn latest_push_log_for(env: &FirstbaseEnv) -> Option<PathBuf> {
        let subdir = match env {
            FirstbaseEnv::Test => "firstbase_test",
            FirstbaseEnv::Production => "firstbase_prod",
        };
        let dir = download::app_data_dir().join("log").join(subdir);
        let entries = std::fs::read_dir(&dir).ok()?;
        let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("html") {
                continue;
            }
            let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) else {
                continue;
            };
            match &best {
                Some((t, _)) if *t >= mtime => {}
                _ => best = Some((mtime, p)),
            }
        }
        best.map(|(_, p)| p)
    }

    /// Send the most recent push-log HTML for a given env via WhatsApp.
    /// If `env` is None, sends the newest across both envs.
    fn send_latest_log_via_whatsapp(&mut self, ctx: egui::Context, env: Option<FirstbaseEnv>) {
        let path = match env.as_ref() {
            Some(e) => Self::latest_push_log_for(e),
            None => Self::latest_push_log(),
        };
        match path {
            Some(p) => {
                let env_tag = match env {
                    Some(FirstbaseEnv::Production) => " [PROD]",
                    Some(FirstbaseEnv::Test) => " [TEST]",
                    None => "",
                };
                let caption = format!(
                    "eudamed2firstbase push log{env_tag} — {}",
                    p.file_name().and_then(|n| n.to_str()).unwrap_or(""),
                );
                self.start_whatsapp_send(ctx, p, caption);
            }
            None => {
                let msg = match env {
                    Some(FirstbaseEnv::Production) => {
                        "WhatsApp: no log/firstbase_prod/*.log.html found."
                    }
                    Some(FirstbaseEnv::Test) => "WhatsApp: no log/firstbase_test/*.log.html found.",
                    None => "WhatsApp: no log/*.log.html found.",
                };
                self.log_lines.push(msg.to_string());
            }
        }
    }

    /// Pair a WhatsApp session from the GUI (no file to send — just surface the QR).
    /// Runs list-groups.mjs, which connects and then prints groups; the QR sentinel
    /// arrives the same way. Used on first run to link a device.
    fn start_whatsapp_pair(&mut self, ctx: egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.running = true;
        self.datalake_warning = None;
        self.log_lines
            .push("WhatsApp: starting pairing session…".to_string());

        let ctx_cb = ctx.clone();
        let tx_cb = tx.clone();
        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::whatsapp::list_groups_streaming(move |ev| {
                    let msg = match ev {
                        crate::whatsapp::WhatsappEvent::Line(l) => {
                            WorkerMsg::Log(format!("  {}", l))
                        }
                        crate::whatsapp::WhatsappEvent::Qr(data) => WorkerMsg::QrCode(data),
                    };
                    let _ = tx_cb.send(msg);
                    ctx_cb.request_repaint();
                })
            }));
            let summary = match result {
                Ok(Ok(())) => (true, "WhatsApp: paired".to_string()),
                Ok(Err(e)) => (false, format!("WhatsApp pairing failed: {}", e)),
                Err(_) => (false, "WhatsApp pairing panicked".to_string()),
            };
            let _ = tx.send(WorkerMsg::Done {
                ok: summary.0,
                summary: summary.1,
            });
            ctx.request_repaint();
        });
    }

    /// Send a file via WhatsApp on a background thread, streaming output to the log.
    fn start_whatsapp_send(&mut self, ctx: egui::Context, file: PathBuf, caption: String) {
        let raw = self.settings.whatsapp_jid.trim().to_string();
        if raw.is_empty() {
            self.log_lines.push(
                "WhatsApp: recipient is empty — enter a phone number or group JID.".to_string(),
            );
            return;
        }
        let jid = crate::whatsapp::normalize_jid(&raw);
        if !file.exists() {
            self.log_lines
                .push(format!("WhatsApp: file not found: {}", file.display()));
            return;
        }

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.running = true;
        self.datalake_warning = None;
        if raw != jid {
            self.log_lines
                .push(format!("WhatsApp: \"{}\" → {}", raw, jid));
        }
        self.log_lines.push(format!(
            "WhatsApp: sending {} to {}...",
            file.display(),
            jid
        ));

        let ctx_cb = ctx.clone();
        let tx_cb = tx.clone();
        thread::spawn(move || {
            let file_str = file.to_string_lossy().into_owned();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::whatsapp::send_streaming(&jid, &file_str, &caption, move |ev| {
                    let msg = match ev {
                        crate::whatsapp::WhatsappEvent::Line(l) => {
                            WorkerMsg::Log(format!("  {}", l))
                        }
                        crate::whatsapp::WhatsappEvent::Qr(data) => WorkerMsg::QrCode(data),
                    };
                    let _ = tx_cb.send(msg);
                    ctx_cb.request_repaint();
                })
            }));
            match result {
                Ok(Ok(())) => {
                    let _ = tx.send(WorkerMsg::Done {
                        ok: true,
                        summary: format!("WhatsApp: sent {}", file.display()),
                    });
                }
                Ok(Err(e)) => {
                    let _ = tx.send(WorkerMsg::Done {
                        ok: false,
                        summary: format!("WhatsApp failed: {}", e),
                    });
                }
                Err(_) => {
                    let _ = tx.send(WorkerMsg::Done {
                        ok: false,
                        summary: "WhatsApp panicked".to_string(),
                    });
                }
            }
            ctx.request_repaint();
        });
    }

    /// Build (or rebuild) the QR texture from raw Baileys data.
    fn update_qr_texture(&mut self, ctx: &egui::Context, data: &str) {
        use qrcode::{EcLevel, QrCode};
        let Ok(code) = QrCode::with_error_correction_level(data.as_bytes(), EcLevel::M) else {
            return;
        };
        // Render to a grayscale module grid, then expand with a quiet zone and
        // scale to a reasonable texture size.
        let modules = code.to_colors();
        let width = code.width();
        let quiet = 4_usize;
        let scale = 8_usize;
        let side = (width + quiet * 2) * scale;
        let mut pixels = vec![255u8; side * side * 4];
        for y in 0..width {
            for x in 0..width {
                let dark = matches!(modules[y * width + x], qrcode::Color::Dark);
                if !dark {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let px = (x + quiet) * scale + dx;
                        let py = (y + quiet) * scale + dy;
                        let i = (py * side + px) * 4;
                        pixels[i] = 0;
                        pixels[i + 1] = 0;
                        pixels[i + 2] = 0;
                        pixels[i + 3] = 255;
                    }
                }
            }
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([side, side], &pixels);
        self.qr_texture =
            Some(ctx.load_texture("whatsapp-qr", image, egui::TextureOptions::NEAREST));
        self.qr_data = Some(data.to_string());
    }

    fn start_pipeline(&mut self, ctx: egui::Context) {
        // Paste artefacts (a trailing space / newline from copying the password
        // out of a mail) make the GS1 token endpoint answer 401, which reads
        // like "the app does not know my password".
        self.settings.firstbase_email = self.settings.firstbase_email.trim().to_string();
        self.settings.firstbase_password = self.settings.firstbase_password.trim().to_string();
        self.settings.provider_gln = self.settings.provider_gln.trim().to_string();
        self.settings.publish_to_gln = self.settings.publish_to_gln.trim().to_string();

        // Fail fast on missing push credentials: the per-mode checks sit in the
        // push step, i.e. AFTER download + convert — Mode 0 only reported a
        // missing field hours into a run.
        if !self.settings.dry_run && matches!(self.settings.push_target, PushTarget::Firstbase) {
            let mut missing: Vec<&str> = Vec::new();
            if self.settings.firstbase_email.is_empty() {
                missing.push("Email");
            }
            if self.settings.firstbase_password.is_empty() {
                missing.push("Password");
            }
            if self.settings.publish_to_gln.is_empty() {
                missing.push("Publish To GLN");
            }
            if !missing.is_empty() {
                self.error_dialog = Some(format!(
                    "Cannot push: {} not set.\n\nOpen the \"GS1 firstbase Credentials\" section and fill in the missing field(s).\n\nSettings file: {}",
                    missing.join(", "),
                    settings_path().display()
                ));
                return;
            }
        }

        if let Some(w) = save_settings_to_disk(&self.settings) {
            self.log_lines.push(w);
        }

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.running = true;
        self.datalake_warning = None;
        self.log_lines.clear();
        self.download_status = None;
        self.log_lines.push("Pipeline started...".to_string());

        let settings = self.settings.clone();
        let pipeline_mode = self.pipeline_mode;

        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_pipeline(settings, tx.clone(), ctx.clone(), pipeline_mode);
            }));
            if let Err(panic_info) = result {
                let msg = if let Some(s) = panic_info.downcast_ref::<String>() {
                    s.clone()
                } else if let Some(s) = panic_info.downcast_ref::<&str>() {
                    s.to_string()
                } else {
                    "Unknown panic".to_string()
                };
                let _ = tx.send(WorkerMsg::Done {
                    ok: false,
                    summary: format!("Pipeline panicked: {}", msg),
                });
                ctx.request_repaint();
            }
        });
    }
}

/// Spawn the one-shot GitHub release check on a worker thread so the UI
/// never blocks on the network. Sends the result (Some when a newer
/// release exists, None otherwise) back over the channel.
fn spawn_update_check() -> mpsc::Receiver<Option<update::UpdateInfo>> {
    let (tx, rx) = mpsc::channel::<Option<update::UpdateInfo>>();
    thread::spawn(move || {
        let _ = tx.send(update::check_latest(env!("CARGO_PKG_VERSION")));
    });
    rx
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = save_settings_to_disk(&self.settings);
        self.save_log();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Drain the GitHub update check + any in-app install events.
        self.pump_update_events(ctx);

        // Drain messages from worker thread
        if let Some(ref rx) = self.rx {
            let mut qr_to_render: Option<String> = None;
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    WorkerMsg::Log(line) => {
                        // First non-QR log line after the QR arrives means pairing
                        // succeeded — close the modal.
                        if self.qr_texture.is_some() && line.trim_start().starts_with("  Connected")
                        {
                            self.qr_texture = None;
                            self.qr_data = None;
                        }
                        if line
                            .trim_start()
                            .starts_with(crate::datalake::NOT_RESPONDING)
                        {
                            self.datalake_warning = Some(line.trim().to_string());
                        }
                        self.log_lines.push(line);
                    }
                    WorkerMsg::Progress { step, detail } => {
                        self.log_lines.push(format!("[{}] {}", step, detail));
                    }
                    WorkerMsg::QrCode(data) => {
                        self.log_lines
                            .push("WhatsApp: QR code received — scan to pair.".to_string());
                        qr_to_render = Some(data);
                    }
                    WorkerMsg::DownloadStatus { phase, done, total } => {
                        self.download_status = Some((phase, done, total));
                    }
                    WorkerMsg::Done { ok, summary } => {
                        self.log_lines.push(String::new());
                        if ok {
                            self.log_lines.push(format!("=== DONE === {}", summary));
                        } else {
                            self.log_lines.push(format!("=== FAILED === {}", summary));
                            // Surface failure in a modal error dialog so the user
                            // cannot miss it (they may not be watching the log).
                            self.error_dialog = Some(summary.clone());
                        }
                        self.running = false;
                        self.download_status = None;
                        self.qr_texture = None;
                        self.qr_data = None;
                        self.save_log();
                        if let Some(w) = save_settings_to_disk(&self.settings) {
                            self.log_lines.push(w);
                        }
                    }
                }
            }
            if let Some(data) = qr_to_render {
                self.update_qr_texture(ctx, &data);
            }
            // Keep repainting while running
            if self.running {
                ctx.request_repaint();
            }
        }

        // --- Everything in CentralPanel with manual splitter ---
        egui::CentralPanel::default().show(ctx, |ui| {
            // Toggle button for split direction + icon top-right
            // Horizontal = settings left, log right (side by side)
            // Vertical = settings top, log bottom (stacked)
            let icon_texture = self.icon_texture.get_or_insert_with(|| {
                let png_bytes = include_bytes!("../assets/icon_256x256.png");
                let color_image = match image::load_from_memory(png_bytes) {
                    Ok(img) => {
                        let img = img.into_rgba8();
                        let size = [img.width() as usize, img.height() as usize];
                        let pixels = img.into_raw();
                        egui::ColorImage::from_rgba_unmultiplied(size, &pixels)
                    }
                    Err(_) => {
                        // Fallback to a 1x1 transparent pixel if the embedded icon fails to decode.
                        egui::ColorImage::from_rgba_unmultiplied([1, 1], &[0u8, 0, 0, 0])
                    }
                };
                ctx.load_texture("app-icon", color_image, egui::TextureOptions::LINEAR)
            });
            ui.horizontal(|ui| {
                if ui.selectable_label(self.horizontal_split, "⬌ Horizontal").clicked() {
                    self.horizontal_split = true;
                    self.split_size = ui.available_width() * 0.4;
                }
                if ui.selectable_label(!self.horizontal_split, "⬍ Vertical").clicked() {
                    self.horizontal_split = false;
                    self.split_size = 300.0;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let icon_button = ui.add(
                        egui::ImageButton::new(egui::load::SizedTexture::new(icon_texture.id(), egui::vec2(24.0, 24.0)))
                            .frame(false),
                    ).on_hover_text("zdavatz@ywesee.com");
                    if icon_button.clicked() {
                        let _ = open::that("mailto:zdavatz@ywesee.com");
                    }
                });
            });
            ui.separator();

            // GitHub in-app updater banner (only shows when a newer release exists)
            self.render_update_banner(ui);
            self.render_datalake_warning(ui);

            if self.horizontal_split {
                // --- Horizontal: Settings left, Log right ---
                let available_width = ui.available_width();
                self.split_size = self.split_size.clamp(200.0, available_width - 200.0);

                let available_height = ui.available_height();
                let available_width = ui.available_width();
                self.split_size = self.split_size.clamp(200.0, available_width - 200.0);

                // Use columns layout for proper horizontal split
                let left_width = self.split_size;

                // Left: Settings
                let left_rect = egui::Rect::from_min_size(
                    ui.cursor().min,
                    egui::vec2(left_width, available_height),
                );
                let mut left_ui = ui.new_child(egui::UiBuilder::new().max_rect(left_rect));
                egui::ScrollArea::vertical()
                    .id_salt("settings_horiz")
                    .show(&mut left_ui, |ui| {
                        ui.set_min_width(left_width - 20.0);
                        ui.label("SRNs (one per line or space-separated):");
                        ui.add(
                            egui::TextEdit::multiline(&mut self.settings.srns)
                                .desired_rows(8)
                                .desired_width(f32::INFINITY)
                                .hint_text("DE-MF-000012345"),
                        );
                        ui.add_space(4.0);
                        self.gtin_input_ui(ui);
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Limit per SRN:");
                            ui.add(egui::TextEdit::singleline(&mut self.settings.limit).desired_width(60.0).hint_text("all"));
                            ui.checkbox(&mut self.settings.dry_run, "Dry run");
                        });
                        ui.horizontal(|ui| {
                            ui.label("Target:");
                            ui.radio_value(&mut self.settings.push_target, PushTarget::Firstbase, "GS1 firstbase");
                            ui.radio_value(&mut self.settings.push_target, PushTarget::Swissdamed, "Swissdamed");
                        });
                        ui.add_space(4.0);
                        match self.settings.push_target {
                            PushTarget::Firstbase => {
                                ui.collapsing("GS1 firstbase Credentials", |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label("Environment:");
                                        ui.radio_value(&mut self.settings.firstbase_env, FirstbaseEnv::Test, "Test");
                                        ui.radio_value(&mut self.settings.firstbase_env, FirstbaseEnv::Production, "Production");
                                    });
                                    if self.settings.firstbase_env == FirstbaseEnv::Production {
                                        ui.colored_label(egui::Color32::from_rgb(200, 0, 0), "⚠ PRODUCTION — real data will be pushed!");
                                    }
                                    ui.horizontal(|ui| { ui.label("Email:"); ui.add(egui::TextEdit::singleline(&mut self.settings.firstbase_email).desired_width(200.0)); });
                                    ui.horizontal(|ui| { ui.label("Password:"); ui.add(egui::TextEdit::singleline(&mut self.settings.firstbase_password).desired_width(200.0).password(true)); });
                                    ui.horizontal(|ui| { ui.label("Provider GLN:"); ui.add(egui::TextEdit::singleline(&mut self.settings.provider_gln).desired_width(150.0)); });
                                    ui.horizontal(|ui| { ui.label("Publish To GLN:"); ui.add(egui::TextEdit::singleline(&mut self.settings.publish_to_gln).desired_width(150.0)); });
                                });
                            }
                            PushTarget::Swissdamed => {
                                ui.collapsing("Swissdamed Credentials", |ui| {
                                    ui.horizontal(|ui| { ui.label("Client ID:"); ui.add(egui::TextEdit::singleline(&mut self.settings.swissdamed_client_id).desired_width(200.0)); });
                                    ui.horizontal(|ui| { ui.label("Client Secret:"); ui.add(egui::TextEdit::singleline(&mut self.settings.swissdamed_client_secret).desired_width(200.0).password(true)); });
                                    ui.horizontal(|ui| { ui.label("Base URL:"); ui.add(egui::TextEdit::singleline(&mut self.settings.swissdamed_base_url).desired_width(250.0)); });
                                });
                            }
                        }
                        ui.add_space(4.0);
                        ui.collapsing("WhatsApp", |ui| {
                            ui.horizontal(|ui| {
                                ui.label("Phone / Group:");
                                ui.add(egui::TextEdit::singleline(&mut self.settings.whatsapp_jid).desired_width(260.0).hint_text("+41 79 236 45 44  or  120363…@g.us"));
                            });
                            ui.horizontal(|ui| {
                                let can_run = !self.running;
                                if ui.add_enabled(can_run, egui::Button::new("Pair / Link Device"))
                                    .on_hover_text("Show QR code to link this device to WhatsApp")
                                    .clicked()
                                {
                                    self.start_whatsapp_pair(ctx.clone());
                                }
                                let can_send = can_run && !self.settings.whatsapp_jid.trim().is_empty();
                                if ui.add_enabled(can_send, egui::Button::new("Send latest Prod log").fill(egui::Color32::from_rgb(255, 230, 230)))
                                    .on_hover_text("Send the most recent log/firstbase_prod/*.log.html")
                                    .clicked()
                                {
                                    self.send_latest_log_via_whatsapp(ctx.clone(), Some(FirstbaseEnv::Production));
                                }
                                if ui.add_enabled(can_send, egui::Button::new("Send latest Test log").fill(egui::Color32::from_rgb(230, 240, 255)))
                                    .on_hover_text("Send the most recent log/firstbase_test/*.log.html")
                                    .clicked()
                                {
                                    self.send_latest_log_via_whatsapp(ctx.clone(), Some(FirstbaseEnv::Test));
                                }
                            });
                        });
                        ui.add_space(4.0);
                        let can_start = !self.running
                            && (!self.settings.srns.trim().is_empty()
                                || !self.settings.gtins.is_empty());
                        let target_name = match self.settings.push_target { PushTarget::Firstbase => "firstbase", PushTarget::Swissdamed => "Swissdamed" };
                        let btn = if self.settings.dry_run { "0: Download & Convert".to_string() } else { format!("0: DL+Push {}", target_name) };
                        if ui.add_enabled(can_start, egui::Button::new(&btn).min_size(egui::vec2(140.0, 28.0))).clicked() {
                            self.pipeline_mode = 0;
                            self.start_pipeline(ctx.clone());
                        }
                        if ui.add_enabled(can_start, egui::Button::new("2: Convert & Push SRNs").min_size(egui::vec2(160.0, 28.0)))
                            .on_hover_text("No download — find SRN products, convert & push").clicked() {
                            self.pipeline_mode = 2;
                            self.start_pipeline(ctx.clone());
                        }
                        let can_repush = !self.running;
                        if ui.add_enabled(can_repush, egui::Button::new("3: Repush failed").min_size(egui::vec2(140.0, 28.0)))
                            .on_hover_text("Push remaining files in firstbase_json/ (rejected from last push)").clicked() {
                            self.pipeline_mode = 3;
                            self.start_pipeline(ctx.clone());
                        }
                        let can_repush_srn = !self.running && !self.settings.srns.trim().is_empty();
                        if ui.add_enabled(can_repush_srn, egui::Button::new("4: Repush SRN").min_size(egui::vec2(140.0, 28.0)))
                            .on_hover_text("Restore files for the given SRN(s) from processed/ and push (bypasses unchanged-skip)").clicked() {
                            self.pipeline_mode = 4;
                            self.start_pipeline(ctx.clone());
                        }
                        if ui.add_enabled(can_repush_srn, egui::Button::new("5: Reconvert + Repush SRN").min_size(egui::vec2(200.0, 28.0)))
                            .on_hover_text("Re-run the converter for the given SRN(s) (picks up new GS1 fields, e.g. DescriptionShort), then push").clicked() {
                            self.pipeline_mode = 5;
                            self.start_pipeline(ctx.clone());
                        }
                        if ui.add_enabled(can_repush_srn, egui::Button::new("6: StaleCleaner").min_size(egui::vec2(150.0, 28.0)))
                            .on_hover_text("Force-refetch detail + Basic UDI-DI fresh from EUDAMED for the given SRN(s) (heals stale/incomplete cache → fixes 097.025), then reconvert & push").clicked() {
                            self.pipeline_mode = 6;
                            self.start_pipeline(ctx.clone());
                        }
                    });

                // Splitter
                let splitter_rect = egui::Rect::from_min_size(
                    egui::pos2(left_rect.right(), left_rect.top()),
                    egui::vec2(8.0, available_height),
                );
                let splitter_response = ui.allocate_rect(splitter_rect, egui::Sense::drag());
                let color = if splitter_response.hovered() || splitter_response.dragged() {
                    ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::ResizeHorizontal);
                    ui.painter().rect_filled(splitter_rect, 0.0, egui::Color32::from_gray(160));
                    egui::Color32::from_gray(120)
                } else {
                    egui::Color32::from_gray(200)
                };
                let cx = splitter_rect.center().x;
                for dx in [-2.0, 0.0, 2.0] {
                    ui.painter().line_segment(
                        [egui::pos2(cx + dx, splitter_rect.top() + 30.0), egui::pos2(cx + dx, splitter_rect.bottom() - 30.0)],
                        egui::Stroke::new(1.0, color),
                    );
                }
                if splitter_response.dragged() {
                    self.split_size += splitter_response.drag_delta().x;
                }

                // Right: Log
                let right_rect = egui::Rect::from_min_size(
                    egui::pos2(splitter_rect.right(), left_rect.top()),
                    egui::vec2(available_width - left_width - 8.0, available_height),
                );
                let mut right_ui = ui.new_child(egui::UiBuilder::new().max_rect(right_rect));
                right_ui.label("Log:");
                self.render_download_status_bar(&mut right_ui);
                egui::ScrollArea::vertical()
                    .id_salt("log_horiz")
                    .stick_to_bottom(true)
                    .show(&mut right_ui, |ui| {
                        let log_text = self.log_lines.join("\n");
                        ui.add(
                            egui::TextEdit::multiline(&mut log_text.as_str())
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY)
                                .desired_rows(20)
                        );
                    });
            } else {
                // --- Vertical: Settings top, Log bottom ---
                let available_height = ui.available_height();
                self.split_size = self.split_size.clamp(100.0, available_height - 100.0);

                egui::ScrollArea::vertical()
                    .id_salt("settings_scroll")
                    .max_height(self.split_size)
                    .show(ui, |ui| {
            // --- SRN input ---
            ui.label("SRNs (one per line or space-separated):");
            ui.add(
                egui::TextEdit::multiline(&mut self.settings.srns)
                    .desired_rows(5)
                    .desired_width(f32::INFINITY)
                    .hint_text("DE-MF-000012345\nFR-MF-000067890"),
            );
            ui.add_space(4.0);
            self.gtin_input_ui(ui);

            ui.add_space(4.0);

            // --- Options row ---
            ui.horizontal(|ui| {
                ui.label("Limit per SRN:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.limit)
                        .desired_width(80.0)
                        .hint_text("all"),
                );
                ui.add_space(16.0);
                ui.checkbox(&mut self.settings.dry_run, "Dry run (download & convert only)");
            });

            ui.add_space(4.0);

            // --- Push target selector ---
            ui.horizontal(|ui| {
                ui.label("Target:");
                ui.radio_value(&mut self.settings.push_target, PushTarget::Firstbase, "GS1 firstbase");
                ui.radio_value(&mut self.settings.push_target, PushTarget::Swissdamed, "Swissdamed");
            });

            ui.add_space(8.0);

            // --- Credentials (collapsible, conditional on target) ---
            match self.settings.push_target {
                PushTarget::Firstbase => {
                    ui.collapsing("GS1 firstbase Credentials", |ui| {
                        self.show_credentials = true;
                        ui.horizontal(|ui| {
                            ui.label("Environment:");
                            ui.radio_value(&mut self.settings.firstbase_env, FirstbaseEnv::Test, "Test");
                            ui.radio_value(&mut self.settings.firstbase_env, FirstbaseEnv::Production, "Production");
                        });
                        if self.settings.firstbase_env == FirstbaseEnv::Production {
                            ui.colored_label(
                                egui::Color32::from_rgb(200, 0, 0),
                                "⚠ PRODUCTION — real data will be pushed!",
                            );
                        }
                        ui.horizontal(|ui| {
                            ui.label("Email:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.firstbase_email)
                                    .desired_width(300.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("Password:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.firstbase_password)
                                    .desired_width(300.0)
                                    .password(true),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("Provider GLN:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.provider_gln)
                                    .desired_width(300.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("Publish To GLN:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.publish_to_gln)
                                    .desired_width(300.0)
                                    .hint_text("7612345000527"),
                            );
                        });
                    });
                }
                PushTarget::Swissdamed => {
                    ui.collapsing("Swissdamed Credentials", |ui| {
                        self.show_credentials = true;
                        ui.horizontal(|ui| {
                            ui.label("Client ID:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.swissdamed_client_id)
                                    .desired_width(300.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("Client Secret:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.swissdamed_client_secret)
                                    .desired_width(300.0)
                                    .password(true),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("API Base URL:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.swissdamed_base_url)
                                    .desired_width(300.0),
                            );
                        });
                    });
                }
            }

            ui.add_space(4.0);

            ui.collapsing("WhatsApp", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Phone / Group:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.whatsapp_jid)
                            .desired_width(320.0)
                            .hint_text("+41 79 236 45 44   or   120363…@g.us   (groups only)"),
                    );
                });
                ui.horizontal(|ui| {
                    let can_run = !self.running;
                    if ui
                        .add_enabled(can_run, egui::Button::new("Pair / Link Device"))
                        .on_hover_text("Show QR code to link this device to WhatsApp (first-run only; session persists in whatsapp/auth/)")
                        .clicked()
                    {
                        self.start_whatsapp_pair(ctx.clone());
                    }
                    let can_send = can_run && !self.settings.whatsapp_jid.trim().is_empty();
                    if ui
                        .add_enabled(
                            can_send,
                            egui::Button::new("Send latest Prod log")
                                .fill(egui::Color32::from_rgb(255, 230, 230)),
                        )
                        .on_hover_text(
                            "Send the most recent log/firstbase_prod/*.log.html via WhatsApp",
                        )
                        .clicked()
                    {
                        self.send_latest_log_via_whatsapp(
                            ctx.clone(),
                            Some(FirstbaseEnv::Production),
                        );
                    }
                    if ui
                        .add_enabled(
                            can_send,
                            egui::Button::new("Send latest Test log")
                                .fill(egui::Color32::from_rgb(230, 240, 255)),
                        )
                        .on_hover_text(
                            "Send the most recent log/firstbase_test/*.log.html via WhatsApp",
                        )
                        .clicked()
                    {
                        self.send_latest_log_via_whatsapp(ctx.clone(), Some(FirstbaseEnv::Test));
                    }
                });
            });

            ui.add_space(8.0);

            // --- Action button ---
            let target_name = match self.settings.push_target {
                PushTarget::Firstbase => "firstbase",
                PushTarget::Swissdamed => "Swissdamed",
            };
            let button_text = if self.running {
                "Running...".to_string()
            } else if self.settings.dry_run {
                "0: Download & Convert".to_string()
            } else {
                format!("0: Download, Convert & Push to {}", target_name)
            };

            let can_start = !self.running
                && (!self.settings.srns.trim().is_empty() || !self.settings.gtins.is_empty());

            ui.horizontal(|ui| {
                if ui
                    .add_enabled(can_start, egui::Button::new(&button_text).min_size(egui::vec2(220.0, 32.0)))
                    .clicked()
                {
                    self.pipeline_mode = 0;
                    self.start_pipeline(ctx.clone());
                }

                let convert_text = if self.settings.dry_run {
                    "1: Convert only (all)".to_string()
                } else {
                    "1: Convert & Push (all)".to_string()
                };
                if ui
                    .add_enabled(can_start, egui::Button::new(&convert_text).min_size(egui::vec2(170.0, 32.0)))
                    .on_hover_text("Skip download, convert+push all existing files")
                    .clicked()
                {
                    self.pipeline_mode = 1;
                    self.start_pipeline(ctx.clone());
                }

                let srn_text = if self.settings.dry_run {
                    "2: Convert SRNs only".to_string()
                } else {
                    "2: Convert & Push SRNs".to_string()
                };
                if ui
                    .add_enabled(can_start, egui::Button::new(&srn_text).min_size(egui::vec2(170.0, 32.0)))
                    .on_hover_text("No download — find SRN products in existing files, convert & push")
                    .clicked()
                {
                    self.pipeline_mode = 2;
                    self.start_pipeline(ctx.clone());
                }

                let can_repush_srn = !self.running && !self.settings.srns.trim().is_empty();
                if ui
                    .add_enabled(can_repush_srn, egui::Button::new("4: Repush SRN").min_size(egui::vec2(150.0, 32.0)))
                    .on_hover_text("Restore files for the given SRN(s) from processed/ and push (bypasses unchanged-skip)")
                    .clicked()
                {
                    self.pipeline_mode = 4;
                    self.start_pipeline(ctx.clone());
                }
                if ui
                    .add_enabled(can_repush_srn, egui::Button::new("5: Reconvert + Repush SRN").min_size(egui::vec2(210.0, 32.0)))
                    .on_hover_text("Re-run the converter for the given SRN(s) (picks up new GS1 fields, e.g. DescriptionShort), then push")
                    .clicked()
                {
                    self.pipeline_mode = 5;
                    self.start_pipeline(ctx.clone());
                }
                if ui
                    .add_enabled(can_repush_srn, egui::Button::new("6: StaleCleaner").min_size(egui::vec2(150.0, 32.0)))
                    .on_hover_text("Force-refetch detail + Basic UDI-DI fresh from EUDAMED for the given SRN(s) (heals stale/incomplete cache → fixes 097.025), then reconvert & push")
                    .clicked()
                {
                    self.pipeline_mode = 6;
                    self.start_pipeline(ctx.clone());
                }
            });

            });

            // --- Draggable splitter bar ---
            let splitter_response = ui.allocate_response(
                egui::vec2(ui.available_width(), 8.0),
                egui::Sense::drag(),
            );
            let splitter_rect = splitter_response.rect;
            let visuals = if splitter_response.hovered() || splitter_response.dragged() {
                ui.painter().rect_filled(splitter_rect, 0.0, egui::Color32::from_gray(160));
                ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::ResizeVertical);
                egui::Color32::from_gray(120)
            } else {
                egui::Color32::from_gray(200)
            };
            // Draw grip lines
            let center_y = splitter_rect.center().y;
            for dy in [-2.0, 0.0, 2.0] {
                ui.painter().line_segment(
                    [egui::pos2(splitter_rect.left() + 50.0, center_y + dy),
                     egui::pos2(splitter_rect.right() - 50.0, center_y + dy)],
                    egui::Stroke::new(1.0, visuals),
                );
            }
            if splitter_response.dragged() {
                self.split_size += splitter_response.drag_delta().y;
            }

            // --- Bottom: Log output ---
            ui.label("Log:");
            self.render_download_status_bar(ui);
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    let log_text = self.log_lines.join("\n");
                    ui.add(
                        egui::TextEdit::multiline(&mut log_text.as_str())
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .desired_rows(20)
                    );
                });
            } // end vertical else
        });

        // WhatsApp QR pairing modal.
        if let Some(tex) = self.qr_texture.clone() {
            let mut cancel = false;
            egui::Window::new("📱  WhatsApp — Link a Device")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.label("Open WhatsApp on your phone:");
                    ui.label("Settings  →  Linked Devices  →  Link a Device");
                    ui.label("Then scan this QR code:");
                    ui.add_space(6.0);
                    let size = tex.size_vec2();
                    let target = egui::vec2(280.0, 280.0);
                    let scale = (target.x / size.x).min(target.y / size.y);
                    ui.add(egui::Image::new(egui::load::SizedTexture::new(
                        tex.id(),
                        size * scale,
                    )));
                    ui.add_space(6.0);
                    ui.label("Waiting for scan…");
                    ui.add_space(4.0);
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            if cancel {
                self.qr_texture = None;
                self.qr_data = None;
                // Node will keep running until its timeout; user can re-click Send.
            }
        }

        // Error dialog (modal) — shown when the worker reports failure or a panic.
        if let Some(msg) = self.error_dialog.clone() {
            let mut close = false;
            egui::Window::new("⚠  Error")
                .collapsible(false)
                .resizable(true)
                .default_width(520.0)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.label("The pipeline did not complete successfully:");
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut msg.as_str())
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(8),
                            );
                        });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Copy to clipboard").clicked() {
                            ctx.output_mut(|o| o.copied_text = msg.clone());
                        }
                        if ui.button("OK").clicked() {
                            close = true;
                        }
                    });
                });
            if close {
                self.error_dialog = None;
            }
        }

        // Auto-save settings when they change
        let current = serde_json::to_string(&self.settings).unwrap_or_default();
        if current != self.last_saved_settings {
            if let Some(w) = save_settings_to_disk(&self.settings) {
                // Report once, not once per frame.
                if self.log_lines.last() != Some(&w) {
                    self.log_lines.push(w);
                }
            }
            self.last_saved_settings = current;
        }
    }
}

/// GUI adapter for the shared download progress trait.
struct GuiProgress {
    tx: mpsc::Sender<WorkerMsg>,
    ctx: egui::Context,
}

impl DownloadProgress for GuiProgress {
    fn on_event(&self, event: DownloadEvent) {
        let msg = match event {
            DownloadEvent::Log(s) => WorkerMsg::Log(s),
            DownloadEvent::Progress { step, detail } => WorkerMsg::Progress { step, detail },
            DownloadEvent::Status { phase, done, total } => {
                WorkerMsg::DownloadStatus { phase, done, total }
            }
        };
        let _ = self.tx.send(msg);
        self.ctx.request_repaint();
    }
}

/// Run the full download → convert → push pipeline in a background thread.
fn run_pipeline(
    settings: Settings,
    tx: mpsc::Sender<WorkerMsg>,
    ctx: egui::Context,
    pipeline_mode: u8,
) {
    // Redirect stderr to /dev/null to prevent eprintln! panics when GUI has no terminal
    #[cfg(unix)]
    {
        use std::os::unix::io::FromRawFd;
        if let Ok(devnull) = std::fs::OpenOptions::new().write(true).open("/dev/null") {
            use std::os::unix::io::IntoRawFd;
            let fd = devnull.into_raw_fd();
            unsafe {
                // dup2(fd, 2) redirects stderr to /dev/null
                extern "C" {
                    fn dup2(oldfd: i32, newfd: i32) -> i32;
                }
                dup2(fd, 2);
            }
        }
    }

    let gui_progress = GuiProgress {
        tx: tx.clone(),
        ctx: ctx.clone(),
    };

    let log = |msg: &str| {
        let _ = tx.send(WorkerMsg::Log(msg.to_string()));
        ctx.request_repaint();
    };
    let done = |ok: bool, summary: &str| {
        let _ = tx.send(WorkerMsg::Done {
            ok,
            summary: summary.to_string(),
        });
        ctx.request_repaint();
    };

    let mode_name = match pipeline_mode {
        0 => "full pipeline (download + convert + push)",
        1 => "convert & push (all existing files)",
        2 => "convert & push (SRN filter)",
        3 => "repush failed (from last push session)",
        4 => "repush SRN (restore from processed/ + push)",
        5 => "reconvert + repush SRN (force-reconvert from detail/)",
        6 => "StaleCleaner (force-reload detail+BUDI from EUDAMED, reconvert + push)",
        _ => "unknown",
    };
    log(&format!(
        "eudamed2firstbase v{} — mode: {}",
        env!("CARGO_PKG_VERSION"),
        mode_name
    ));

    // Mode 3: Repush failed — read rejected GTINs from DB, move from processed/, push
    if pipeline_mode == 3 {
        match settings.push_target {
            PushTarget::Firstbase => {
                if settings.firstbase_email.is_empty() || settings.firstbase_password.is_empty() {
                    done(
                        false,
                        "Cannot push: FIRSTBASE_EMAIL or FIRSTBASE_PASSWORD not set",
                    );
                    return;
                }
                if settings.publish_to_gln.is_empty() {
                    done(false, "Cannot push: Publish To GLN not set");
                    return;
                }

                let firstbase_dir = download::app_data_dir().join("firstbase_json");
                let processed_dir = firstbase_dir.join("processed");

                // Read rejected GTINs from the most recent push session in DB
                let db_path = download::app_data_dir()
                    .join("db")
                    .join("version_tracking.db");
                let conn = match rusqlite::Connection::open(&db_path) {
                    Ok(c) => c,
                    Err(e) => {
                        done(false, &format!("DB error: {}", e));
                        return;
                    }
                };

                // Get latest session that has actual errors
                let latest_session: Option<i64> = conn.query_row(
                    "SELECT ps.id FROM push_session ps \
                     WHERE EXISTS (SELECT 1 FROM push_error pe WHERE pe.session_id=ps.id AND pe.gtin != '') \
                     ORDER BY ps.id DESC LIMIT 1",
                    [], |row| row.get(0),
                ).ok();

                let session_id = match latest_session {
                    Some(id) => id,
                    None => {
                        done(
                            false,
                            "No push session with errors found in DB. Run a push first.",
                        );
                        return;
                    }
                };

                log(&format!(
                    "[Repush] Reading rejected GTINs from push session {}",
                    session_id
                ));

                // Get distinct rejected GTINs from push_error for that session
                let mut stmt = match conn.prepare(
                    "SELECT DISTINCT gtin FROM push_error WHERE session_id=?1 AND gtin != ''",
                ) {
                    Ok(s) => s,
                    Err(e) => {
                        done(
                            false,
                            &format!("Failed to prepare rejected-GTIN query: {}", e),
                        );
                        return;
                    }
                };
                let rejected_iter = match stmt
                    .query_map(rusqlite::params![session_id], |row| row.get::<_, String>(0))
                {
                    Ok(it) => it,
                    Err(e) => {
                        done(false, &format!("Failed to query rejected GTINs: {}", e));
                        return;
                    }
                };
                let rejected_gtins: std::collections::HashSet<String> =
                    rejected_iter.filter_map(|r| r.ok()).collect();

                if rejected_gtins.is_empty() {
                    done(false, "No rejected GTINs found in last push session");
                    return;
                }
                log(&format!(
                    "[Repush] Found {} rejected GTINs",
                    rejected_gtins.len()
                ));

                // Scan processed/ for files matching rejected GTINs, move them back
                let mut restored = 0;
                if let Ok(entries) = std::fs::read_dir(&processed_dir) {
                    for entry in entries.filter_map(|e| e.ok()) {
                        let path = entry.path();
                        if path.extension().map(|e| e == "json").unwrap_or(false) {
                            if let Ok(content) = std::fs::read_to_string(&path) {
                                if let Ok(doc) = serde_json::from_str::<serde_json::Value>(&content)
                                {
                                    let gtin = doc
                                        .pointer("/DraftItem/TradeItem/Gtin")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("");
                                    if rejected_gtins.contains(gtin) {
                                        if let Some(name) = path.file_name() {
                                            let dest = firstbase_dir.join(name);
                                            if std::fs::rename(&path, &dest).is_ok() {
                                                restored += 1;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                log(&format!(
                    "[Repush] Restored {} files from processed/ to firstbase_json/",
                    restored
                ));

                // Also count how many rejected files are already in firstbase_json/
                let mut already_present = 0;
                if let Ok(entries) = std::fs::read_dir(&firstbase_dir) {
                    for entry in entries.filter_map(|e| e.ok()) {
                        let path = entry.path();
                        if path.extension().map(|e| e == "json").unwrap_or(false) {
                            if let Ok(content) = std::fs::read_to_string(&path) {
                                if let Ok(doc) = serde_json::from_str::<serde_json::Value>(&content)
                                {
                                    let gtin = doc
                                        .pointer("/DraftItem/TradeItem/Gtin")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("");
                                    if rejected_gtins.contains(gtin) {
                                        already_present += 1;
                                    }
                                }
                            }
                        }
                    }
                }

                let total_to_push = restored + already_present;
                if total_to_push == 0 {
                    done(
                        false,
                        "No rejected files found in processed/ or firstbase_json/",
                    );
                    return;
                }
                log(&format!(
                    "[Repush] {} files to repush ({} restored + {} already in firstbase_json/)",
                    total_to_push, restored, already_present
                ));

                log("[Repush] Pushing to GS1 firstbase Catalogue Item API...");
                ctx.request_repaint();
                // Mode 3 (Repush failed, ALL): intentionally unscoped — push every
                // rejected file still in firstbase_json/, across all SRNs.
                match push_to_firstbase(&settings, &log, None) {
                    Ok(out) => {
                        done(
                            true,
                            &format!(
                                "Repush complete. {} accepted, {} rejected.{}",
                                out.accepted,
                                out.rejected,
                                transport_failure_note(out.transport_failed)
                            ),
                        );
                    }
                    Err(e) => {
                        done(false, &format!("Repush failed: {}", e));
                    }
                }
            }
            PushTarget::Swissdamed => {
                if settings.swissdamed_client_id.is_empty()
                    || settings.swissdamed_client_secret.is_empty()
                {
                    done(
                        false,
                        "Cannot push: Swissdamed Client ID or Client Secret not set",
                    );
                    return;
                }

                let swissdamed_dir = download::app_data_dir().join("swissdamed_json");

                // Count files already in swissdamed_json/
                let already_present = std::fs::read_dir(&swissdamed_dir)
                    .map(|e| {
                        e.filter_map(|e| e.ok())
                            .filter(|e| {
                                e.path()
                                    .extension()
                                    .map(|ext| ext == "json")
                                    .unwrap_or(false)
                            })
                            .count()
                    })
                    .unwrap_or(0);

                if already_present == 0 {
                    done(false, "No files in swissdamed_json/ to repush");
                    return;
                }
                log(&format!(
                    "[Repush] {} files in swissdamed_json/",
                    already_present
                ));

                log("[Repush] Pushing to Swissdamed M2M API...");
                ctx.request_repaint();
                match push_to_swissdamed(&settings, &log, None) {
                    Ok((accepted, rejected)) => {
                        done(
                            true,
                            &format!(
                                "Repush complete. {} accepted, {} rejected.",
                                accepted, rejected
                            ),
                        );
                    }
                    Err(e) => {
                        done(false, &format!("Repush failed: {}", e));
                    }
                }
            }
        }
        return;
    }

    // Parse SRNs
    let srns: Vec<String> = settings
        .srns
        .split(|c: char| c == '\n' || c == ' ' || c == ',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    if srns.is_empty() && settings.gtins.is_empty() {
        done(false, "No SRNs or GTINs provided");
        return;
    }

    // Mode 4: Repush SRN — look up UUIDs for the given SRN(s) in listing_cache,
    // restore matching <uuid>.json from firstbase_json/processed/ back to
    // firstbase_json/, then push. Bypasses the udi_versions unchanged-skip.
    //
    // Mode 5: Reconvert + Repush SRN — same as Mode 4, but first re-runs the
    // converter for the matching UUIDs from eudamed_json/detail/ and writes
    // fresh firstbase_json/<uuid>.json. Use after a converter change (e.g.
    // v1.0.43 added DescriptionShort) when the EUDAMED detail JSON itself
    // hasn't changed but you want the new GS1 fields live in Firstbase.
    // Mode 6: StaleCleaner — same as Mode 5, but first force-refetches
    // detail + Basic UDI-DI fresh from EUDAMED for the SRN's UUIDs, overwriting
    // any stale/incomplete cached eudamed_json/detail|basic/<uuid>.json. Heals
    // the 097.025 class where a present-but-incomplete Basic UDI-DI (e.g. cached
    // before deviceName was populated) survives the fetch-on-miss safety net.
    if pipeline_mode == 4 || pipeline_mode == 5 || pipeline_mode == 6 {
        let mode_label = match pipeline_mode {
            6 => "StaleCleaner",
            5 => "Reconvert + Repush SRN",
            _ => "Repush SRN",
        };
        if srns.is_empty() {
            done(
                false,
                &format!("{} needs SRNs (the GTIN list is not used here)", mode_label),
            );
            return;
        }
        if !matches!(settings.push_target, PushTarget::Firstbase) {
            done(
                false,
                &format!("{} currently only supports GS1 Firstbase", mode_label),
            );
            return;
        }
        if settings.firstbase_email.is_empty() || settings.firstbase_password.is_empty() {
            done(
                false,
                "Cannot push: FIRSTBASE_EMAIL or FIRSTBASE_PASSWORD not set",
            );
            return;
        }
        if settings.publish_to_gln.is_empty() {
            done(false, "Cannot push: Publish To GLN not set");
            return;
        }

        log(&format!("[{}] SRNs: {}", mode_label, srns.join(", ")));

        let app_data = download::app_data_dir();
        let firstbase_dir = app_data.join("firstbase_json");
        let processed_dir = firstbase_dir.join("processed");
        let db_path = app_data.join("db").join("version_tracking.db");

        let conn = match rusqlite::Connection::open(&db_path) {
            Ok(c) => c,
            Err(e) => {
                done(false, &format!("DB error: {}", e));
                return;
            }
        };

        // Query listing_cache for UUIDs matching any of these SRNs
        let placeholders = srns.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT uuid FROM listing_cache WHERE srn IN ({})",
            placeholders
        );
        let mut stmt = match conn.prepare(&sql) {
            Ok(s) => s,
            Err(e) => {
                done(
                    false,
                    &format!("Failed to prepare listing_cache query: {}", e),
                );
                return;
            }
        };
        let params: Vec<&dyn rusqlite::ToSql> =
            srns.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
        let uuid_iter = match stmt.query_map(&params[..], |row| row.get::<_, String>(0)) {
            Ok(it) => it,
            Err(e) => {
                done(false, &format!("Failed to query listing_cache: {}", e));
                return;
            }
        };
        let uuids: std::collections::HashSet<String> = uuid_iter.filter_map(|r| r.ok()).collect();
        if uuids.is_empty() {
            done(
                false,
                "No UUIDs found in listing_cache for these SRNs. Run Download first.",
            );
            return;
        }
        log(&format!(
            "[{}] Found {} UUIDs in listing_cache for {} SRN(s)",
            mode_label,
            uuids.len(),
            srns.len()
        ));
        drop(stmt);

        // Issue #10: skip NO_LONGER devices that are already ACCEPTED in this env.
        // Re-pushing them hits G485 (discontinuedDateTime becomes a protected field
        // after first ACCEPTED, only updatable via DocumentCommand: "CORRECT").
        // Terminal lifecycle, no new content to deliver — skipping is correct.
        let env_label_db = match settings.firstbase_env {
            FirstbaseEnv::Test => "Test",
            FirstbaseEnv::Production => "Production",
        };
        let (uuids, skipped) =
            crate::version_db::filter_skip_no_longer_accepted(&conn, &uuids, env_label_db);
        if skipped > 0 {
            log(&format!(
                "[{}] Skipping {} NO_LONGER UUID(s) already ACCEPTED in {} (G485 mitigation, Issue #10)",
                mode_label, skipped, env_label_db
            ));
        }
        if uuids.is_empty() {
            done(
                true,
                &format!(
                    "Nothing to push: all {} UUID(s) were skipped as NO_LONGER + already ACCEPTED",
                    skipped
                ),
            );
            return;
        }
        drop(conn);

        // Mode 6: StaleCleaner — force-refetch detail + Basic UDI-DI fresh from
        // EUDAMED before reconverting, so stale/incomplete cached files are
        // healed (the fetch-on-miss path only fills genuine misses).
        if pipeline_mode == 6 {
            log(&format!(
                "[{}] Force-reloading detail + Basic UDI-DI for {} UUID(s) from EUDAMED...",
                mode_label,
                uuids.len()
            ));
            ctx.request_repaint();
            let stats = crate::force_reload_eudamed(&uuids, &app_data, &log);
            log(&format!(
                "[{}] Force-reload: {} detail fresh; Basic UDI-DI {} already-complete (skipped), {} refetched of {} attempted (rate-limited ≤1 req/s under EUDAMED's ~60/min Basic-UDI limit)",
                mode_label, stats.detail_ok, stats.skipped_complete, stats.basic_ok, stats.refetch_attempted
            ));
            if stats.basic_missing() > 0 {
                log(&format!(
                    "[{}] WARNING: {} of the attempted Basic UDI-DI refetches failed — reasons: {} (404 = no record at EUDAMED, kept old file; 429 = throttled). They keep their previous basic; only genuine misses may reject with 097.025.",
                    mode_label,
                    stats.basic_missing(),
                    stats.breakdown()
                ));
            }
        }

        // Mode 5/6: reconvert from eudamed_json/detail/ before push.
        if pipeline_mode == 5 || pipeline_mode == 6 {
            let config_path = app_data.join("config.toml");
            let fb_config = match crate::config::load_config(&config_path) {
                Ok(c) => c,
                Err(e) => {
                    done(false, &format!("Failed to load config: {}", e));
                    return;
                }
            };
            log(&format!(
                "[{}] Reconverting {} UUID(s) from eudamed_json/detail/...",
                mode_label,
                uuids.len()
            ));
            ctx.request_repaint();
            let (rc_converted, rc_errors) =
                crate::reconvert_uuids_from_detail(Some(&uuids), &app_data, &fb_config);
            log(&format!(
                "[{}] Reconvert: {} written to firstbase_json/, {} errors",
                mode_label, rc_converted, rc_errors
            ));
            let missing_detail = uuids.len().saturating_sub(rc_converted + rc_errors);
            if missing_detail > 0 {
                log(&format!(
                    "[{}] WARNING: {} UUID(s) have no eudamed_json/detail/<uuid>.json — \
                     will fall back to firstbase_json/processed/ (pre-converter-fix content). \
                     Run 'Download' first if you want recent converter changes to apply.",
                    mode_label, missing_detail
                ));
            }
        }

        // Count how many matching UUIDs are already sitting in firstbase_json/ — BEFORE restoring
        let mut already_present = 0;
        if let Ok(entries) = std::fs::read_dir(&firstbase_dir) {
            for entry in entries.filter_map(|e| e.ok()) {
                let path = entry.path();
                if path.extension().map(|e| e == "json").unwrap_or(false) {
                    if let Some(stem) = path.file_stem() {
                        let stem_s = stem.to_string_lossy();
                        if uuids.contains(stem_s.as_ref()) {
                            already_present += 1;
                        }
                    }
                }
            }
        }

        // Restore matching <uuid>.json files from processed/ to firstbase_json/.
        // In Mode 5, only fall back to processed/ when the reconvert step did
        // not produce a fresh file for that UUID (e.g. no detail file on disk).
        let mut restored = 0;
        if let Ok(entries) = std::fs::read_dir(&processed_dir) {
            for entry in entries.filter_map(|e| e.ok()) {
                let path = entry.path();
                if path.extension().map(|e| e == "json").unwrap_or(false) {
                    if let Some(stem) = path.file_stem() {
                        let stem_s = stem.to_string_lossy();
                        if uuids.contains(stem_s.as_ref()) {
                            if let Some(name) = path.file_name() {
                                let dest = firstbase_dir.join(name);
                                if (pipeline_mode == 5 || pipeline_mode == 6) && dest.exists() {
                                    continue;
                                }
                                if std::fs::rename(&path, &dest).is_ok() {
                                    restored += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        log(&format!(
            "[{}] Restored {} files from processed/ to firstbase_json/",
            mode_label, restored
        ));

        let total = restored + already_present;
        if total == 0 {
            done(
                false,
                "No files matching these SRNs found in processed/ or firstbase_json/. Run Download & Convert first, or use regenerate.",
            );
            return;
        }
        log(&format!(
            "[{}] {} files to push ({} restored + {} already in firstbase_json/)",
            mode_label, total, restored, already_present
        ));

        log(&format!(
            "[{}] Pushing to GS1 firstbase Catalogue Item API...",
            mode_label
        ));
        ctx.request_repaint();
        // SRN-scoped (Mode 4/5/6): push ONLY this run's UUIDs, not the whole
        // firstbase_json/ backlog of other SRNs' rejected files.
        match push_to_firstbase(&settings, &log, Some(&uuids)) {
            Ok(out) => {
                done(
                    true,
                    &format!(
                        "{} complete. {} accepted, {} rejected.{}",
                        mode_label,
                        out.accepted,
                        out.rejected,
                        transport_failure_note(out.transport_failed)
                    ),
                );
            }
            Err(e) => {
                done(false, &format!("{} failed: {}", mode_label, e));
            }
        }
        return;
    }

    let limit: Option<usize> = settings.limit.trim().parse().ok();

    log(&format!(
        "Starting pipeline for {} SRN(s) and {} GTIN(s){}",
        srns.len(),
        settings.gtins.len(),
        limit
            .map(|l| format!(", limit {} per SRN", l))
            .unwrap_or_default()
    ));

    let data_dir = download::app_data_dir().join(download::DEFAULT_DATA_DIR);
    let detail_dir = data_dir.join("detail");
    let basic_dir = data_dir.join("basic");

    let mut uuids: Vec<String>;

    if pipeline_mode == 2 {
        // Mode 2: SRN filter — scan basic/ files for matching manufacturer SRN
        log("[SRN Filter] Scanning basic files for matching SRNs...");
        let srn_set: std::collections::HashSet<String> = srns.iter().cloned().collect();
        uuids = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&basic_dir) {
            for entry in entries.filter_map(|e| e.ok()) {
                let path = entry.path();
                if path.extension().map(|e| e == "json").unwrap_or(false) {
                    if let Ok(content) = std::fs::read_to_string(&path) {
                        if let Ok(bd) = serde_json::from_str::<serde_json::Value>(&content) {
                            let mfr_srn = bd
                                .pointer("/manufacturer/srn")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            let ar_srn = bd
                                .pointer("/authorisedRepresentative/srn")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            if srn_set.contains(mfr_srn) || srn_set.contains(ar_srn) {
                                if let Some(stem) = path.file_stem() {
                                    uuids.push(stem.to_string_lossy().to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
        log(&format!(
            "Found {} devices matching {} SRNs",
            uuids.len(),
            srn_set.len()
        ));
        if uuids.is_empty() {
            done(
                false,
                "No devices found for the given SRN(s). Run Download first.",
            );
            return;
        }
    } else if pipeline_mode == 1 {
        // Mode 1: skip download, use all existing detail files
        log("[Skip] Using existing downloaded files (no EUDAMED download)");
        match std::fs::read_dir(&detail_dir) {
            Ok(entries) => {
                uuids = entries
                    .filter_map(|e| e.ok())
                    .filter(|e| {
                        e.path()
                            .extension()
                            .map(|ext| ext == "json")
                            .unwrap_or(false)
                    })
                    .filter_map(|e| {
                        e.path()
                            .file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                    })
                    .collect();
            }
            Err(e) => {
                done(
                    false,
                    &format!(
                        "Failed to read detail directory {}: {}",
                        detail_dir.display(),
                        e
                    ),
                );
                return;
            }
        }
        log(&format!("Found {} existing detail files", uuids.len()));
        if uuids.is_empty() {
            done(false, "No detail files found. Run Download first.");
            return;
        }
    } else {
        // --- Step 1: Download from EUDAMED (shared module) ---
        // SRN list first, then the GTIN list as a second, sequential pass (as in
        // the nightly `check`): EUDAMED's request budget is per IP, so the two
        // never run at the same time. Devices found by both are taken once.
        uuids = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if !srns.is_empty() {
            let dl_config = DownloadConfig {
                srns,
                limit,
                ..Default::default()
            };
            match download::run_download(&dl_config, &gui_progress) {
                Ok(r) => uuids.extend(r.all_uuids().into_iter().filter(|u| seen.insert(u.clone()))),
                Err(e) => {
                    done(false, &format!("Download failed: {}", e));
                    return;
                }
            }
        }
        if !settings.gtins.is_empty() {
            log(&format!("GTIN list: {} GTIN(s)", settings.gtins.len()));
            let gcfg = DownloadConfig {
                gtins: settings.gtins.clone(),
                ..Default::default()
            };
            match download::run_download(&gcfg, &gui_progress) {
                Ok(r) => uuids.extend(r.all_uuids().into_iter().filter(|u| seen.insert(u.clone()))),
                Err(e) => {
                    done(false, &format!("GTIN download failed: {}", e));
                    return;
                }
            }
        }
        if uuids.is_empty() {
            done(false, "No devices found for the given SRN(s) / GTIN(s)");
            return;
        }
    }

    // --- Step 2: Convert ---

    let basic_udi_cache = crate::load_basic_udi_cache(&basic_dir);
    log(&format!(
        "Loaded {} Basic UDI-DI records from cache",
        basic_udi_cache.len()
    ));

    let db_path = download::app_data_dir()
        .join("db")
        .join("version_tracking.db");
    let conn = match crate::version_db::open_db(&db_path) {
        Ok(c) => c,
        Err(e) => {
            done(false, &format!("Version DB error: {}", e));
            return;
        }
    };

    let now_str = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    let mut converted = 0;
    let mut skipped = 0;
    let mut discarded = 0;
    let mut convert_errors = 0;

    match settings.push_target {
        PushTarget::Firstbase => {
            let _ = tx.send(WorkerMsg::Progress {
                step: "Convert".into(),
                detail: "Converting EUDAMED JSON to GS1 firstbase format...".into(),
            });
            ctx.request_repaint();

            let config_path = download::app_data_dir().join("config.toml");
            // Fall back to current dir if not in container
            let config_path = if config_path.exists() {
                config_path
            } else {
                PathBuf::from("config.toml")
            };
            let config = match crate::config::load_config(&config_path) {
                Ok(c) => c,
                Err(e) => {
                    done(false, &format!("Config error: {}", e));
                    return;
                }
            };

            let output_dir = download::app_data_dir().join("firstbase_json");
            let _ = std::fs::create_dir_all(&output_dir);

            for uuid in &uuids {
                let detail_path = detail_dir.join(format!("{}.json", uuid));
                if !detail_path.exists() {
                    continue;
                }

                let json_content = match std::fs::read_to_string(&detail_path) {
                    Ok(s) => s,
                    Err(_) => continue,
                };

                let mut version_rec = crate::version_db::extract_detail_versions(&json_content);
                let budi_cache_path = basic_dir.join(format!("{}.json", uuid));
                if let Ok(budi_json) = std::fs::read_to_string(&budi_cache_path) {
                    crate::version_db::merge_budi_versions(&mut version_rec, &budi_json);
                }
                version_rec.last_synced = Some(now_str.clone());

                let changes = match crate::version_db::detect_changes(&conn, &version_rec) {
                    Ok(c) => c,
                    Err(_) => continue,
                };

                if !changes.has_any_change() {
                    let processed_path =
                        output_dir.join("processed").join(format!("{}.json", uuid));
                    let output_path = output_dir.join(format!("{}.json", uuid));
                    if output_path.exists() {
                        skipped += 1;
                        continue;
                    }
                    if processed_path.exists() {
                        // Re-push path: restore from processed/ so the push step sees it.
                        let _ = std::fs::copy(&processed_path, &output_path);
                        skipped += 1;
                        continue;
                    }
                    // Hash/versions match the DB but no output file exists anywhere.
                    // This happens on first download (Step 7 of download.rs indexes
                    // udi_versions *before* convert runs). Fall through to actual
                    // conversion so the output is produced.
                }

                match crate::api_detail::parse_api_detail(&json_content) {
                    Ok(detail) if detail.is_discarded() => {
                        // Withdrawn in EUDAMED: never convert/push, and drop a
                        // stale converted file so no later push picks it up.
                        let _ = std::fs::remove_file(output_dir.join(format!("{}.json", uuid)));
                        discarded += 1;
                        log(&format!(
                            "  Skip {}: discarded in EUDAMED ({})",
                            uuid,
                            detail.discarded_date.as_deref().unwrap_or("date unknown")
                        ));
                        let _ = crate::version_db::upsert_version(&conn, &version_rec);
                    }
                    Ok(detail) => {
                        // Safety net: if the Basic UDI-DI is not cached locally,
                        // fetch it on demand. Without it the converter falls back
                        // to bad defaults (globalModelNumber=GTIN, no
                        // MODEL_NUMBER/globalModelDescription/EAR) and GS1 rejects
                        // the device with 097.116/097.025/097.054.
                        let fetched_basic;
                        let basic_udi = match basic_udi_cache.get(uuid) {
                            Some(b) => Some(b),
                            None => {
                                fetched_basic = crate::fetch_basic_udi_di(uuid, &basic_dir);
                                if fetched_basic.is_some() {
                                    log(&format!("  Fetched missing Basic UDI-DI for {}", uuid));
                                }
                                fetched_basic.as_ref()
                            }
                        };
                        let document = crate::transform_detail::transform_detail_document(
                            &detail, &config, basic_udi, uuid,
                        );
                        let draft_doc = crate::firstbase::DraftItemDocument {
                            draft_item: document,
                        };

                        let output_path = output_dir.join(format!("{}.json", uuid));
                        if let Ok(json) = serde_json::to_string_pretty(&draft_doc) {
                            let _ = std::fs::write(&output_path, &json);
                        }

                        let _ = crate::version_db::upsert_version(&conn, &version_rec);
                        converted += 1;
                    }
                    Err(e) => {
                        if convert_errors < 10 {
                            log(&format!("  Convert error {}: {}", uuid, e));
                        }
                        convert_errors += 1;
                    }
                }
            }

            log(&format!(
                "Converted: {} new/changed, {} skipped (unchanged), {} discarded in EUDAMED (not pushed), {} errors -> {}",
                converted,
                skipped,
                discarded,
                convert_errors,
                output_dir.display()
            ));
        }
        PushTarget::Swissdamed => {
            let _ = tx.send(WorkerMsg::Progress {
                step: "Convert".into(),
                detail: "Converting EUDAMED JSON to Swissdamed format...".into(),
            });
            ctx.request_repaint();

            let output_dir = download::app_data_dir().join("swissdamed_json");
            let _ = std::fs::create_dir_all(&output_dir);

            for uuid in &uuids {
                let detail_path = detail_dir.join(format!("{}.json", uuid));
                let basic_path = basic_dir.join(format!("{}.json", uuid));
                if !detail_path.exists() || !basic_path.exists() {
                    continue;
                }

                let detail_json = match std::fs::read_to_string(&detail_path) {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                let basic_json = match std::fs::read_to_string(&basic_path) {
                    Ok(s) => s,
                    Err(_) => continue,
                };

                let device: crate::api_detail::ApiDeviceDetail =
                    match serde_json::from_str(&detail_json) {
                        Ok(d) => d,
                        Err(e) => {
                            if convert_errors < 10 {
                                log(&format!("  Convert error {}: {}", uuid, e));
                            }
                            convert_errors += 1;
                            continue;
                        }
                    };
                let basic_udi: crate::api_detail::BasicUdiDiData =
                    match serde_json::from_str(&basic_json) {
                        Ok(b) => b,
                        Err(_) => continue,
                    };

                let is_spp = basic_udi.is_spp();
                let payload = if is_spp {
                    serde_json::to_string_pretty(&crate::swissdamed::to_spp_dto(
                        &device, &basic_udi,
                    ))
                } else {
                    serde_json::to_string_pretty(&crate::swissdamed::to_mdr_dto(
                        &device, &basic_udi,
                    ))
                };

                match payload {
                    Ok(json) => {
                        let out_path = output_dir.join(format!("{}.json", uuid));
                        let _ = std::fs::write(&out_path, &json);
                        converted += 1;
                    }
                    Err(e) => {
                        if convert_errors < 10 {
                            log(&format!("  Convert error {}: {}", uuid, e));
                        }
                        convert_errors += 1;
                    }
                }
            }

            log(&format!(
                "Converted: {} to Swissdamed JSON, {} errors -> {}",
                converted,
                convert_errors,
                output_dir.display()
            ));
        }
    }

    // --- Step 3: Push (if not dry run) ---
    if settings.dry_run {
        log("");
        done(
            true,
            &format!(
                "Dry run complete. {}, {} converted.",
                device_count_summary(&uuids, &detail_dir, &basic_dir),
                converted
            ),
        );
        return;
    }

    match settings.push_target {
        PushTarget::Firstbase => {
            if settings.firstbase_email.is_empty() || settings.firstbase_password.is_empty() {
                log("");
                done(
                    false,
                    "Cannot push: FIRSTBASE_EMAIL or FIRSTBASE_PASSWORD not set",
                );
                return;
            }
            if settings.publish_to_gln.is_empty() {
                log("");
                done(false, "Cannot push: Publish To GLN not set");
                return;
            }

            log("[Push] Pushing to GS1 firstbase Catalogue Item API...");
            ctx.request_repaint();

            // Mode 0/1/2: push everything currently in firstbase_json/ (unscoped).
            let push_result = push_to_firstbase(&settings, &log, None);

            match push_result {
                Ok(out) => {
                    done(
                        true,
                        &format!(
                            "Pipeline complete. {}, {} converted, {} accepted, {} rejected.{}",
                            device_count_summary(&uuids, &detail_dir, &basic_dir),
                            converted,
                            out.accepted,
                            out.rejected,
                            transport_failure_note(out.transport_failed)
                        ),
                    );
                }
                Err(e) => {
                    done(false, &format!("Push failed: {}", e));
                }
            }
        }
        PushTarget::Swissdamed => {
            if settings.swissdamed_client_id.is_empty()
                || settings.swissdamed_client_secret.is_empty()
            {
                log("");
                done(
                    false,
                    "Cannot push: Swissdamed Client ID or Client Secret not set",
                );
                return;
            }

            log("[Push] Pushing to Swissdamed M2M API...");
            ctx.request_repaint();

            match push_to_swissdamed(&settings, &log, Some(&uuids)) {
                Ok((accepted, rejected)) => {
                    done(
                        true,
                        &format!(
                            "Pipeline complete. {}, {} converted, {} accepted, {} rejected.",
                            device_count_summary(&uuids, &detail_dir, &basic_dir),
                            converted,
                            accepted,
                            rejected
                        ),
                    );
                }
                Err(e) => {
                    done(false, &format!("Swissdamed push failed: {}", e));
                }
            }
        }
    }
}

/// Defensive pre-push normalization. The GDSN XSD requires `globalModelNumber`
/// inside every `globalModelInformation` element — a description-only element
/// fails the WHOLE CreateMany batch document with G361 ("General XSD failure")
/// + SCHEMA ("invalid child element 'globalModelDescription', expected
/// 'globalModelNumber'"). The v1.0.59 converter never emits such an element, but
/// a STALE firstbase output written by a pre-v1.0.59 converter can still sit in
/// `firstbase_json/`: the convert step hash-skips a device whose detail JSON is
/// unchanged, so its old broken output is never rewritten, and the push reads
/// every file on disk. One such file poisons its entire 100-item batch. Strip
/// any `GlobalModelInformation` entry lacking a non-empty `GlobalModelNumber`
/// here, at the push choke-point, regardless of which converter wrote the file.
/// Returns true if the document was modified.
fn sanitize_global_model_info(doc: &mut serde_json::Value) -> bool {
    let Some(ti) = doc.pointer_mut("/DraftItem/TradeItem") else {
        return false;
    };
    let Some(obj) = ti.as_object_mut() else {
        return false;
    };
    let Some(arr) = obj
        .get_mut("GlobalModelInformation")
        .and_then(|v| v.as_array_mut())
    else {
        return false;
    };
    let before = arr.len();
    arr.retain(|g| {
        g.get("GlobalModelNumber")
            .and_then(|v| v.as_str())
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    });
    let changed = arr.len() != before;
    if arr.is_empty() {
        obj.remove("GlobalModelInformation");
    }
    changed
}

/// `EffectiveDateTime` of a firstbase doc (ISO-8601 string; lexical order equals
/// chronological order for the converter's zero-padded UTC stamps). Empty when
/// absent. Used as the tie-break between two twins of the same regulation.
fn doc_effective_datetime(doc: &serde_json::Value) -> String {
    doc.pointer("/DraftItem/TradeItem/TradeItemSynchronisationDates/EffectiveDateTime")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// True when the draft doc is an MDR/IVDR (Regulation) device, false for a
/// legacy MDD/AIMDD/IVDD one. Used by the push-time GTIN dedup: a GTIN that
/// EUDAMED carries twice (legacy registration + MDR re-registration, e.g.
/// 04049154000074 on DE-MF-000017892) must keep the MDR twin. The old
/// discriminator "has a GlobalModelNumber" stopped working in v1.0.64, when
/// legacy devices started emitting the B-<GTIN> placeholder GMN too — the
/// tie-break then degenerated to directory order and could keep the MDD
/// (issue #51). Read the RegulatoryAct every converter path emits; for docs
/// without a RegulatedTradeItemModule fall back to "has a real GMN that is
/// not the legacy B-<GTIN> placeholder".
fn doc_is_regulation(doc: &serde_json::Value) -> bool {
    if let Some(act) = doc
        .pointer(
            "/DraftItem/TradeItem/RegulatedTradeItemModule/RegulatoryInformation/0/RegulatoryAct",
        )
        .and_then(|v| v.as_str())
    {
        return matches!(act, "MDR" | "IVDR");
    }
    let gtin = doc
        .pointer("/DraftItem/TradeItem/Gtin")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    doc.pointer("/DraftItem/TradeItem/GlobalModelInformation")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|g| g.get("GlobalModelNumber"))
        .and_then(|v| v.as_str())
        .map(|s| !s.is_empty() && s != format!("B-{gtin}"))
        .unwrap_or(false)
}

/// Cross-registration twin check (issue #52). The in-batch GTIN dedup only fires
/// when both twins sit in the same push; a *scoped* nightly push carries only the
/// changed UUIDs, so when EUDAMED bumps a legacy MDD/AIMDD/IVDD registration whose
/// GTIN is *also* held by an already-accepted MDR/IVDR twin (sitting in
/// `processed/`), the lone legacy twin goes out alone and SYS25-collides at GS1
/// with the catalogue item the MDR twin already created (same GTIN + provider +
/// market → one GS1 item; a non-newer LastChangedDateTime with changed attributes
/// → SYS25). Rejecting it is functionally correct (the good MDR record must not be
/// overwritten by the inferior legacy one) but produces recurring, misleading
/// SYS25 noise. This detects the case *before* the push: look up every OTHER UUID
/// EUDAMED lists under this GTIN and return true iff one of them has a converted
/// firstbase doc on disk (in `firstbase_json/` or `processed/`) that is MDR/IVDR.
/// Only positively-confirmed superior twins count — an unconverted/absent sibling
/// leaves the doc pushable (no false skips). Called only for legacy docs.
fn has_superior_regulation_twin(
    conn: &rusqlite::Connection,
    gtin: &str,
    self_uuid: &str,
    firstbase_dir: &std::path::Path,
    processed_dir: &std::path::Path,
) -> bool {
    let sibling_uuids: Vec<String> = {
        let mut stmt = match conn
            .prepare("SELECT uuid FROM listing_cache WHERE primary_di = ?1 AND uuid != ?2")
        {
            Ok(s) => s,
            Err(_) => return false,
        };
        let rows = stmt.query_map([gtin, self_uuid], |r| r.get::<_, String>(0));
        match rows {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => return false,
        }
    };
    for sib in sibling_uuids {
        let file = format!("{sib}.json");
        for dir in [firstbase_dir, processed_dir] {
            let path = dir.join(&file);
            if let Ok(content) = std::fs::read_to_string(&path) {
                if let Ok(doc) = serde_json::from_str::<serde_json::Value>(&content) {
                    if doc_is_regulation(&doc) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// GS1 910.005: `discontinuedDateTime`, if present, must be **greater than
/// `registrationDateTime`** — and GS1 stamps `registrationDateTime` itself at
/// push time. Our converter freezes `discontinuedDateTime` at convert time
/// (now + 1 day); when the push happens hours or days later, that frozen value
/// can be earlier than the push-time registration → 910.005 (31 NO_LONGER
/// devices rejected in the 2026-06-28 prod run). Re-stamp it, in memory and per
/// push, to **push-time + 2 days** so it is always safely after the registration
/// timestamp (the +2 day margin also covers a multi-hour bulk push whose later
/// batches register later). Only touches docs that already carry the field
/// (NO_LONGER devices); returns true if updated.
fn restamp_discontinued_date(
    doc: &mut serde_json::Value,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    // `CatalogueItemChildItemLink` is a SIBLING of `TradeItem` (under `DraftItem`,
    // and under each nested `CatalogueItem`), not a field inside TradeItem — so we
    // recurse over the container object, not the TradeItem.
    let Some(container) = doc.pointer_mut("/DraftItem") else {
        return false;
    };
    // Only NO_LONGER docs carry the field (converter emits it on the top level
    // whenever the device is discontinued); skip everything else.
    let present = container
        .pointer("/TradeItem/TradeItemSynchronisationDates/DiscontinuedDateTime")
        .and_then(|v| v.as_str())
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    if !present {
        return false;
    }
    // Base = push-time + 2 days (910.005: discontinuedDateTime must be after the
    // push-time registrationDateTime; +2d also covers a multi-hour bulk push).
    // Stagger down the hierarchy by 1 minute per level so every child is strictly
    // later than its parent (#55, Maik 10.08.2026 — 910.003 parent ≤ child,
    // 910.004/097.123 both satisfied when all levels carry it): top/outermost
    // (depth 0) earliest, the base-unit child (deepest) latest.
    let base = now + chrono::Duration::days(2);
    restamp_discontinued_tree(container, base, 0);
    true
}

/// Recursively (re)stamp `DiscontinuedDateTime` on a container's `TradeItem` and
/// every nested `CatalogueItemChildItemLink → CatalogueItem` child, `base + depth`
/// minutes so a lower level (higher depth) is always strictly later than its
/// parent. `container` is the `DraftItem` (top) or a nested `CatalogueItem` — both
/// hold `TradeItem` and `CatalogueItemChildItemLink` as siblings. Adds the field
/// on child levels that lack it — the #55 shape requires it on all levels.
fn restamp_discontinued_tree(
    container: &mut serde_json::Value,
    base: chrono::DateTime<chrono::Utc>,
    depth: i64,
) {
    let val = (base + chrono::Duration::minutes(depth))
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string();
    if let Some(obj) = container
        .pointer_mut("/TradeItem/TradeItemSynchronisationDates")
        .and_then(|sd| sd.as_object_mut())
    {
        obj.insert(
            "DiscontinuedDateTime".to_string(),
            serde_json::Value::String(val),
        );
    }
    if let Some(links) = container
        .get_mut("CatalogueItemChildItemLink")
        .and_then(|l| l.as_array_mut())
    {
        for link in links {
            if let Some(child) = link.pointer_mut("/CatalogueItem") {
                restamp_discontinued_tree(child, base, depth + 1);
            }
        }
    }
}

/// Re-stamp `LastChangeDateTime` to the push time (in memory, per push).
///
/// GDSN rule **G488 / SYS25**: `lastChangeDateTime` for a trade item must be the
/// same or later than the value previously sent for that GTIN. The converter
/// freezes `lastChangeDateTime` at **convert** time, but a re-push (pending-list
/// retry, `repush-srn`, Mode 3/4/5) re-sends the already-converted file without
/// reconverting — so it carries the stale convert-time stamp. If anything landed
/// a newer value at GS1 in between (a prior successful push, or a manual publish
/// by GS1 — the 31.07.2026 G488 on 72 devices Maik had hand-published the day
/// before), the stale re-push is < the stored value → G488. Stamping it to the
/// push time guarantees the re-push is always ≥ the previously-sent value.
/// Every doc carries the field; returns true when updated.
///
/// Stamps **every level** of the packaging hierarchy, not only the top-level
/// `TradeItem`: G488 is evaluated per GTIN, and a base unit nested under a CASE
/// (`CatalogueItemChildItemLink → CatalogueItem → TradeItem`) is its own trade
/// item at GS1. Until v1.0.107 only the top level was re-stamped, so a re-push
/// *without* `--reconvert` sent the children with their old convert-time value
/// and GS1 answered G488 on the child GTINs (XI round-2 repush 25.09.2026:
/// 3/100 and 12/100 docs per batch, all "Changed at" on packaged base units).
fn restamp_last_change_date(
    doc: &mut serde_json::Value,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    let Some(container) = doc.pointer_mut("/DraftItem") else {
        return false;
    };
    let new_val = now.format("%Y-%m-%dT%H:%M:%S").to_string();
    restamp_last_change_tree(container, &new_val)
}

/// Recursively set `LastChangeDateTime` on a container's `TradeItem` and every
/// nested `CatalogueItemChildItemLink → CatalogueItem` (same tree shape as
/// [`restamp_discontinued_tree`]). Returns true if at least one level was set.
fn restamp_last_change_tree(container: &mut serde_json::Value, val: &str) -> bool {
    let mut any = false;
    if let Some(obj) = container
        .pointer_mut("/TradeItem/TradeItemSynchronisationDates")
        .and_then(|sd| sd.as_object_mut())
    {
        obj.insert(
            "LastChangeDateTime".to_string(),
            serde_json::Value::String(val.to_string()),
        );
        any = true;
    }
    if let Some(links) = container
        .get_mut("CatalogueItemChildItemLink")
        .and_then(|l| l.as_array_mut())
    {
        for link in links {
            if let Some(child) = link.pointer_mut("/CatalogueItem") {
                any |= restamp_last_change_tree(child, val);
            }
        }
    }
    any
}

/// Collect **every** GTIN in a firstbase document — the top-level TradeItem plus
/// all nested `CatalogueItemChildItemLink` levels (base unit + inner packages).
///
/// A CreateMany document is rejected as a whole when ANY of its trade items fails
/// validation (GS1 returns one `TransactionException` per document, not per GTIN).
/// The per-item `AttributeException` that carries the failing GTIN can name a
/// **child** GTIN (e.g. a base unit's 097.123) rather than the document's top
/// GTIN, so a rejection check that only looks at `/DraftItem/TradeItem/Gtin`
/// silently counts the document ACCEPTED, moves it to `processed/`, and even
/// AddMany-publishes a draft that was never created. Checking the document's
/// full GTIN set against `rejected_gtins` closes that masking hole.
fn doc_all_gtins(doc: &serde_json::Value) -> Vec<String> {
    fn walk(node: &serde_json::Value, out: &mut Vec<String>) {
        if let Some(g) = node.pointer("/TradeItem/Gtin").and_then(|v| v.as_str()) {
            if !g.is_empty() {
                out.push(g.to_string());
            }
        }
        if let Some(links) = node
            .get("CatalogueItemChildItemLink")
            .and_then(|v| v.as_array())
        {
            for link in links {
                if let Some(ci) = link.get("CatalogueItem") {
                    walk(ci, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    if let Some(di) = doc.get("DraftItem") {
        walk(di, &mut out);
    }
    out
}

/// Push firstbase JSON files to GS1 Catalogue Item API
/// Push every pushable `firstbase_json/<uuid>.json` to the GS1 firstbase
/// Catalogue Item API. When `uuid_filter` is `Some`, only files whose stem
/// (the UUID) is in the set are pushed — used by the SRN-scoped modes
/// (GUI Mode 4/5/6 + CLI `repush-srn`) so an SRN-targeted run touches **only**
/// that SRN's devices and never drags the whole `firstbase_json/` retry backlog
/// (rejected files of other SRNs) into the push. `None` = push everything in the
/// directory (Mode 0/1/2/3 + `check`), the historical behaviour.
/// Suffix for GUI completion messages when a push had batch-level transport
/// failures — makes a partially-dead push visibly different from a clean one.
fn transport_failure_note(transport_failed: u32) -> String {
    if transport_failed == 0 {
        String::new()
    } else {
        format!(
            " WARNING: {} item(s) NOT delivered (GS1 batch transport failure) — run the push again.",
            transport_failed
        )
    }
}

/// Result of a firstbase push. `accepted`/`rejected` are file-level counts
/// (moved to `processed/` vs kept in `firstbase_json/` for retry).
/// `transport_failed` counts the items whose CreateMany batch never got a
/// validation verdict from GS1 — batch-level "unexpected error" with no
/// `Gs1ResponseMessage`, poll timeout, or poll network error (issue #50 /
/// GS1 ticket GDSN-10393). They are included in `rejected`, but unlike
/// per-item validation rejects (097.xxx) they are outages, not data
/// problems, so the nightly `check` keeps them on the pending-push list
/// and retries automatically.
pub struct PushOutcome {
    pub accepted: u32,
    pub rejected: u32,
    pub transport_failed: u32,
}

pub fn push_to_firstbase(
    settings: &Settings,
    log: &dyn Fn(&str),
    uuid_filter: Option<&std::collections::HashSet<String>>,
) -> anyhow::Result<PushOutcome> {
    let api_base = settings.firstbase_env.api_base();
    let env_label = match settings.firstbase_env {
        FirstbaseEnv::Test => "TEST",
        FirstbaseEnv::Production => "PRODUCTION",
    };
    log(&format!(
        "Firstbase environment: {} ({})",
        env_label, api_base
    ));
    let firstbase_dir = download::app_data_dir().join("firstbase_json");
    let processed_dir = firstbase_dir.join("processed");
    let _ = std::fs::create_dir_all(&processed_dir);

    if let Some(allow) = uuid_filter {
        log(&format!(
            "Scoped push: limited to this run's {} UUID(s) — other files in firstbase_json/ are left untouched.",
            allow.len()
        ));
    }

    // Collect pushable files (numeric GTIN). When a uuid_filter is set, skip any
    // file whose stem (UUID) is not in the allowlist — keeps an SRN-scoped run
    // from pushing unrelated rejected files left in firstbase_json/.
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    if firstbase_dir.exists() {
        for entry in std::fs::read_dir(&firstbase_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().map(|e| e == "json").unwrap_or(false) {
                if let Some(allow) = uuid_filter {
                    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                    if !allow.contains(stem) {
                        continue;
                    }
                }
                files.push(path);
            }
        }
    }

    // Basic guard (05.11.2026), for every caller incl. the GUI modes: a device
    // downloaded from the EUDAMED API (detail file present) whose Basic UDI-DI
    // file is missing would go out with defaults (EU_CLASS_I, no model number,
    // no AR) and be rejected (097.013/025/054/024). Hold it back; the next
    // download sees its cache as incomplete and fetches it again. Files from
    // other sources (no detail file) are not affected.
    let held: Vec<String> = {
        let data_dir = download::app_data_dir().join(download::DEFAULT_DATA_DIR);
        let has = |sub: &str, u: &str| {
            let d = data_dir.join(sub);
            [
                d.join(format!("{u}.json")),
                d.join("processed").join(format!("{u}.json")),
            ]
            .iter()
            .any(|p| std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false))
        };
        let mut held = Vec::new();
        files.retain(|p| {
            let u = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if has("detail", u) && !has("basic", u) {
                held.push(u.to_string());
                false
            } else {
                true
            }
        });
        held
    };
    if !held.is_empty() {
        log(&format!(
            "Basic guard: holding back {} device(s) without a Basic UDI-DI file (retried next download): {}",
            held.len(),
            held.join(", ")
        ));
    }

    if files.is_empty() {
        log("No firstbase JSON files to push.");
        return Ok(PushOutcome {
            accepted: 0,
            rejected: 0,
            transport_failed: 0,
        });
    }

    log(&format!("Found {} firstbase JSON files", files.len()));

    // Filter: only numeric GTINs (skip HIBC/IFA to prevent batch rejection)
    let mut pushable: Vec<(std::path::PathBuf, String, String, serde_json::Value)> = Vec::new();
    let mut skipped_no_gtin = 0;
    let mut sanitized = 0u32;
    let mut restamped = 0u32;
    // Single push-time reference so all docs in this run get a consistent
    // discontinuedDateTime safely after GS1's push-time registrationDateTime.
    let push_now = chrono::Utc::now();
    for f in &files {
        if let Ok(content) = std::fs::read_to_string(f) {
            if let Ok(mut doc) = serde_json::from_str::<serde_json::Value>(&content) {
                // Repair stale description-only globalModelInformation (G361/SCHEMA)
                // and rewrite the file so it stops failing future pushes.
                if sanitize_global_model_info(&mut doc) {
                    if let Ok(fixed) = serde_json::to_string_pretty(&doc) {
                        let _ = std::fs::write(f, fixed);
                    }
                    sanitized += 1;
                }
                // Re-stamp discontinuedDateTime to push-time + 2 days (in memory)
                // so NO_LONGER devices clear GS1 910.005 (must be > registration).
                if restamp_discontinued_date(&mut doc, push_now) {
                    restamped += 1;
                }
                // Re-stamp lastChangeDateTime to push time so a re-push of an
                // already-converted file is always >= the previously-sent value
                // (avoids GS1 G488 / SYS25 on pending-list retries and repushes).
                restamp_last_change_date(&mut doc, push_now);
                let gtin = doc
                    .pointer("/DraftItem/TradeItem/Gtin")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !gtin.is_empty() && gtin.chars().all(|c| c.is_ascii_digit()) {
                    let ident = doc
                        .pointer("/DraftItem/Identifier")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let uuid = ident.strip_prefix("Draft_").unwrap_or(&ident).to_string();
                    pushable.push((f.clone(), ident, uuid, doc));
                } else {
                    skipped_no_gtin += 1;
                }
            }
        }
    }

    // Deduplicate by GTIN: prefer MDR/IVDR over legacy MDD/AIMDD/IVDD, decided
    // by the doc's RegulatoryAct (see doc_is_regulation — a GlobalModelNumber no
    // longer discriminates since legacy carries the B-<GTIN> placeholder, #51).
    // Move losing duplicates to processed/ so they don't get re-pushed (Issue #8)
    let before_dedup = pushable.len();
    {
        let mut seen: std::collections::HashMap<String, (usize, bool)> =
            std::collections::HashMap::new();
        let mut to_remove: Vec<usize> = Vec::new();
        for (i, (_, _, _, doc)) in pushable.iter().enumerate() {
            let gtin = doc
                .pointer("/DraftItem/TradeItem/Gtin")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let is_regulation = doc_is_regulation(doc);
            if let Some(&(prev_idx, prev_is_regulation)) = seen.get(&gtin) {
                // Duplicate GTIN — keep the MDR/IVDR twin; on a regulation tie keep
                // the doc with the LATER EffectiveDateTime (= the more recently
                // changed EUDAMED record, v1.0.108), and only on a full tie the first.
                // Before, a tie kept the first-seen doc, which on 25.09.2026 dropped
                // the freshly changed MDR twin 7a647260 of 04049154460649 (BUDI v2)
                // in favour of its stale sibling 5cfd66a6 (v1).
                let newer =
                    doc_effective_datetime(doc) > doc_effective_datetime(&pushable[prev_idx].3);
                let (keep, drop) = if (is_regulation && !prev_is_regulation)
                    || (is_regulation == prev_is_regulation && newer)
                {
                    seen.insert(gtin.clone(), (i, is_regulation));
                    (i, prev_idx)
                } else {
                    (prev_idx, i)
                };
                to_remove.push(drop);
                log(&format!(
                    "Dedup GTIN {}: keeping {} ({}), dropping {} ({})",
                    gtin,
                    pushable[keep].2,
                    if doc_is_regulation(&pushable[keep].3) {
                        "MDR/IVDR"
                    } else {
                        "legacy"
                    },
                    pushable[drop].2,
                    if doc_is_regulation(&pushable[drop].3) {
                        "MDR/IVDR"
                    } else {
                        "legacy"
                    },
                ));
            } else {
                seen.insert(gtin, (i, is_regulation));
            }
        }
        to_remove.sort_unstable_by(|a, b| b.cmp(a));
        for idx in to_remove {
            let (path, _, _, _) = &pushable[idx];
            if let Some(name) = path.file_name() {
                let dest = processed_dir.join(name);
                let _ = std::fs::rename(path, &dest);
            }
            pushable.remove(idx);
        }
    }
    let deduped = before_dedup - pushable.len();

    // Cross-registration dedup (issue #52): a legacy MDD/AIMDD/IVDD doc alone in
    // this (scoped) batch whose GTIN is already held by an accepted MDR/IVDR twin
    // on disk would SYS25-collide at GS1 with the item that twin created. Drop it
    // here — the same MDR-over-legacy precedence as the in-batch dedup, extended
    // to the split-across-runs case. Only legacy docs are candidates; a positively
    // confirmed superior twin is required (absent/unconverted sibling → keep).
    let mut cross_dropped = 0u32;
    {
        let db_path = download::app_data_dir()
            .join("db")
            .join("version_tracking.db");
        if let Ok(conn) = crate::version_db::open_db(&db_path) {
            let mut to_remove: Vec<usize> = Vec::new();
            for (i, (_, _, uuid, doc)) in pushable.iter().enumerate() {
                if doc_is_regulation(doc) {
                    continue; // never drop an MDR/IVDR twin
                }
                let gtin = doc
                    .pointer("/DraftItem/TradeItem/Gtin")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if gtin.is_empty() {
                    continue;
                }
                if has_superior_regulation_twin(&conn, gtin, uuid, &firstbase_dir, &processed_dir) {
                    log(&format!(
                        "Skip GTIN {}: superior MDR/IVDR twin already loaded, dropping legacy {} (SYS25 avoidance, #52)",
                        gtin, uuid
                    ));
                    to_remove.push(i);
                }
            }
            to_remove.sort_unstable_by(|a, b| b.cmp(a));
            for idx in to_remove {
                let (path, _, _, _) = &pushable[idx];
                if let Some(name) = path.file_name() {
                    let dest = processed_dir.join(name);
                    let _ = std::fs::rename(path, &dest);
                }
                pushable.remove(idx);
                cross_dropped += 1;
            }
        }
    }

    log(&format!("{} files with numeric GTIN (pushable), {} skipped (no GTIN), {} deduped (same GTIN, moved to processed/)", pushable.len(), skipped_no_gtin, deduped));
    if cross_dropped > 0 {
        log(&format!(
            "Cross-registration dedup: dropped {} legacy twin(s) whose GTIN an MDR/IVDR twin already loaded (moved to processed/, #52)",
            cross_dropped
        ));
    }
    if sanitized > 0 {
        log(&format!(
            "Repaired {} stale file(s): dropped description-only globalModelInformation (G361/SCHEMA)",
            sanitized
        ));
    }
    if restamped > 0 {
        log(&format!(
            "Re-stamped discontinuedDateTime to push-time +2d on {} NO_LONGER device(s) (GS1 910.005)",
            restamped
        ));
    }
    if pushable.is_empty() {
        return Ok(PushOutcome {
            accepted: 0,
            rejected: 0,
            transport_failed: 0,
        });
    }

    // --- Helper: HTTP POST with JSON ---
    let http_agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .new_agent();
    let http_post = |url: &str, auth: &str, body: &str| -> anyhow::Result<String> {
        let mut req = http_agent
            .post(url)
            .header("Content-Type", "application/json");
        if !auth.is_empty() {
            req = req.header("Authorization", &format!("bearer {}", auth));
        }
        let mut resp = req.send(body.as_bytes())?;
        let status = resp.status();
        let resp_body = resp.body_mut().read_to_string()?;
        if status.as_u16() >= 400 {
            Err(anyhow::anyhow!("http {}: {}", status, resp_body))
        } else {
            Ok(resp_body)
        }
    };

    // --- Get token (with retry) ---
    let get_token = |email: &str, password: &str, gln: &str| -> anyhow::Result<String> {
        let body = serde_json::json!({
            "UserEmail": email,
            "Password": password,
            "Gln": gln,
        });
        for attempt in 1..=3 {
            match http_post(
                &format!("{}/Account/Token", api_base),
                "",
                &body.to_string(),
            ) {
                Ok(token_raw) => {
                    let token = token_raw.trim_matches('"').to_string();
                    if token.len() > 20 {
                        return Ok(token);
                    }
                }
                Err(e) => {
                    if attempt < 3 {
                        std::thread::sleep(std::time::Duration::from_secs(10));
                    } else {
                        return Err(anyhow::anyhow!("Token failed after 3 attempts: {}", e));
                    }
                }
            }
        }
        Err(anyhow::anyhow!("Token failed"))
    };

    log("[Push] Getting token...");
    let mut token = get_token(
        &settings.firstbase_email,
        &settings.firstbase_password,
        &settings.provider_gln,
    )?;
    log(&format!("Token obtained ({} chars)", token.len()));

    let mut total_accepted: u32 = 0;
    let mut total_rejected: u32 = 0;
    let batch_size = 100;

    // Collect detailed results for HTML log
    let mut accepted_ids: Vec<String> = Vec::new();
    let mut rejected_gtins: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut error_details: Vec<(String, String, String, String, String)> = Vec::new(); // (identifier, gtin, error_code, attribute_name, description)
    let mut raw_responses: Vec<String> = Vec::new();

    // --- CreateMany in batches ---
    let total = pushable.len();
    let mut all_publish_items: Vec<serde_json::Value> = Vec::new();
    // Items whose CreateMany batch never got a validation verdict from GS1
    // (batch-level transport failure / poll timeout) — see PushOutcome.
    let mut transport_failed_items: u32 = 0;

    for (bi, batch) in pushable.chunks(batch_size).enumerate() {
        let batch_start = bi * batch_size + 1;
        let batch_end = (batch_start + batch.len()).min(total);
        log(&format!(
            "[Push] CreateMany batch {}: items {}-{} of {}",
            bi + 1,
            batch_start,
            batch_end,
            total
        ));

        // Build payload — double-check GTIN filter to prevent batch rejection
        let items: Vec<serde_json::Value> = batch
            .iter()
            .filter_map(|(_, _, _, doc)| {
                let draft = doc.get("DraftItem")?;
                let gtin = draft.pointer("/TradeItem/Gtin")?.as_str()?;
                if gtin.is_empty() || !gtin.chars().all(|c| c.is_ascii_digit()) {
                    return None;
                }
                let mut item = serde_json::json!({
                    "Identifier": draft.get("Identifier")?,
                    "TradeItem": draft.get("TradeItem")?,
                });
                if let Some(children) = draft.get("CatalogueItemChildItemLink") {
                    item.as_object_mut()?
                        .insert("CatalogueItemChildItemLink".into(), children.clone());
                }
                Some(item)
            })
            .collect();

        let payload = serde_json::json!({
            "DocumentCommand": "Add",
            "Items": items,
        });

        // Submit with retry for 429
        let mut req_id = String::new();
        for attempt in 1..=3 {
            match http_post(
                &format!("{}/CatalogueItem/Live/CreateMany", api_base),
                &token,
                &payload.to_string(),
            ) {
                Ok(resp_body) => {
                    if let Ok(body) = serde_json::from_str::<serde_json::Value>(&resp_body) {
                        req_id = body
                            .get("RequestIdentifier")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                    }
                    break;
                }
                Err(e) if e.to_string().contains("429") => {
                    log(&format!(
                        "  429 rate limited — waiting 60s (attempt {}/3)",
                        attempt
                    ));
                    std::thread::sleep(std::time::Duration::from_secs(60));
                }
                Err(e) => {
                    let err_str = e.to_string();
                    log(&format!(
                        "  CreateMany error: {}",
                        &err_str[..err_str.len().min(500)]
                    ));
                    // Try to parse error response body for details (after "http NNN: ")
                    if let Some(json_start) = err_str.find('{') {
                        if let Ok(body) =
                            serde_json::from_str::<serde_json::Value>(&err_str[json_start..])
                        {
                            raw_responses
                                .push(serde_json::to_string_pretty(&body).unwrap_or_default());
                            // Parse RequestIdentifier if present
                            if let Some(rid) =
                                body.get("RequestIdentifier").and_then(|v| v.as_str())
                            {
                                req_id = rid.to_string();
                            }
                        }
                    }
                    break;
                }
            }
        }

        if req_id.is_empty() {
            log(&format!(
                "  FAIL: no RequestIdentifier — marking all {} items as rejected",
                batch.len()
            ));
            total_rejected += batch.len() as u32;
            // Mark all GTINs in this batch as rejected
            for (_, _, _, doc) in batch {
                let gtin = doc
                    .pointer("/DraftItem/TradeItem/Gtin")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !gtin.is_empty() {
                    rejected_gtins.insert(gtin.to_string());
                }
            }
            continue;
        }

        log(&format!("  Submitted: {}", req_id));

        // Collect publish items for this batch. They are committed to the global
        // publish list only after the CreateMany batch clears the document-level
        // validation gate below — a batch that fails XSD validation created no
        // Live items, so publishing them would be meaningless.
        let mut batch_publish_items: Vec<serde_json::Value> = Vec::new();
        for (_, ident, _, doc) in batch {
            let gtin = doc
                .pointer("/DraftItem/TradeItem/Gtin")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let tm = doc
                .pointer("/DraftItem/TradeItem/TargetMarket/TargetMarketCountryCode/Value")
                .and_then(|v| v.as_str())
                .unwrap_or("097");
            batch_publish_items.push(serde_json::json!({
                "Identifier": ident,
                "DataSource": settings.provider_gln,
                "Gtin": gtin,
                "TargetMarket": tm,
                "PublishToGln": [settings.publish_to_gln],
            }));
        }

        // Document/XSD-level errors (e.g. G361 + SCHEMA) collected during polling.
        // When non-empty, the whole CreateMany batch document was rejected and
        // none of its items were created Live.
        let mut batch_doc_errors: Vec<(String, String)> = Vec::new();
        // Batch-level transport failure (issue #50 / GS1 ticket GDSN-10393):
        // GS1 never processed the batch, so its items got no validation
        // verdict at all. Distinguished from document-level rejects so the
        // nightly `check` keeps these on the pending-push list for retry.
        let mut batch_transport_failed = false;
        // Whether any poll returned a terminal status (Done/Failed). If the
        // poll loop ends without one (timeout or poll network error), the
        // batch outcome is UNKNOWN — treating it as accepted would be the
        // same phantom-success masking as issue #50.
        let mut got_terminal = false;

        // Poll until Done
        for poll in 1..=24 {
            std::thread::sleep(std::time::Duration::from_secs(15));
            let poll_body = serde_json::json!({
                "RequestIdentifier": req_id,
                "IncludeGs1Response": true,
            });
            match http_post(
                &format!("{}/RequestStatus/Get", api_base),
                &token,
                &poll_body.to_string(),
            ) {
                Ok(resp_body) => {
                    if let Ok(body) = serde_json::from_str::<serde_json::Value>(&resp_body) {
                        let status = body
                            .get("Status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unknown");
                        if status == "Done" || status == "Failed" {
                            got_terminal = true;
                            raw_responses
                                .push(serde_json::to_string_pretty(&body).unwrap_or_default());
                            let gs1 = body.pointer("/Gs1ResponseMessage/GS1Response");
                            let mut batch_accepted = 0u32;
                            let mut batch_rejected = 0u32;
                            // Status=Failed with NO GS1Response at all (only an
                            // ErrorDetails string, "Workflow ID: N/A") = GS1 never
                            // processed the batch. Without this branch the batch
                            // yields 0 errors and every item is silently counted
                            // ACCEPTED (issue #50: the Mode-5 log claimed 158/0
                            // while a 100-item batch was never created).
                            if status == "Failed"
                                && gs1
                                    .and_then(|v| v.as_array())
                                    .map_or(true, |r| r.is_empty())
                            {
                                let details = body
                                    .get("ErrorDetails")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("(no ErrorDetails)")
                                    .replace(['\r', '\n'], " ");
                                batch_transport_failed = true;
                                batch_rejected += 1;
                                batch_doc_errors.push((
                                    "BATCH_FAILED".to_string(),
                                    details.chars().take(300).collect(),
                                ));
                            }
                            if let Some(responses) = gs1.and_then(|v| v.as_array()) {
                                for r in responses {
                                    // Accepted
                                    if let Some(tr) =
                                        r.get("TransactionResponse").and_then(|v| v.as_array())
                                    {
                                        for t in tr {
                                            batch_accepted += 1;
                                            if let Some(ident) = t
                                                .pointer("/TransactionIdentifier/Value")
                                                .and_then(|v| v.as_str())
                                            {
                                                accepted_ids.push(ident.to_string());
                                            }
                                        }
                                    }
                                    // Errors from TransactionException
                                    if let Some(te) =
                                        r.get("TransactionException").and_then(|v| v.as_array())
                                    {
                                        for exc in te {
                                            let ident = exc
                                                .pointer("/TransactionIdentifier/Value")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("");
                                            for ce in exc
                                                .get("CommandException")
                                                .and_then(|v| v.as_array())
                                                .unwrap_or(&vec![])
                                            {
                                                for de in ce
                                                    .get("DocumentException")
                                                    .and_then(|v| v.as_array())
                                                    .unwrap_or(&vec![])
                                                {
                                                    let doc_id = de
                                                        .pointer("/DocumentIdentifier/Value")
                                                        .and_then(|v| v.as_str())
                                                        .unwrap_or(ident);
                                                    for ae in de
                                                        .get("AttributeException")
                                                        .and_then(|v| v.as_array())
                                                        .unwrap_or(&vec![])
                                                    {
                                                        let gtin = ae
                                                            .get("Gtin")
                                                            .and_then(|v| v.as_str())
                                                            .unwrap_or("");
                                                        let attr_name = ae
                                                            .get("AttributeName")
                                                            .and_then(|v| v.as_str())
                                                            .unwrap_or("");
                                                        if !gtin.is_empty() {
                                                            rejected_gtins.insert(gtin.to_string());
                                                        }
                                                        for err in ae
                                                            .get("GS1Error")
                                                            .and_then(|v| v.as_array())
                                                            .unwrap_or(&vec![])
                                                        {
                                                            batch_rejected += 1;
                                                            let code = err
                                                                .get("ErrorCode")
                                                                .and_then(|v| v.as_str())
                                                                .unwrap_or("");
                                                            let desc = err
                                                                .get("ErrorDescription")
                                                                .and_then(|v| v.as_str())
                                                                .unwrap_or("");
                                                            error_details.push((
                                                                doc_id.to_string(),
                                                                gtin.to_string(),
                                                                code.to_string(),
                                                                attr_name.to_string(),
                                                                desc.chars().take(1000).collect(),
                                                            ));
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    // Errors from GS1Exception
                                    if let Some(ge) =
                                        r.get("GS1Exception").and_then(|v| v.as_array())
                                    {
                                        for exc in ge {
                                            if let Some(obj) = exc.as_object() {
                                                // Document-level errors sit as a
                                                // direct GS1Error array on the
                                                // GS1Exception (no CommandException /
                                                // per-item GTIN). These fail the whole
                                                // batch document — e.g. a G361 XSD
                                                // failure from one invalid item.
                                                for err in obj
                                                    .get("GS1Error")
                                                    .and_then(|v| v.as_array())
                                                    .unwrap_or(&vec![])
                                                {
                                                    let code = err
                                                        .get("ErrorCode")
                                                        .and_then(|v| v.as_str())
                                                        .unwrap_or("");
                                                    let desc = err
                                                        .get("ErrorDescription")
                                                        .and_then(|v| v.as_str())
                                                        .unwrap_or("");
                                                    batch_rejected += 1;
                                                    batch_doc_errors.push((
                                                        code.to_string(),
                                                        desc.chars().take(1000).collect(),
                                                    ));
                                                }
                                                for ce in obj
                                                    .get("CommandException")
                                                    .and_then(|v| v.as_array())
                                                    .unwrap_or(&vec![])
                                                {
                                                    for de in ce
                                                        .get("DocumentException")
                                                        .and_then(|v| v.as_array())
                                                        .unwrap_or(&vec![])
                                                    {
                                                        let doc_id = de
                                                            .pointer("/DocumentIdentifier/Value")
                                                            .and_then(|v| v.as_str())
                                                            .unwrap_or("");
                                                        for ae in de
                                                            .get("AttributeException")
                                                            .and_then(|v| v.as_array())
                                                            .unwrap_or(&vec![])
                                                        {
                                                            let gtin = ae
                                                                .get("Gtin")
                                                                .and_then(|v| v.as_str())
                                                                .unwrap_or("");
                                                            let attr_name = ae
                                                                .get("AttributeName")
                                                                .and_then(|v| v.as_str())
                                                                .unwrap_or("");
                                                            if !gtin.is_empty() {
                                                                rejected_gtins
                                                                    .insert(gtin.to_string());
                                                            }
                                                            for err in ae
                                                                .get("GS1Error")
                                                                .and_then(|v| v.as_array())
                                                                .unwrap_or(&vec![])
                                                            {
                                                                batch_rejected += 1;
                                                                let code = err
                                                                    .get("ErrorCode")
                                                                    .and_then(|v| v.as_str())
                                                                    .unwrap_or("");
                                                                let desc = err
                                                                    .get("ErrorDescription")
                                                                    .and_then(|v| v.as_str())
                                                                    .unwrap_or("");
                                                                error_details.push((
                                                                    doc_id.to_string(),
                                                                    gtin.to_string(),
                                                                    code.to_string(),
                                                                    attr_name.to_string(),
                                                                    desc.chars()
                                                                        .take(200)
                                                                        .collect(),
                                                                ));
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            total_accepted += batch_accepted;
                            total_rejected += batch_rejected;
                            log(&format!(
                                "  Poll {}: {} ({} accepted, {} errors)",
                                poll, status, batch_accepted, batch_rejected
                            ));
                            break;
                        }
                        if poll % 4 == 0 {
                            log(&format!("  Poll {}: {}", poll, status));
                        }
                    }
                }
                Err(e) => {
                    log(&format!("  Poll error: {}", e));
                    break;
                }
            }
        }

        // Poll loop ended without a terminal Done/Failed status (24-poll
        // timeout or a poll network error): the batch outcome is unconfirmed.
        // Treat as a transport failure — keep the items for retry instead of
        // silently counting them accepted.
        if !got_terminal && batch_doc_errors.is_empty() {
            batch_transport_failed = true;
            total_rejected += 1;
            batch_doc_errors.push((
                "BATCH_UNCONFIRMED".to_string(),
                "No terminal status from RequestStatus/Get (poll timeout or network error) — batch delivery unconfirmed".to_string(),
            ));
        }

        // A document/XSD-level failure (G361 + SCHEMA) fails the ENTIRE CreateMany
        // batch document — none of its items were created Live. Mark them all
        // rejected so they are kept in firstbase_json/ for retry and reported
        // honestly, instead of being silently moved to processed/ as "accepted",
        // and do not publish them via AddMany. (Fixes the masking where a failed
        // CreateMany batch — e.g. the v1.0.58 legacy-MDD globalModelDescription
        // schema error — still reported every item as accepted.)
        if batch_doc_errors.is_empty() {
            // Publish only the documents that actually cleared validation. A
            // per-item AttributeException on ANY of a document's GTINs (top OR a
            // child level, e.g. a base unit's 097.123) rejects the whole document
            // at CreateMany — it was never created Live, so publishing it via
            // AddMany would push a non-existent draft. Filter those out here
            // (batch and batch_publish_items are built in lockstep, same order).
            for ((_, _, _, doc), pub_item) in batch.iter().zip(batch_publish_items.iter()) {
                let doc_rejected = doc_all_gtins(doc)
                    .iter()
                    .any(|g| rejected_gtins.contains(g));
                if !doc_rejected {
                    all_publish_items.push(pub_item.clone());
                }
            }
        } else {
            let codes = {
                let mut c: Vec<&str> = batch_doc_errors.iter().map(|(c, _)| c.as_str()).collect();
                c.sort();
                c.dedup();
                c.join(",")
            };
            if batch_transport_failed {
                transport_failed_items += batch.len() as u32;
                log(&format!(
                    "  Batch {} TRANSPORT FAILURE ({}) — GS1 never processed the batch; all {} item(s) kept for retry, not publishing",
                    bi + 1,
                    codes,
                    batch.len()
                ));
            } else {
                log(&format!(
                    "  Batch {} REJECTED at document level ({}) — marking all {} item(s) rejected, not publishing",
                    bi + 1,
                    codes,
                    batch.len()
                ));
            }
            for (_, ident, _, doc) in batch {
                let gtin = doc
                    .pointer("/DraftItem/TradeItem/Gtin")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !gtin.is_empty() {
                    rejected_gtins.insert(gtin.to_string());
                }
                // Attribute each batch-level error to every item in the batch so
                // the per-device push_log error_code and push_error rows are populated.
                for (code, desc) in &batch_doc_errors {
                    error_details.push((
                        ident.to_string(),
                        gtin.to_string(),
                        code.clone(),
                        if batch_transport_failed {
                            "(batch transport)".to_string()
                        } else {
                            "(document-level)".to_string()
                        },
                        desc.clone(),
                    ));
                }
            }
        }

        // Throttle between batches
        std::thread::sleep(std::time::Duration::from_secs(8));
    }

    // --- AddMany: publish to recipient ---
    if !all_publish_items.is_empty() && !settings.publish_to_gln.is_empty() {
        log(&format!("[Push] Refreshing token before AddMany..."));
        token = get_token(
            &settings.firstbase_email,
            &settings.firstbase_password,
            &settings.provider_gln,
        )?;

        log(&format!(
            "[Push] Publishing {} items via AddMany to {}...",
            all_publish_items.len(),
            settings.publish_to_gln
        ));

        for (pi, pub_batch) in all_publish_items.chunks(batch_size).enumerate() {
            let payload = serde_json::json!({ "Items": pub_batch });

            for attempt in 1..=3 {
                match http_post(
                    &format!("{}/CatalogueItemPublication/AddMany", api_base),
                    &token,
                    &payload.to_string(),
                ) {
                    Ok(resp_body) => {
                        let pub_req_id = serde_json::from_str::<serde_json::Value>(&resp_body)
                            .ok()
                            .and_then(|b| {
                                b.get("RequestIdentifier")?.as_str().map(|s| s.to_string())
                            })
                            .unwrap_or_default();
                        if !pub_req_id.is_empty() {
                            log(&format!("  AddMany batch {}: {}", pi + 1, pub_req_id));
                            // Poll AddMany
                            for poll in 1..=24 {
                                std::thread::sleep(std::time::Duration::from_secs(15));
                                let poll_body = serde_json::json!({
                                    "RequestIdentifier": pub_req_id,
                                    "IncludeGs1Response": true,
                                });
                                if let Ok(poll_resp) = http_post(
                                    &format!("{}/RequestStatus/Get", api_base),
                                    &token,
                                    &poll_body.to_string(),
                                ) {
                                    if let Ok(body) =
                                        serde_json::from_str::<serde_json::Value>(&poll_resp)
                                    {
                                        let status = body
                                            .get("Status")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("unknown");
                                        if status == "Done" || status == "Failed" {
                                            log(&format!("  AddMany poll {}: {}", poll, status));
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        break;
                    }
                    Err(e) if e.to_string().contains("429") => {
                        log(&format!(
                            "  AddMany 429 — waiting 60s (attempt {}/3)",
                            attempt
                        ));
                        std::thread::sleep(std::time::Duration::from_secs(60));
                    }
                    Err(e) => {
                        log(&format!("  AddMany error: {}", e));
                        break;
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(8));
        }
    }

    // --- Store everything in SQLite DB ---
    let db_path = download::app_data_dir()
        .join("db")
        .join("version_tracking.db");
    let conn = match rusqlite::Connection::open(&db_path) {
        Ok(c) => c,
        Err(e) => {
            log(&format!("[Push] DB error: {}", e));
            return Ok(PushOutcome {
                accepted: 0,
                rejected: 0,
                transport_failed: transport_failed_items,
            });
        }
    };
    let _ = conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS push_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT, uuid TEXT NOT NULL, gtin TEXT NOT NULL DEFAULT '',
            pushed_at TEXT NOT NULL, request_id TEXT, status TEXT NOT NULL,
            error_code TEXT, error_msg TEXT, publish_gln TEXT,
            firstbase_env TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS push_session (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_ts TEXT NOT NULL,
            version TEXT NOT NULL,
            publish_gln TEXT NOT NULL,
            total_pushable INTEGER NOT NULL DEFAULT 0,
            skipped_no_gtin INTEGER NOT NULL DEFAULT 0,
            total_accepted INTEGER NOT NULL DEFAULT 0,
            total_rejected INTEGER NOT NULL DEFAULT 0,
            firstbase_env TEXT NOT NULL DEFAULT '',
            api_base TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS push_error (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id INTEGER NOT NULL,
            uuid TEXT NOT NULL DEFAULT '',
            gtin TEXT NOT NULL DEFAULT '',
            error_code TEXT NOT NULL DEFAULT '',
            attribute_name TEXT NOT NULL DEFAULT '',
            error_description TEXT NOT NULL DEFAULT '',
            FOREIGN KEY (session_id) REFERENCES push_session(id)
        );
    ",
    );
    // Migrations for existing DBs — column adds are idempotent failures if present.
    let _ = conn.execute(
        "ALTER TABLE push_error ADD COLUMN attribute_name TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = conn.execute(
        "ALTER TABLE push_log ADD COLUMN firstbase_env TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = conn.execute(
        "ALTER TABLE push_session ADD COLUMN firstbase_env TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = conn.execute(
        "ALTER TABLE push_session ADD COLUMN api_base TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_push_log_env     ON push_log(firstbase_env);
         CREATE INDEX IF NOT EXISTS idx_push_session_env ON push_session(firstbase_env);",
    );

    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let env_label = match settings.firstbase_env {
        FirstbaseEnv::Test => "Test",
        FirstbaseEnv::Production => "Production",
    };
    let api_base_str = settings.firstbase_env.api_base();

    // Insert push session (accepted/rejected updated after file move)
    let _ = conn.execute(
        "INSERT INTO push_session (session_ts, version, publish_gln, total_pushable, skipped_no_gtin, total_accepted, total_rejected, firstbase_env, api_base) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        rusqlite::params![now, env!("CARGO_PKG_VERSION"), settings.publish_to_gln, pushable.len(), skipped_no_gtin, 0, 0, env_label, api_base_str],
    );
    let session_id = conn.last_insert_rowid();

    // Build GTIN → UUID lookup from pushable items
    let gtin_to_uuid: std::collections::HashMap<String, String> = pushable
        .iter()
        .filter_map(|(_, _, uuid, doc)| {
            let gtin = doc
                .pointer("/DraftItem/TradeItem/Gtin")
                .and_then(|v| v.as_str())?
                .to_string();
            if gtin.is_empty() {
                return None;
            }
            Some((gtin, uuid.clone()))
        })
        .collect();

    // Insert error details with UUID and attribute_name
    for (_, gtin, code, attr_name, desc) in &error_details {
        let uuid = gtin_to_uuid.get(gtin).cloned().unwrap_or_default();
        let _ = conn.execute(
            "INSERT INTO push_error (session_id, uuid, gtin, error_code, attribute_name, error_description) VALUES (?1,?2,?3,?4,?5,?6)",
            rusqlite::params![session_id, uuid, gtin, code, attr_name, desc],
        );
    }

    // Insert per-item push_log with ACCEPTED/REJECTED + error codes
    let mut logged = 0;
    let mut accepted_here: Vec<String> = Vec::new();
    for (_, _, uuid, doc) in &pushable {
        let gtin = doc
            .pointer("/DraftItem/TradeItem/Gtin")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        // A document is rejected if ANY of its GTINs (top OR a child level) was
        // rejected — a child-level 097.xxx rejects the whole CreateMany document.
        let doc_gtins = doc_all_gtins(doc);
        let status = if doc_gtins.iter().any(|g| rejected_gtins.contains(g)) {
            "REJECTED"
        } else {
            "ACCEPTED"
        };
        // Collect error codes across all of this document's GTINs (the failing
        // attribute may be reported against a child GTIN, not the top one).
        let error_codes: Vec<&str> = error_details
            .iter()
            .filter(|(_, g, _, _, _)| doc_gtins.iter().any(|dg| dg == g))
            .map(|(_, _, c, _, _)| c.as_str())
            .collect();
        let error_code_str = if error_codes.is_empty() {
            String::new()
        } else {
            let mut dedup: Vec<&str> = error_codes.clone();
            dedup.sort();
            dedup.dedup();
            dedup.join(",")
        };
        let _ = conn.execute(
            "INSERT INTO push_log (uuid,gtin,pushed_at,status,error_code,publish_gln,firstbase_env) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            rusqlite::params![uuid, gtin, now, status, error_code_str, settings.publish_to_gln, env_label],
        );
        if status == "ACCEPTED" {
            accepted_here.push(uuid.clone());
        }
        logged += 1;
    }
    log(&format!(
        "[Push] Logged {} items to push_log DB (session {})",
        logged, session_id
    ));
    if matches!(settings.firstbase_env, FirstbaseEnv::Production) {
        // Only Production: udi_versions has no environment, and a TEST push
        // must not make the nightly treat a device as delivered to Production.
        let indexed = crate::download::index_delivered_versions(&accepted_here);
        if indexed > 0 {
            log(&format!(
                "[Push] Indexed {} delivered detail version(s) in udi_versions",
                indexed
            ));
        }
        let n = crate::download::mark_outdated_delivered(&accepted_here);
        if n > 0 {
            log(&format!(
                "[Push] {} outdated device(s) delivered in their current version — removed from outdated_uuids.txt",
                n
            ));
        }
    }

    // Move only ACCEPTED files to processed/ — rejected files stay for retry
    let mut moved = 0;
    let mut kept = 0;
    for (path, _, _, doc) in &pushable {
        // Keep the file for retry if ANY of its GTINs (top or a child level) was
        // rejected — a child-level reject means the whole document failed.
        if doc_all_gtins(doc)
            .iter()
            .any(|g| rejected_gtins.contains(g))
        {
            kept += 1;
            continue;
        }
        if let Some(name) = path.file_name() {
            let dest = processed_dir.join(name);
            if std::fs::rename(path, &dest).is_ok() {
                moved += 1;
            }
        }
    }
    log(&format!(
        "[Push] Moved {} accepted files to processed/, {} rejected files kept for retry",
        moved, kept
    ));
    log(&format!(
        "[Push] API response: {} error entries from {} rejected devices",
        total_rejected,
        rejected_gtins.len()
    ));
    if transport_failed_items > 0 {
        log(&format!(
            "[Push] WARNING: {} item(s) were in CreateMany batch(es) GS1 never processed (transport failure) — NOT delivered, kept for retry",
            transport_failed_items
        ));
    }

    // Update session with file-level counts
    let _ = conn.execute(
        "UPDATE push_session SET total_accepted=?1, total_rejected=?2 WHERE id=?3",
        rusqlite::params![moved, kept, session_id],
    );

    // --- Generate HTML log from DB ---
    // Logs are split per environment so Test and Production are never mixed:
    //   log/firstbase_test/<ts>.log.html
    //   log/firstbase_prod/<ts>.log.html
    let env_subdir = match settings.firstbase_env {
        FirstbaseEnv::Test => "firstbase_test",
        FirstbaseEnv::Production => "firstbase_prod",
    };
    let log_dir = download::app_data_dir().join("log").join(env_subdir);
    let _ = std::fs::create_dir_all(&log_dir);
    let log_file = log_dir.join(format!(
        "{}.log.html",
        chrono::Local::now().format("%H.%M_%d.%m.%Y")
    ));
    let html = generate_push_html(&conn, session_id, &raw_responses)
        .map_err(|e| anyhow::anyhow!("Failed to generate push HTML log: {}", e))?;
    let _ = std::fs::write(&log_file, &html);
    log(&format!("[Push] HTML log: {}", log_file.display()));

    // Return file-level counts (not API-level error counts)
    Ok(PushOutcome {
        accepted: moved as u32,
        rejected: kept as u32,
        transport_failed: transport_failed_items,
    })
}

/// Load the embedded app icon as an `egui::IconData`.
/// Push pre-built Swissdamed JSON files to the Swissdamed M2M API.
/// If `uuid_filter` is Some, only push files matching those UUIDs.
/// If None, push all files in swissdamed_json/ (used by Repush).
fn push_to_swissdamed(
    settings: &Settings,
    log: &dyn Fn(&str),
    uuid_filter: Option<&[String]>,
) -> anyhow::Result<(u32, u32)> {
    let base_url = if settings.swissdamed_base_url.is_empty() {
        "https://playground.swissdamed.ch".to_string()
    } else {
        settings.swissdamed_base_url.clone()
    };
    let swissdamed_dir = download::app_data_dir().join("swissdamed_json");
    let processed_dir = swissdamed_dir.join("processed");
    let _ = std::fs::create_dir_all(&processed_dir);

    // Collect files (filtered by UUIDs if provided)
    let uuid_set: Option<std::collections::HashSet<&str>> =
        uuid_filter.map(|uuids| uuids.iter().map(|s| s.as_str()).collect());
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    if swissdamed_dir.exists() {
        for entry in std::fs::read_dir(&swissdamed_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().map(|e| e == "json").unwrap_or(false) {
                if let Some(ref filter) = uuid_set {
                    let Some(stem_os) = path.file_stem() else {
                        log(&format!(
                            "[Push] Warning: skipping path with no file stem: {}",
                            path.display()
                        ));
                        continue;
                    };
                    if !filter.contains(stem_os.to_string_lossy().as_ref()) {
                        continue;
                    }
                }
                files.push(path);
            }
        }
    }

    log(&format!("Found {} swissdamed JSON files", files.len()));
    if files.is_empty() {
        return Ok((0, 0));
    }

    // Parse files: (path, uuid, endpoint, doc)
    let basic_dir = download::app_data_dir()
        .join(download::DEFAULT_DATA_DIR)
        .join("basic");
    let mut pushable: Vec<(std::path::PathBuf, String, String, serde_json::Value)> = Vec::new();
    for f in &files {
        if let Ok(content) = std::fs::read_to_string(f) {
            if let Ok(doc) = serde_json::from_str::<serde_json::Value>(&content) {
                let Some(stem_os) = f.file_stem() else {
                    log(&format!(
                        "[Push] Warning: skipping path with no file stem: {}",
                        f.display()
                    ));
                    continue;
                };
                let uuid = stem_os.to_string_lossy().to_string();
                // Determine endpoint from basic UDI cache
                let endpoint = detect_swissdamed_endpoint(&uuid, &basic_dir);
                pushable.push((f.clone(), uuid, endpoint, doc));
            }
        }
    }
    log(&format!("{} files pushable", pushable.len()));

    // --- OAuth2 token ---
    let http_agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .build()
        .new_agent();

    let get_token = || -> anyhow::Result<String> {
        let token_url = "https://3a5c95df-c59f-418a-96fc-b8531bf24be8.ciamlogin.com/3a5c95df-c59f-418a-96fc-b8531bf24be8/oauth2/v2.0/token";
        let scope = "8d64e26d-ea71-4ab8-90d6-2acd795eb668/.default";
        let form_body = format!(
            "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
            settings.swissdamed_client_id, settings.swissdamed_client_secret, scope
        );
        let mut resp = http_agent
            .post(token_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .send(form_body.as_bytes())?;
        let body: serde_json::Value = serde_json::from_str(&resp.body_mut().read_to_string()?)?;
        body.get("access_token")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow::anyhow!("No access_token: {}", body))
    };

    log("[Push] Getting OAuth2 token...");
    let mut token = get_token()?;
    log(&format!("Token obtained ({} chars)", token.len()));

    // --- Submit devices one by one ---
    let mut accepted = 0u32;
    let mut rejected = 0u32;
    let mut error_details: Vec<(String, String, String, String)> = Vec::new(); // (uuid, endpoint, http_status, error_msg)
    let mut accepted_uuids: Vec<(String, String)> = Vec::new(); // (uuid, endpoint)
    let mut rejected_uuids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut raw_responses: Vec<String> = Vec::new();

    let total = pushable.len();
    for (i, (path, uuid, endpoint, doc)) in pushable.iter().enumerate() {
        let url = format!("{}{}", base_url, endpoint);
        let payload = doc.to_string();

        let mut resp_status = 0u16;
        let mut resp_body = String::new();

        for attempt in 1..=3 {
            let mut resp = match http_agent
                .post(&url)
                .header("Content-Type", "application/json")
                .header("Authorization", &format!("Bearer {}", token))
                .send(payload.as_bytes())
            {
                Ok(r) => r,
                Err(e) => {
                    resp_body = format!("Request error: {}", e);
                    resp_status = 0;
                    break;
                }
            };
            resp_status = resp.status().as_u16();
            resp_body = resp.body_mut().read_to_string().unwrap_or_default();

            if resp_status == 401 && attempt == 1 {
                log("  Token expired, refreshing...");
                if let Ok(new_token) = get_token() {
                    token = new_token;
                    continue;
                }
            }
            if resp_status == 429 {
                log(&format!(
                    "  429 rate limited — waiting 60s (attempt {}/3)",
                    attempt
                ));
                std::thread::sleep(std::time::Duration::from_secs(60));
                continue;
            }
            break;
        }

        if resp_status == 202 {
            accepted += 1;
            accepted_uuids.push((uuid.clone(), endpoint.clone()));
        } else {
            rejected += 1;
            rejected_uuids.insert(uuid.clone());
            let err_msg = if resp_body.len() > 300 {
                resp_body[..300].to_string()
            } else {
                resp_body.clone()
            };
            error_details.push((
                uuid.clone(),
                endpoint.clone(),
                resp_status.to_string(),
                err_msg,
            ));
            if rejected <= 5 || resp_status == 500 {
                raw_responses.push(format!(
                    "UUID: {}\nHTTP: {}\n{}",
                    uuid, resp_status, resp_body
                ));
            }
        }

        if (i + 1) % 100 == 0 || i + 1 == total {
            log(&format!(
                "  {}/{} submitted ({} accepted, {} rejected)",
                i + 1,
                total,
                accepted,
                rejected
            ));
        }

        // Throttle
        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    // --- Status poll for accepted devices ---
    if !accepted_uuids.is_empty() {
        log(&format!(
            "[Push] Polling status for {} accepted devices...",
            accepted_uuids.len()
        ));
        std::thread::sleep(std::time::Duration::from_secs(10));

        let ids: Vec<String> = accepted_uuids
            .iter()
            .map(|(u, _)| format!("\"{}\"", u))
            .collect();
        for chunk in ids.chunks(100) {
            let poll_body = format!("[{}]", chunk.join(","));
            if let Ok(mut resp) = http_agent
                .post(&format!(
                    "{}/v1/m2m/udi/data/udi-di-request-status",
                    base_url
                ))
                .header("Content-Type", "application/json")
                .header("Authorization", &format!("Bearer {}", token))
                .send(poll_body.as_bytes())
            {
                let body = resp.body_mut().read_to_string().unwrap_or_default();
                if let Ok(statuses) = serde_json::from_str::<serde_json::Value>(&body) {
                    if let Some(arr) = statuses.as_array() {
                        let success = arr
                            .iter()
                            .filter(|s| s.get("status").and_then(|v| v.as_str()) == Some("SUCCESS"))
                            .count();
                        let not_processed = arr
                            .iter()
                            .filter(|s| {
                                s.get("status").and_then(|v| v.as_str()) == Some("NOT_PROCESSED")
                            })
                            .count();
                        let failed = arr
                            .iter()
                            .filter(|s| {
                                let st = s.get("status").and_then(|v| v.as_str()).unwrap_or("");
                                st != "SUCCESS" && st != "NOT_PROCESSED"
                            })
                            .count();
                        log(&format!(
                            "  Status: {} SUCCESS, {} NOT_PROCESSED, {} failed",
                            success, not_processed, failed
                        ));
                    }
                }
            }
        }
    }

    // --- Store in DB ---
    let db_path = download::app_data_dir()
        .join("db")
        .join("version_tracking.db");
    let conn = match rusqlite::Connection::open(&db_path) {
        Ok(c) => c,
        Err(e) => {
            log(&format!("[Push] DB error: {}", e));
            return Ok((accepted, rejected));
        }
    };
    let _ = conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS swissdamed_push_session (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_ts TEXT NOT NULL,
            version TEXT NOT NULL,
            base_url TEXT NOT NULL,
            total_pushable INTEGER NOT NULL DEFAULT 0,
            total_accepted INTEGER NOT NULL DEFAULT 0,
            total_rejected INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS swissdamed_push_error (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id INTEGER NOT NULL,
            uuid TEXT NOT NULL DEFAULT '',
            endpoint TEXT NOT NULL DEFAULT '',
            http_status TEXT NOT NULL DEFAULT '',
            error_description TEXT NOT NULL DEFAULT '',
            FOREIGN KEY (session_id) REFERENCES swissdamed_push_session(id)
        );
        CREATE TABLE IF NOT EXISTS swissdamed_push_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            uuid TEXT NOT NULL, correlation_id TEXT, pushed_at TEXT NOT NULL,
            endpoint TEXT NOT NULL, status TEXT NOT NULL,
            error_code TEXT, error_msg TEXT
        );
    ",
    );

    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let _ = conn.execute(
        "INSERT INTO swissdamed_push_session (session_ts, version, base_url, total_pushable, total_accepted, total_rejected) VALUES (?1,?2,?3,?4,?5,?6)",
        rusqlite::params![now, env!("CARGO_PKG_VERSION"), base_url, pushable.len(), 0, 0],
    );
    let session_id = conn.last_insert_rowid();

    // Insert errors
    for (uuid, endpoint, http_status, err_msg) in &error_details {
        let _ = conn.execute(
            "INSERT INTO swissdamed_push_error (session_id, uuid, endpoint, http_status, error_description) VALUES (?1,?2,?3,?4,?5)",
            rusqlite::params![session_id, uuid, endpoint, http_status, err_msg],
        );
    }

    // Insert per-item log
    for (_, uuid, endpoint, _) in &pushable {
        let status = if rejected_uuids.contains(uuid) {
            "REJECTED"
        } else {
            "ACCEPTED"
        };
        let _ = conn.execute(
            "INSERT INTO swissdamed_push_log (uuid, correlation_id, pushed_at, endpoint, status) VALUES (?1,?2,?3,?4,?5)",
            rusqlite::params![uuid, uuid, now, endpoint, status],
        );
    }

    // Move accepted to processed/
    let mut moved = 0;
    let mut kept = 0;
    for (path, uuid, _, _) in &pushable {
        if rejected_uuids.contains(uuid) {
            kept += 1;
            continue;
        }
        if let Some(name) = path.file_name() {
            let dest = processed_dir.join(name);
            if std::fs::rename(path, &dest).is_ok() {
                moved += 1;
            }
        }
    }

    // Update session counts
    let _ = conn.execute(
        "UPDATE swissdamed_push_session SET total_accepted=?1, total_rejected=?2 WHERE id=?3",
        rusqlite::params![moved, kept, session_id],
    );

    log(&format!(
        "[Push] Moved {} accepted to processed/, {} rejected kept for retry",
        moved, kept
    ));

    // --- Generate HTML log ---
    let log_dir = download::app_data_dir().join("log");
    let _ = std::fs::create_dir_all(&log_dir);
    let log_file = log_dir.join(format!(
        "swissdamed_{}.log.html",
        chrono::Local::now().format("%H.%M_%d.%m.%Y")
    ));
    let html = generate_swissdamed_push_html(&conn, session_id, &raw_responses)
        .map_err(|e| anyhow::anyhow!("Failed to generate Swissdamed push HTML log: {}", e))?;
    let _ = std::fs::write(&log_file, &html);
    log(&format!("[Push] HTML log: {}", log_file.display()));

    Ok((moved as u32, kept as u32))
}

/// Detect the Swissdamed M2M API endpoint for a device from its basic UDI-DI file.
fn detect_swissdamed_endpoint(uuid: &str, basic_dir: &std::path::Path) -> String {
    let basic_path = basic_dir.join(format!("{}.json", uuid));
    if let Ok(basic_json) = std::fs::read_to_string(&basic_path) {
        if let Ok(basic_udi) =
            serde_json::from_str::<crate::api_detail::BasicUdiDiData>(&basic_json)
        {
            return crate::swissdamed::legislation_endpoint(&basic_udi).to_string();
        }
    }
    "/v1/m2m/udi/data/mdr".to_string()
}

/// Generate HTML push log for Swissdamed from DB.
fn generate_swissdamed_push_html(
    conn: &rusqlite::Connection,
    session_id: i64,
    raw_responses: &[String],
) -> rusqlite::Result<String> {
    let (version, timestamp, base_url, total_pushable, total_accepted, total_rejected) = conn
        .query_row(
            "SELECT version, session_ts, base_url, total_pushable, total_accepted, total_rejected FROM swissdamed_push_session WHERE id=?1",
            rusqlite::params![session_id],
            |row| Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
            )),
        )?;

    let mut html = format!(
        "<!DOCTYPE html><html><head><meta charset='utf-8'><title>Swissdamed Push Log</title>\
        <style>body{{font-family:monospace;margin:20px}}h1{{font-size:18px}}\
        table{{border-collapse:collapse;width:100%;margin:10px 0}}\
        th,td{{border:1px solid #ccc;padding:6px 10px;text-align:left}}\
        th{{background:#f0f0f0}}.ok{{color:green}}.err{{color:red}}\
        .summary{{background:#f8f8f8;padding:10px;margin:10px 0}}\
        pre{{background:#f4f4f4;padding:10px;overflow-x:auto;max-height:600px;font-size:12px}}\
        </style></head><body>\
        <h1>Swissdamed Push Log (v{version})</h1>\
        <div class='summary'>\
        <b>Version:</b> {version}<br>\
        <b>Timestamp:</b> {timestamp}<br>\
        <b>Base URL:</b> {base_url}<br>\
        <b>Accepted:</b> <span class='ok'>{accepted}</span> | \
        <b>Rejected:</b> <span class='err'>{rejected}</span><br>\
        <b>Total pushable:</b> {pushable}\
        </div>",
        version = version,
        timestamp = timestamp,
        base_url = base_url,
        accepted = total_accepted,
        rejected = total_rejected,
        pushable = total_pushable,
    );

    // Error summary by HTTP status
    {
        let mut stmt = conn.prepare(
            "SELECT http_status, COUNT(*) as total, COUNT(DISTINCT uuid) as devices \
             FROM swissdamed_push_error WHERE session_id=?1 GROUP BY http_status ORDER BY total DESC"
        )?;
        let rows: Vec<(String, i64, i64)> = stmt
            .query_map(rusqlite::params![session_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;

        if !rows.is_empty() {
            html.push_str("<h2 class='err'>Error Summary</h2><table><tr><th>HTTP Status</th><th>Errors</th><th>Devices</th></tr>");
            for (status, count, devices) in &rows {
                html.push_str(&format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                    status, count, devices
                ));
            }
            html.push_str("</table>");
        }
    }

    // Rejected devices
    {
        let mut stmt = conn.prepare(
            "SELECT uuid, endpoint, http_status, error_description FROM swissdamed_push_error WHERE session_id=?1 LIMIT 500"
        )?;
        let rows: Vec<(String, String, String, String)> = stmt
            .query_map(rusqlite::params![session_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;

        if !rows.is_empty() {
            html.push_str(&format!("<h2 class='err'>Rejected Devices ({})</h2><table><tr><th>#</th><th>UUID</th><th>Endpoint</th><th>HTTP</th><th>Error</th></tr>", rows.len()));
            for (i, (uuid, ep, status, err)) in rows.iter().enumerate() {
                html.push_str(&format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    i + 1,
                    uuid,
                    ep,
                    status,
                    err.replace('&', "&amp;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;")
                ));
            }
            html.push_str("</table>");
        }
    }

    // Accepted list
    {
        let mut stmt = conn.prepare(
            "SELECT uuid, endpoint FROM swissdamed_push_log WHERE pushed_at=(SELECT session_ts FROM swissdamed_push_session WHERE id=?1) AND status='ACCEPTED' ORDER BY uuid LIMIT 500"
        )?;
        let rows: Vec<(String, String)> = stmt
            .query_map(rusqlite::params![session_id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;

        if !rows.is_empty() {
            html.push_str(&format!("<h2 class='ok'>Accepted ({})</h2><table><tr><th>#</th><th>UUID</th><th>Endpoint</th></tr>", rows.len()));
            for (i, (uuid, ep)) in rows.iter().enumerate() {
                html.push_str(&format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                    i + 1,
                    uuid,
                    ep
                ));
            }
            html.push_str("</table>");
        }
    }

    // Raw responses
    if !raw_responses.is_empty() {
        html.push_str("<h2>Raw API Responses</h2>");
        for (i, raw) in raw_responses.iter().enumerate() {
            html.push_str(&format!(
                "<h3>Response {}</h3><pre>{}</pre>",
                i + 1,
                raw.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
            ));
        }
    }

    html.push_str("</body></html>");
    Ok(html)
}

fn load_icon() -> Option<egui::IconData> {
    let png_bytes = include_bytes!("../assets/icon_256x256.png");
    let img = image::load_from_memory(png_bytes).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width: w,
        height: h,
    })
}

/// Generate HTML push log from the database for a given session.
fn generate_push_html(
    conn: &rusqlite::Connection,
    session_id: i64,
    raw_responses: &[String],
) -> rusqlite::Result<String> {
    // Read session info (env columns were added in v1.0.39 — default '' on older rows).
    let (version, timestamp, gln, total_pushable, skipped, accepted, rejected, env, api_base) =
        conn.query_row(
            "SELECT version, session_ts, publish_gln, total_pushable, skipped_no_gtin, \
                    total_accepted, total_rejected, \
                    COALESCE(firstbase_env,''), COALESCE(api_base,'') \
             FROM push_session WHERE id=?1",
            rusqlite::params![session_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                ))
            },
        )?;

    // Prominent env banner: bright red for Production, blue for Test, grey for legacy rows.
    let (banner_bg, banner_fg, banner_text) = match env.as_str() {
        "Production" => ("#b30000", "#ffffff", "PRODUCTION — LIVE DATA"),
        "Test" => ("#0050a0", "#ffffff", "TEST ENVIRONMENT"),
        _ => ("#666666", "#ffffff", "UNKNOWN ENVIRONMENT (legacy log)"),
    };

    let mut html =
        format!(
        "<!DOCTYPE html><html><head><meta charset='utf-8'><title>Push Log — {banner_text}</title>\
        <style>body{{font-family:monospace;margin:20px}}h1{{font-size:18px}}\
        table{{border-collapse:collapse;width:100%;margin:10px 0}}\
        th,td{{border:1px solid #ccc;padding:6px 10px;text-align:left}}\
        th{{background:#f0f0f0}}.ok{{color:green}}.err{{color:red}}\
        .summary{{background:#f8f8f8;padding:10px;margin:10px 0}}\
        pre{{background:#f4f4f4;padding:10px;overflow-x:auto;max-height:600px;font-size:12px}}\
        .env-banner{{background:{banner_bg};color:{banner_fg};padding:14px 18px;\
          margin:-20px -20px 16px -20px;font-size:20px;font-weight:700;\
          letter-spacing:0.5px;text-align:center;border-bottom:4px solid rgba(0,0,0,0.25)}}\
        .env-banner .apibase{{font-size:11px;font-weight:400;opacity:0.9;display:block;\
          margin-top:4px;letter-spacing:0}}\
        </style></head><body>\
        <div class='env-banner'>🔒 {banner_text}\
          <span class='apibase'>{api_base}</span>\
        </div>\
        <h1>GS1 Firstbase Push Log (v{version})</h1>\
        <div class='summary'>\
        <b>Environment:</b> {env_display}<br>\
        <b>API base:</b> <code>{api_base}</code><br>\
        <b>Version:</b> {version}<br>\
        <b>Timestamp:</b> {timestamp}<br>\
        <b>Publish GLN:</b> {gln}<br>\
        <b>Accepted:</b> <span class='ok'>{accepted}</span> | \
        <b>Rejected:</b> <span class='err'>{rejected}</span><br>\
        <b>Total pushable:</b> {pushable} (skipped no GTIN: {skipped})\
        </div>",
        banner_bg = banner_bg,
        banner_fg = banner_fg,
        banner_text = banner_text,
        env_display = if env.is_empty() { "(unknown — legacy row)" } else { env.as_str() },
        version = version,
        timestamp = timestamp,
        gln = gln,
        accepted = accepted,
        rejected = rejected,
        pushable = total_pushable,
        skipped = skipped,
        api_base = api_base,
    );

    // Error summary: aggregate by error_code with affected devices count
    {
        let mut stmt = conn.prepare(
            "SELECT error_code, COUNT(*) as total, COUNT(DISTINCT gtin) as devices \
             FROM push_error WHERE session_id=?1 GROUP BY error_code ORDER BY total DESC",
        )?;
        let rows: Vec<(String, i64, i64)> = stmt
            .query_map(rusqlite::params![session_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;

        if !rows.is_empty() {
            html.push_str("<h2 class='err'>Error Summary</h2><table><tr><th>Error Code</th><th>Errors</th><th>Affected Devices</th></tr>");
            for (code, count, devices) in &rows {
                html.push_str(&format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                    code, count, devices
                ));
            }
            html.push_str("</table>");
        }
    }

    // Rejected devices: grouped by GTIN/UUID with error codes and affected attributes
    {
        let mut stmt = conn.prepare(
            "SELECT COALESCE(NULLIF(uuid,''), '—') as uuid, gtin \
             FROM push_error WHERE session_id=?1 GROUP BY gtin ORDER BY gtin",
        )?;
        let devices: Vec<(String, String)> = stmt
            .query_map(rusqlite::params![session_id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;

        if !devices.is_empty() {
            html.push_str(&format!("<h2 class='err'>Rejected Devices ({})</h2><table><tr><th>#</th><th>UUID</th><th>GTIN</th><th>Errors</th></tr>", devices.len()));

            let detail_sql = "SELECT error_code, GROUP_CONCAT(DISTINCT attribute_name) \
                              FROM push_error WHERE session_id=?1 AND gtin=?2 GROUP BY error_code ORDER BY error_code";

            for (i, (uuid, gtin)) in devices.iter().enumerate() {
                let mut dstmt = conn.prepare(detail_sql)?;
                let code_details: Vec<String> = dstmt
                    .query_map(rusqlite::params![session_id, gtin], |row| {
                        let code: String = row.get(0)?;
                        let attrs: String = row.get(1)?;
                        Ok(if attrs.is_empty() {
                            code
                        } else {
                            format!("{} ({})", code, attrs)
                        })
                    })?
                    .collect::<rusqlite::Result<_>>()?;

                html.push_str(&format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    i + 1,
                    uuid,
                    gtin,
                    code_details.join("; ")
                ));
            }
            html.push_str("</table>");
        }
    }

    // Full error details from push_error (first 500)
    {
        let mut stmt = conn.prepare(
            "SELECT uuid, gtin, error_code, attribute_name, error_description FROM push_error WHERE session_id=?1 LIMIT 500"
        )?;
        let rows: Vec<(String, String, String, String, String)> = stmt
            .query_map(rusqlite::params![session_id], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;

        let total_errors: i64 = conn.query_row(
            "SELECT COUNT(*) FROM push_error WHERE session_id=?1",
            rusqlite::params![session_id],
            |row| row.get(0),
        )?;

        if !rows.is_empty() {
            html.push_str(&format!("<h2 class='err'>Error Details ({} total)</h2><table><tr><th>#</th><th>UUID</th><th>GTIN</th><th>Error Code</th><th>Attribute</th><th>Description</th></tr>", total_errors));
            for (i, (uuid, gtin, code, attr, desc)) in rows.iter().enumerate() {
                html.push_str(&format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    i + 1,
                    uuid,
                    gtin,
                    code,
                    attr,
                    desc
                ));
            }
            if total_errors > 500 {
                html.push_str(&format!(
                    "<tr><td colspan='6'>... and {} more</td></tr>",
                    total_errors - 500
                ));
            }
            html.push_str("</table>");
        }
    }

    // Accepted list from push_log
    {
        let mut stmt = conn.prepare(
            "SELECT uuid, gtin FROM push_log WHERE pushed_at=(SELECT session_ts FROM push_session WHERE id=?1) AND status='ACCEPTED' ORDER BY gtin"
        )?;
        let rows: Vec<(String, String)> = stmt
            .query_map(rusqlite::params![session_id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;

        if !rows.is_empty() {
            html.push_str(&format!("<h2 class='ok'>Accepted ({})</h2><table><tr><th>#</th><th>UUID</th><th>GTIN</th></tr>", rows.len()));
            for (i, (uuid, gtin)) in rows.iter().enumerate() {
                html.push_str(&format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                    i + 1,
                    uuid,
                    gtin
                ));
            }
            html.push_str("</table>");
        }
    }

    // Raw JSON responses
    if !raw_responses.is_empty() {
        html.push_str("<h2>Raw API Responses</h2>");
        for (i, raw) in raw_responses.iter().enumerate() {
            html.push_str(&format!(
                "<h3>Batch {}</h3><pre>{}</pre>",
                i + 1,
                raw.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
            ));
        }
    }

    html.push_str("</body></html>");
    Ok(html)
}

/// Launch the GUI application.
pub fn run_gui() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(&format!("eudamed2firstbase v{}", env!("CARGO_PKG_VERSION")))
        .with_inner_size([700.0, 600.0])
        .with_min_inner_size([500.0, 400.0]);

    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "eudamed2firstbase",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}

#[cfg(test)]
mod gtin_paste_tests {
    use super::parse_gtins;

    #[test]
    fn any_separator_padding_dedup_and_ignored_cells() {
        let (g, ignored) = parse_gtins(
            "GTIN\n04034342117337\r\n4034342368890, 04034342117337\t\"07612345000435\"; abc 1234",
        );
        assert_eq!(
            g,
            vec!["04034342117337", "04034342368890", "07612345000435"]
        );
        assert_eq!(ignored, 3); // "GTIN", "abc", "1234"
    }

    #[test]
    fn a_spreadsheet_column_of_30000_gtins_is_read_fast() {
        let text: String = (0..30_000u64)
            .map(|i| format!("0761234{:07}\r\n", i))
            .collect();
        let t = std::time::Instant::now();
        let (g, ignored) = parse_gtins(&text);
        assert_eq!(g.len(), 30_000);
        assert_eq!(ignored, 0);
        assert!(t.elapsed().as_millis() < 2_000, "took {:?}", t.elapsed());
    }
}

#[cfg(test)]
mod tests {
    use super::doc_all_gtins;
    use super::doc_effective_datetime;
    use super::doc_is_regulation;
    use super::restamp_discontinued_date;
    use super::restamp_last_change_date;
    use super::Settings;

    #[test]
    fn settings_survive_a_file_written_by_another_build() {
        // Maik, 02.09.2026: after a reinstall the app had lost email + password.
        // Root cause class: Settings::load() collapsed ANY deserialisation error
        // into unwrap_or_default(), and `srns` / `limit` / `dry_run` had no
        // #[serde(default)] — so a settings.json missing a single field (older or
        // newer build, half-written file) silently wiped ALL settings, credentials
        // included. Every field must now be optional.
        let json =
            r#"{"firstbase_email":"a@b.ch","firstbase_password":"secret","a_future_field":1}"#;
        let s: Settings = serde_json::from_str(json).expect("partial settings must parse");
        assert_eq!(s.firstbase_email, "a@b.ch");
        assert_eq!(s.firstbase_password, "secret");
        assert!(s.srns.is_empty());
        assert!(!s.dry_run);
    }

    #[test]
    fn settings_round_trip_keeps_credentials() {
        let mut s = Settings::default();
        s.firstbase_email = "user@example.com".to_string();
        s.firstbase_password = "pw".to_string();
        s.publish_to_gln = "7612345000527".to_string();
        let back: Settings =
            serde_json::from_str(&serde_json::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!(back.firstbase_email, "user@example.com");
        assert_eq!(back.firstbase_password, "pw");
        assert_eq!(back.publish_to_gln, "7612345000527");
    }

    #[test]
    fn restamp_last_change_stamps_every_hierarchy_level() {
        // A CASE document with a nested base unit: G488 is checked per GTIN, so
        // the child TradeItem must be re-stamped too (XI round-2, 25.09.2026).
        let mut doc = serde_json::json!({
            "DraftItem": {
                "TradeItem": {
                    "Gtin": "20653405058233",
                    "TradeItemSynchronisationDates": {
                        "LastChangeDateTime": "2026-09-24T08:05:00",
                        "EffectiveDateTime": "2026-09-22T14:17:18.273+00:00"
                    }
                },
                "CatalogueItemChildItemLink": [{
                    "Quantity": 10,
                    "CatalogueItem": {
                        "TradeItem": {
                            "Gtin": "30653405058230",
                            "TradeItemSynchronisationDates": {
                                "LastChangeDateTime": "2026-09-24T08:05:00"
                            }
                        }
                    }
                }]
            }
        });
        let now = chrono::DateTime::parse_from_rfc3339("2026-09-25T10:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(restamp_last_change_date(&mut doc, now));
        let top = doc
            .pointer("/DraftItem/TradeItem/TradeItemSynchronisationDates/LastChangeDateTime")
            .and_then(|v| v.as_str())
            .unwrap();
        let child = doc
            .pointer("/DraftItem/CatalogueItemChildItemLink/0/CatalogueItem/TradeItem/TradeItemSynchronisationDates/LastChangeDateTime")
            .and_then(|v| v.as_str())
            .unwrap();
        assert_eq!(top, "2026-09-25T10:00:00");
        assert_eq!(child, "2026-09-25T10:00:00");
        // EffectiveDateTime is untouched.
        assert_eq!(
            doc.pointer("/DraftItem/TradeItem/TradeItemSynchronisationDates/EffectiveDateTime")
                .and_then(|v| v.as_str())
                .unwrap(),
            "2026-09-22T14:17:18.273+00:00"
        );
    }

    #[test]
    fn restamp_discontinued_staggers_child_later_than_parent() {
        // #55 (Maik 10.08.2026): a discontinued device with packaging must carry
        // discontinuedDateTime on EVERY level, the child strictly LATER than its
        // parent (910.003 parent ≤ child; +1 min so the base can't be overtaken).
        // The push-time re-stamp recomputes the staggered set: top/outermost
        // earliest, base-unit child +1 min. CatalogueItemChildItemLink is a
        // SIBLING of TradeItem, so a wrong-path walk would leave the child stale.
        let mut doc = serde_json::json!({
            "DraftItem": {
                "TradeItem": {
                    "Gtin": "20653405058233",
                    "TradeItemSynchronisationDates": { "DiscontinuedDateTime": "2026-01-01T00:00:00" }
                },
                "CatalogueItemChildItemLink": [{
                    "CatalogueItem": {
                        "TradeItem": {
                            "Gtin": "30653405058230",
                            "TradeItemSynchronisationDates": { "DiscontinuedDateTime": "2026-01-01T00:00:00" }
                        }
                    }
                }]
            }
        });
        let now = chrono::DateTime::parse_from_rfc3339("2026-08-10T09:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(restamp_discontinued_date(&mut doc, now));
        // Base = now + 2 days = 2026-08-12T09:00:00; top +0, child +1 min.
        let top =
            doc.pointer("/DraftItem/TradeItem/TradeItemSynchronisationDates/DiscontinuedDateTime");
        let child = doc.pointer(
            "/DraftItem/CatalogueItemChildItemLink/0/CatalogueItem/TradeItem/TradeItemSynchronisationDates/DiscontinuedDateTime",
        );
        assert_eq!(top.and_then(|v| v.as_str()), Some("2026-08-12T09:00:00"));
        assert_eq!(child.and_then(|v| v.as_str()), Some("2026-08-12T09:01:00"));
    }

    #[test]
    fn restamp_discontinued_skips_on_market_docs() {
        // No DiscontinuedDateTime on the top → not a NO_LONGER doc → untouched.
        let mut doc = serde_json::json!({
            "DraftItem": { "TradeItem": { "TradeItemSynchronisationDates": {} } }
        });
        let now = chrono::Utc::now();
        assert!(!restamp_discontinued_date(&mut doc, now));
    }

    #[test]
    fn doc_all_gtins_includes_child_package_levels() {
        // A base unit nested under a CASE package: both GTINs must be returned so
        // a child-level reject (e.g. base unit 097.123) is attributed to the doc.
        let doc = serde_json::json!({
            "DraftItem": {
                "TradeItem": { "Gtin": "20653405058233" },
                "CatalogueItemChildItemLink": [{
                    "CatalogueItem": {
                        "TradeItem": { "Gtin": "30653405058230" }
                    }
                }]
            }
        });
        let mut gtins = doc_all_gtins(&doc);
        gtins.sort();
        assert_eq!(
            gtins,
            vec!["20653405058233".to_string(), "30653405058230".to_string(),]
        );
    }

    #[test]
    fn doc_all_gtins_single_level() {
        let doc = serde_json::json!({
            "DraftItem": { "TradeItem": { "Gtin": "07612345000435" } }
        });
        assert_eq!(doc_all_gtins(&doc), vec!["07612345000435".to_string()]);
    }

    fn doc(gtin: &str, act: Option<&str>, gmn: Option<&str>) -> serde_json::Value {
        let mut trade_item = serde_json::json!({ "Gtin": gtin });
        if let Some(a) = act {
            trade_item["RegulatedTradeItemModule"] = serde_json::json!({
                "RegulatoryInformation": [{ "RegulatoryAct": a, "RegulatoryAgency": "EU" }]
            });
        }
        if let Some(g) = gmn {
            trade_item["GlobalModelInformation"] = serde_json::json!([{ "GlobalModelNumber": g }]);
        }
        serde_json::json!({ "DraftItem": { "TradeItem": trade_item } })
    }

    /// The DE-MF-000017892 / 04049154000074 case (issue #51): EUDAMED carries
    /// the GTIN twice — an MDD registration (whose EUDAMED Basic UDI-DI code is
    /// literally the placeholder `B-04049154000074`) and an MDR re-registration.
    /// Since v1.0.64 BOTH docs carry a GlobalModelNumber, so the dedup must
    /// decide on RegulatoryAct, never on GMN presence.
    #[test]
    fn dedup_discriminator_uses_regulatory_act_not_gmn_presence() {
        let mdr = doc(
            "04049154000074",
            Some("MDR"),
            Some("04049154_PC_M2_H2_O2_BU"),
        );
        let mdd = doc("04049154000074", Some("MDD"), Some("B-04049154000074"));
        assert!(doc_is_regulation(&mdr));
        assert!(
            !doc_is_regulation(&mdd),
            "MDD twin must lose the dedup even though it carries the B-<GTIN> placeholder GMN"
        );
        assert!(doc_is_regulation(&doc("1", Some("IVDR"), None)));
        assert!(!doc_is_regulation(&doc("1", Some("AIMDD"), Some("B-1"))));
        assert!(!doc_is_regulation(&doc("1", Some("IVDD"), None)));
    }

    /// Two MDR twins of the same GTIN (04049154460649, 25.09.2026): the one whose
    /// EUDAMED record changed more recently carries the later EffectiveDateTime
    /// and must win the dedup, regardless of read_dir order.
    #[test]
    fn dedup_tie_prefers_the_later_effective_datetime() {
        let mut old = doc("04049154460649", Some("MDR"), None);
        old["DraftItem"]["TradeItem"]["TradeItemSynchronisationDates"] =
            serde_json::json!({ "EffectiveDateTime": "2025-11-05T17:00:54.762" });
        let mut new = doc("04049154460649", Some("MDR"), None);
        new["DraftItem"]["TradeItem"]["TradeItemSynchronisationDates"] =
            serde_json::json!({ "EffectiveDateTime": "2026-09-24T15:35:07.045" });
        assert!(doc_effective_datetime(&new) > doc_effective_datetime(&old));
        assert_eq!(doc_effective_datetime(&doc("1", None, None)), "");
    }

    /// Docs without a RegulatedTradeItemModule fall back to the refined GMN
    /// heuristic: a real GMN counts, the legacy B-<GTIN> placeholder does not.
    #[test]
    fn dedup_discriminator_fallback_without_regulatory_module() {
        assert!(doc_is_regulation(&doc(
            "04049154000074",
            None,
            Some("04049154_PC_M2_H2_O2_BU"),
        )));
        assert!(!doc_is_regulation(&doc(
            "04049154000074",
            None,
            Some("B-04049154000074"),
        )));
        assert!(!doc_is_regulation(&doc("04049154000074", None, None)));
        assert!(!doc_is_regulation(&doc("04049154000074", None, Some(""))));
    }

    /// Cross-registration dedup (issue #52): the FR-MF-000017518 / 03701264500004
    /// case. The MDR twin (already accepted → sits in processed/) and a legacy MDD
    /// twin share the GTIN. When only the MDD twin is in a scoped push, it must be
    /// recognised as having a superior on-disk twin and be dropped before it
    /// SYS25-collides at GS1.
    #[test]
    fn cross_registration_finds_superior_regulation_twin() {
        use super::has_superior_regulation_twin;
        use std::io::Write;

        let base = std::env::temp_dir().join(format!("e2fb_xreg_test_{}", std::process::id()));
        let firstbase_dir = base.join("firstbase_json");
        let processed_dir = firstbase_dir.join("processed");
        std::fs::create_dir_all(&processed_dir).unwrap();

        let mdr_uuid = "d786ebc3-ba10-4170-855d-752ee9377fef";
        let mdd_uuid = "1dbe4c13-6b9a-4224-ad2d-a87bd609243e";
        let gtin = "03701264500004";

        // MDR twin already accepted → in processed/
        let mdr = doc(gtin, Some("MDR"), Some("B-03701264500004"));
        let mut f = std::fs::File::create(processed_dir.join(format!("{mdr_uuid}.json"))).unwrap();
        f.write_all(serde_json::to_string(&mdr).unwrap().as_bytes())
            .unwrap();

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE listing_cache (uuid TEXT PRIMARY KEY, primary_di TEXT)",
            [],
        )
        .unwrap();
        for u in [mdr_uuid, mdd_uuid] {
            conn.execute(
                "INSERT INTO listing_cache (uuid, primary_di) VALUES (?1, ?2)",
                rusqlite::params![u, gtin],
            )
            .unwrap();
        }

        // The lone legacy MDD twin sees the superior MDR twin on disk → drop it.
        assert!(has_superior_regulation_twin(
            &conn,
            gtin,
            mdd_uuid,
            &firstbase_dir,
            &processed_dir
        ));

        // A GTIN with no twin at all → keep (no false positive).
        conn.execute(
            "INSERT INTO listing_cache (uuid, primary_di) VALUES ('solo-uuid', '09999999999999')",
            [],
        )
        .unwrap();
        assert!(!has_superior_regulation_twin(
            &conn,
            "09999999999999",
            "solo-uuid",
            &firstbase_dir,
            &processed_dir
        ));

        // Two legacy twins (no MDR sibling on disk) → keep (only confirmed
        // superior twins drop).
        let mdd2_uuid = "aaaaaaaa-0000-0000-0000-000000000000";
        let mdd2 = doc("07000000000007", Some("MDD"), Some("B-07000000000007"));
        let mut f2 =
            std::fs::File::create(firstbase_dir.join(format!("{mdd2_uuid}.json"))).unwrap();
        f2.write_all(serde_json::to_string(&mdd2).unwrap().as_bytes())
            .unwrap();
        conn.execute(
            "INSERT INTO listing_cache (uuid, primary_di) VALUES (?1, '07000000000007')",
            rusqlite::params![mdd2_uuid],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO listing_cache (uuid, primary_di) VALUES ('other-legacy', '07000000000007')",
            [],
        )
        .unwrap();
        assert!(!has_superior_regulation_twin(
            &conn,
            "07000000000007",
            "other-legacy",
            &firstbase_dir,
            &processed_dir
        ));

        let _ = std::fs::remove_dir_all(&base);
    }
}

/// "N devices found, M complete" for the pipeline's closing line. A device is
/// complete when its detail and its Basic UDI-DI file are usable on disk —
/// the old line printed the listing count as "downloaded", so a run that was
/// blocked for every record still said "157 downloaded" (Maik, 11.11.2026).
fn device_count_summary<'a>(
    uuids: impl IntoIterator<Item = &'a String>,
    detail_dir: &std::path::Path,
    basic_dir: &std::path::Path,
) -> String {
    let (mut found, mut complete) = (0usize, 0usize);
    for u in uuids {
        found += 1;
        let f = format!("{}.json", u);
        if download::cached_record_ok(&detail_dir.join(&f))
            && download::cached_record_ok(&basic_dir.join(&f))
        {
            complete += 1;
        }
    }
    format!(
        "{} device(s) found, {} complete (detail + Basic UDI-DI)",
        found, complete
    )
}

#[cfg(test)]
mod device_count_summary_tests {
    #[test]
    fn counts_only_devices_with_both_files() {
        let dir = std::env::temp_dir().join(format!("e2f_summary_{}", std::process::id()));
        let (d, b) = (dir.join("detail"), dir.join("basic"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(d.join("a.json"), "{\"x\":1}").unwrap();
        std::fs::write(b.join("a.json"), "{\"x\":1}").unwrap();
        std::fs::write(d.join("b.json"), "{\"x\":1}").unwrap();
        std::fs::write(d.join("c.json"), "<html>").unwrap();
        std::fs::write(b.join("c.json"), "{\"x\":1}").unwrap();
        let uuids: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            super::device_count_summary(&uuids, &d, &b),
            "4 device(s) found, 1 complete (detail + Basic UDI-DI)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
