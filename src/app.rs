use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Margin, RichText, Stroke, TextureHandle, Vec2,
};

use crate::engine::{
    cleanup_stale_temp_dirs, find_gs_executable, inspect_pdf, recommended_workers,
    render_thumbnail, ConversionEngine,
};
use crate::models::{
    format_bytes, ColorMode, EngineEvent, FileStatus, LogEntry, LogLevel, OverwriteChoice,
    OverwriteResponse, Profile, QueueItem,
};
use crate::settings::{load_settings, save_settings, Language, ThemeMode, UiSettings};
use crate::thai::{register_thai_fonts, thai_galley, thai_job};

const ACCENT_BLUE: Color32 = Color32::from_rgb(0x3b, 0x82, 0xf6);
const ACCENT_GREEN: Color32 = Color32::from_rgb(0x10, 0xb9, 0x81);
const ACCENT_ORANGE: Color32 = Color32::from_rgb(0xf5, 0x9e, 0x0b);
const ACCENT_RED: Color32 = Color32::from_rgb(0xef, 0x44, 0x44);
const ACCENT_CYAN: Color32 = Color32::from_rgb(0x06, 0xb6, 0xd4);

#[derive(Clone, Copy)]
struct Palette {
    bg_canvas: Color32,
    bg_surface: Color32,
    bg_card: Color32,
    bg_card_hover: Color32,
    bg_selected: Color32,
    border_subtle: Color32,
    border_strong: Color32,
    text_primary: Color32,
    text_secondary: Color32,
    text_muted: Color32,
    log_wait: Color32,
}

impl Palette {
    fn from_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self {
                bg_canvas: Color32::from_rgb(0x12, 0x13, 0x16),
                bg_surface: Color32::from_rgb(0x18, 0x1a, 0x1f),
                bg_card: Color32::from_rgb(0x1e, 0x21, 0x28),
                bg_card_hover: Color32::from_rgb(0x25, 0x29, 0x32),
                bg_selected: Color32::from_rgb(0x23, 0x2d, 0x3f),
                border_subtle: Color32::from_rgb(0x2c, 0x30, 0x3a),
                border_strong: Color32::from_rgb(0x3b, 0x42, 0x52),
                text_primary: Color32::from_rgb(0xf3, 0xf4, 0xf6),
                text_secondary: Color32::from_rgb(0xc8, 0xcd, 0xd6),
                text_muted: Color32::from_rgb(0x88, 0x90, 0xa0),
                log_wait: Color32::from_rgb(0x93, 0xc5, 0xfd),
            },
            ThemeMode::Light => Self {
                bg_canvas: Color32::from_rgb(0xf3, 0xf4, 0xf6),
                bg_surface: Color32::from_rgb(0xff, 0xff, 0xff),
                bg_card: Color32::from_rgb(0xf9, 0xfa, 0xfb),
                bg_card_hover: Color32::from_rgb(0xef, 0xf2, 0xf6),
                bg_selected: Color32::from_rgb(0xdb, 0xea, 0xfe),
                border_subtle: Color32::from_rgb(0xe5, 0xe7, 0xeb),
                border_strong: Color32::from_rgb(0xcb, 0xd5, 0xe1),
                text_primary: Color32::from_rgb(0x11, 0x18, 0x27),
                text_secondary: Color32::from_rgb(0x37, 0x41, 0x51),
                text_muted: Color32::from_rgb(0x6b, 0x72, 0x80),
                log_wait: Color32::from_rgb(0x25, 0x63, 0xeb),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum UpdateStatus {
    Idle,
    Checking,
    UpToDate(String),
    Available { local: String, remote: String },
    Error(String),
}

enum UpdateCheckMsg {
    Result(UpdateStatus),
}

struct PendingOverwrite {
    dst_path: PathBuf,
    reply: Sender<OverwriteResponse>,
    apply_to_all: bool,
}

pub struct Pdf2ImgApp {
    gs_exe: Option<PathBuf>,
    selected_profile: Profile,
    selected_color: ColorMode,
    output_dir: Option<PathBuf>,
    theme_mode: ThemeMode,
    language: Language,
    menu_open: bool,
    about_open: bool,

    queue: Vec<QueueItem>,
    textures: HashMap<PathBuf, TextureHandle>,
    app_icon_tex: Option<TextureHandle>,
    logs: Vec<LogEntry>,
    show_logs: bool,

    is_processing: bool,
    progress: f32,
    completed_pages: usize,
    total_pages: usize,
    status_text: String,

    tx: Sender<EngineEvent>,
    rx: Receiver<EngineEvent>,
    update_tx: Sender<UpdateCheckMsg>,
    update_rx: Receiver<UpdateCheckMsg>,
    update_status: UpdateStatus,
    cancelled: Arc<AtomicBool>,
    pending_overwrite: Option<PendingOverwrite>,
    last_window_size: (f32, f32),
    win32_taskbar_fixed: bool,
}

impl Pdf2ImgApp {
    fn configure_fonts(ctx: &egui::Context) {
        let mut fonts = egui::FontDefinitions::default();
        let candidates = [
            r"C:\Windows\Fonts\tahoma.ttf",
            r"C:\Windows\Fonts\leelawad.ttf",
            r"C:\Windows\Fonts\LeelaUI.ttf",
        ];

        for path in candidates {
            if let Ok(bytes) = fs::read(path) {
                register_thai_fonts(&mut fonts, bytes);
                break;
            }
        }
        ctx.set_fonts(fonts);
    }

    fn apply_visuals(ctx: &egui::Context, mode: ThemeMode) {
        let p = Palette::from_mode(mode);
        let mut visuals = match mode {
            ThemeMode::Dark => egui::Visuals::dark(),
            ThemeMode::Light => egui::Visuals::light(),
        };
        visuals.panel_fill = p.bg_canvas;
        visuals.window_fill = p.bg_surface;
        visuals.window_corner_radius = CornerRadius::same(10);
        visuals.window_stroke = Stroke::new(1.0_f32, p.border_strong);
        visuals.selection.bg_fill = ACCENT_BLUE;
        visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
        visuals.widgets.noninteractive.bg_fill = p.bg_card;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);
        visuals.widgets.inactive.bg_fill = p.bg_card;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);
        visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
        visuals.widgets.hovered.bg_fill = p.bg_card_hover;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.border_strong);
        visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
        visuals.widgets.active.bg_fill = p.bg_selected;
        visuals.widgets.active.corner_radius = CornerRadius::same(6);
        ctx.set_visuals(visuals);
    }

    fn load_app_icon_texture(ctx: &egui::Context) -> Option<TextureHandle> {
        let mut candidates = vec![PathBuf::from("icon/pdf.ico")];
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("icon").join("pdf.ico"));
            }
        }
        for path in candidates {
            if path.exists() {
                if let Ok(img) = image::open(&path) {
                    let rgba = img.thumbnail(64, 64).to_rgba8();
                    let (w, h) = rgba.dimensions();
                    let ci = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                    return Some(ctx.load_texture("app_icon", ci, egui::TextureOptions::LINEAR));
                }
            }
        }
        None
    }

    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::configure_fonts(&cc.egui_ctx);
        let saved = load_settings();
        let theme_mode = saved.theme;
        Self::apply_visuals(&cc.egui_ctx, theme_mode);
        cleanup_stale_temp_dirs();

        let (tx, rx) = unbounded();
        let (update_tx, update_rx) = unbounded();
        let gs_exe = find_gs_executable();

        let mut logs = vec![LogEntry {
            text: "PDF2Img-Beta ready.".to_string(),
            level: LogLevel::Success,
            replace_key: None,
        }];

        if let Some(ref gs) = gs_exe {
            logs.push(LogEntry {
                text: format!("[INFO] Ghostscript engine: {}", gs.display()),
                level: LogLevel::Muted,
                replace_key: None,
            });
        } else {
            logs.push(LogEntry {
                text: "[ERROR] Ghostscript (gswin64c.exe) not found in gs_bin/ or PATH!".to_string(),
                level: LogLevel::Error,
                replace_key: None,
            });
        }

        logs.push(LogEntry {
            text: format!("[INFO] Profile selected: {}", saved.profile.label()),
            level: LogLevel::Info,
            replace_key: None,
        });

        let app_icon_tex = Self::load_app_icon_texture(&cc.egui_ctx);

        Self {
            gs_exe,
            selected_profile: saved.profile,
            selected_color: ColorMode::Original,
            output_dir: saved.output_dir.filter(|p| p.exists()),
            theme_mode,
            language: saved.language,
            menu_open: false,
            about_open: false,
            queue: Vec::new(),
            textures: HashMap::new(),
            app_icon_tex,
            logs,
            show_logs: saved.show_logs,
            is_processing: false,
            progress: 0.0,
            completed_pages: 0,
            total_pages: 0,
            status_text: "Ready".to_string(),
            tx,
            rx,
            update_tx,
            update_rx,
            update_status: UpdateStatus::Idle,
            cancelled: Arc::new(AtomicBool::new(false)),
            pending_overwrite: None,
            last_window_size: (saved.window_width, saved.window_height),
            win32_taskbar_fixed: false,
        }
    }

    fn persist_settings(&self) {
        save_settings(&UiSettings {
            theme: self.theme_mode,
            language: self.language,
            profile: self.selected_profile,
            output_dir: self.output_dir.clone(),
            show_logs: self.show_logs,
            window_width: self.last_window_size.0,
            window_height: self.last_window_size.1,
        });
    }

    fn set_theme(&mut self, ctx: &egui::Context, mode: ThemeMode) {
        if self.theme_mode != mode {
            self.theme_mode = mode;
            Self::apply_visuals(ctx, mode);
            self.persist_settings();
        }
    }

    fn push_log(&mut self, level: LogLevel, text: impl Into<String>) {
        self.logs.push(LogEntry {
            text: text.into(),
            level,
            replace_key: None,
        });
    }

    fn add_files(&mut self, paths: Vec<PathBuf>) {
        let mut added = 0usize;
        for path in paths {
            let is_pdf = path
                .extension()
                .map(|e| e.eq_ignore_ascii_case("pdf"))
                .unwrap_or(false);
            if !is_pdf || !path.is_file() {
                continue;
            }
            if self.queue.iter().any(|q| q.path == path) {
                continue;
            }

            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| path.to_string_lossy().to_string());
            let size_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);

            self.queue.push(QueueItem {
                path: path.clone(),
                name,
                size_bytes,
                page_count: 1,
                status: FileStatus::Ready,
                thumb_rgba: None,
                output_path: None,
            });
            added += 1;

            if let Some(gs) = self.gs_exe.clone() {
                let tx = self.tx.clone();
                thread::spawn(move || {
                    let meta = inspect_pdf(&path);
                    if let Some((w, h, rgba)) = render_thumbnail(&gs, &path) {
                        let _ = tx.send(EngineEvent::ThumbnailReady {
                            path,
                            width: w,
                            height: h,
                            rgba,
                            page_count: meta.page_count,
                        });
                    }
                });
            }
        }

        if added > 0 {
            self.push_log(
                LogLevel::Info,
                format!("[INFO] Added {} PDF file(s) to queue.", added),
            );
        }
    }

    fn start_processing(&mut self) {
        if self.is_processing || self.queue.is_empty() {
            return;
        }
        let Some(gs_exe) = self.gs_exe.clone() else {
            self.push_log(
                LogLevel::Error,
                "[ERROR] Cannot start: Ghostscript executable not found.",
            );
            return;
        };

        self.is_processing = true;
        self.progress = 0.0;
        self.completed_pages = 0;
        self.total_pages = 0;
        self.status_text = "Processing...".to_string();
        self.cancelled.store(false, Ordering::Relaxed);

        let files: Vec<PathBuf> = self.queue.iter().map(|q| q.path.clone()).collect();
        for item in &mut self.queue {
            item.status = FileStatus::Ready;
            item.output_path = None;
        }

        let profile = self.selected_profile;
        let color_mode = self.selected_color;
        let output_dir = self.output_dir.clone();
        let auto_workers = recommended_workers(profile.fixed_dpi().unwrap_or(300));
        let tx = self.tx.clone();
        let cancelled = self.cancelled.clone();

        self.push_log(
            LogLevel::Info,
            format!(
                "\n[START] Profile: {}  |  Color: {}  |  Auto-Threads: {}",
                profile.label(),
                color_mode.label(),
                auto_workers
            ),
        );

        thread::spawn(move || {
            let engine = ConversionEngine::new(gs_exe, tx, cancelled);
            engine.run_batch(files, profile, color_mode, output_dir, auto_workers);
        });
    }

    fn cancel_processing(&mut self) {
        if self.is_processing {
            self.cancelled.store(true, Ordering::Relaxed);
            self.status_text = "Cancelling...".to_string();
            self.push_log(LogLevel::Warning, "[WARNING] Cancellation requested...");
        }
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Ok(UpdateCheckMsg::Result(status)) = self.update_rx.try_recv() {
            match &status {
                UpdateStatus::UpToDate(sha) => {
                    self.push_log(
                        LogLevel::Success,
                        format!("[UPDATE] Already up to date ({}).", sha),
                    );
                }
                UpdateStatus::Available { local, remote } => {
                    self.push_log(
                        LogLevel::Auto,
                        format!(
                            "[UPDATE] New version available on GitHub! ({} → {})",
                            local, remote
                        ),
                    );
                }
                UpdateStatus::Error(err) => {
                    self.push_log(LogLevel::Warning, format!("[UPDATE] {}", err));
                }
                _ => {}
            }
            self.update_status = status;
        }

        while let Ok(event) = self.rx.try_recv() {
            match event {
                EngineEvent::Log(entry) => {
                    if let Some(ref key) = entry.replace_key {
                        if let Some(existing) = self
                            .logs
                            .iter_mut()
                            .rev()
                            .find(|l| l.replace_key.as_deref() == Some(key.as_str()))
                        {
                            existing.text = entry.text;
                            existing.level = entry.level;
                            continue;
                        }
                    }
                    self.logs.push(entry);
                }
                EngineEvent::DeleteLogKey(key) => {
                    self.logs
                        .retain(|l| l.replace_key.as_deref() != Some(key.as_str()));
                }
                EngineEvent::FileStatus {
                    path,
                    status,
                    output_path,
                } => {
                    if let Some(item) = self.queue.iter_mut().find(|q| q.path == path) {
                        item.status = status;
                        if output_path.is_some() {
                            item.output_path = output_path;
                        }
                    }
                }
                EngineEvent::Progress {
                    completed_pages,
                    total_pages,
                } => {
                    self.completed_pages = completed_pages;
                    self.total_pages = total_pages;
                    if total_pages > 0 {
                        self.progress = (completed_pages as f32 / total_pages as f32).clamp(0.0, 1.0);
                    }
                }
                EngineEvent::AskOverwrite { dst_path, reply } => {
                    self.pending_overwrite = Some(PendingOverwrite {
                        dst_path,
                        reply,
                        apply_to_all: false,
                    });
                }
                EngineEvent::ThumbnailReady {
                    path,
                    width,
                    height,
                    rgba,
                    page_count,
                } => {
                    let color_image = ColorImage::from_rgba_unmultiplied([width, height], &rgba);
                    let tex = ctx.load_texture(
                        path.to_string_lossy(),
                        color_image,
                        egui::TextureOptions::LINEAR,
                    );
                    self.textures.insert(path.clone(), tex);
                    if let Some(item) = self.queue.iter_mut().find(|q| q.path == path) {
                        item.page_count = page_count.max(1);
                        item.thumb_rgba = Some((width, height, rgba));
                    }
                }
                EngineEvent::BatchFinished {
                    succeeded,
                    failed,
                    cancelled,
                } => {
                    self.is_processing = false;
                    if cancelled {
                        self.status_text = "Cancelled".to_string();
                        self.push_log(
                            LogLevel::Warning,
                            format!(
                                "[STOPPED] Batch cancelled. Completed: {}, Failed: {}",
                                succeeded, failed
                            ),
                        );
                    } else {
                        self.progress = 1.0;
                        self.status_text = format!("Done ({}/{})", succeeded, succeeded + failed);
                        self.push_log(
                            if failed == 0 {
                                LogLevel::Success
                            } else {
                                LogLevel::Warning
                            },
                            format!(
                                "\n[DONE] Finished! Succeeded: {}, Failed: {}",
                                succeeded, failed
                            ),
                        );
                    }
                }
            }
        }
    }

    fn check_for_updates(&mut self) {
        if self.update_status == UpdateStatus::Checking {
            return;
        }
        self.update_status = UpdateStatus::Checking;
        self.push_log(LogLevel::Info, "[UPDATE] Checking GitHub for updates...");
        let tx = self.update_tx.clone();
        thread::spawn(move || {
            let status = run_git_update_check();
            let _ = tx.send(UpdateCheckMsg::Result(status));
        });
    }

    fn launch_background_updater(&mut self, ctx: &egui::Context) {
        let mut bat_path = PathBuf::from("update_app.bat");
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let candidate = dir.join("update_app.bat");
                if candidate.exists() {
                    bat_path = candidate;
                }
            }
        }
        if !bat_path.exists() {
            self.update_status = UpdateStatus::Error("update_app.bat not found".to_string());
            return;
        }

        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", &bat_path.to_string_lossy()]);
        if let Some(parent) = bat_path.parent() {
            if !parent.as_os_str().is_empty() {
                cmd.current_dir(parent);
            }
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }

        if cmd.spawn().is_ok() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            self.update_status = UpdateStatus::Error("Failed to start update_app.bat".to_string());
        }
    }

    fn open_in_explorer(path: &Path) {
        #[cfg(target_os = "windows")]
        {
            let target = if path.is_file() {
                path.parent().unwrap_or(path)
            } else {
                path
            };
            let _ = std::process::Command::new("explorer").arg(target).spawn();
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = path;
        }
    }

    fn render_top_header(&mut self, ctx: &egui::Context, p: Palette) {
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let mut burger_rect = egui::Rect::NOTHING;

        egui::TopBottomPanel::top("top_header")
            .exact_height(42.0)
            .frame(
                egui::Frame::NONE
                    .fill(p.bg_surface)
                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                    .inner_margin(Margin::symmetric(10, 6)),
            )
            .show(ctx, |ui| {
                let header_rect = ui.max_rect();

                ui.horizontal_centered(|ui| {
                    // Crisp vector Hamburger button (3 pixel-aligned lines)
                    let (b_rect, b_resp) =
                        ui.allocate_exact_size(Vec2::new(28.0, 26.0), egui::Sense::click());
                    burger_rect = b_rect;
                    if b_resp.hovered() || self.menu_open {
                        ui.painter().rect_filled(
                            b_rect,
                            CornerRadius::same(5),
                            p.bg_card_hover,
                        );
                    }
                    let bc = b_rect.center();
                    let bx0 = (bc.x - 6.0).round();
                    let bx1 = (bc.x + 6.0).round();
                    let bar_stroke = Stroke::new(1.5_f32, p.text_primary);
                    for dy in [-4.0_f32, 0.0_f32, 4.0_f32] {
                        let y = (bc.y + dy).round() + 0.5;
                        ui.painter()
                            .line_segment([egui::pos2(bx0, y), egui::pos2(bx1, y)], bar_stroke);
                    }
                    if b_resp.on_hover_text("Menu (Theme & Language)").clicked() {
                        self.menu_open = !self.menu_open;
                    }

                    ui.add_space(4.0);
                    if let Some(ref icon_tex) = self.app_icon_tex {
                        ui.image((icon_tex.id(), Vec2::splat(18.0)));
                        ui.add_space(4.0);
                    }
                    ui.label(
                        RichText::new("PDF2Img-Beta")
                            .size(14.5)
                            .strong()
                            .color(p.text_primary),
                    );

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);

                    let preset_summary = format!(
                        "{}  •  {}",
                        profile_title(self.selected_profile),
                        color_short_label(self.selected_color)
                    );
                    ui.label(RichText::new(preset_summary).size(12.0).color(p.text_secondary))
                        .on_hover_text(format!(
                            "Active: {} ({})",
                            self.selected_profile.label(),
                            self.selected_color.label()
                        ));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Crisp vector Window Controls
                        if window_ctrl_button(ui, WinBtnKind::Close, "Close", p) {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        let max_kind = if is_maximized {
                            WinBtnKind::Restore
                        } else {
                            WinBtnKind::Maximize
                        };
                        let max_tip = if is_maximized { "Restore" } else { "Maximize" };
                        if window_ctrl_button(ui, max_kind, max_tip, p) {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                        }
                        if window_ctrl_button(ui, WinBtnKind::Minimize, "Minimize", p) {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        }

                        ui.add_space(8.0);

                        // Compact GS status dot
                        let (gs_color, gs_tip) = if self.gs_exe.is_some() {
                            (ACCENT_GREEN, "Ghostscript 10.06 Ready")
                        } else {
                            (ACCENT_RED, "Ghostscript Missing (gs_bin/gswin64c.exe)")
                        };
                        let (dot_rect, dot_resp) =
                            ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
                        ui.painter()
                            .circle_filled(dot_rect.center(), 4.5, gs_color);
                        dot_resp.on_hover_text(gs_tip);
                    });
                });

                // Drag-to-move & double-click-to-maximize on empty titlebar space
                let drag_rect = egui::Rect::from_min_max(
                    egui::pos2(burger_rect.max.x + 4.0, header_rect.min.y),
                    egui::pos2(header_rect.max.x - 130.0, header_rect.max.y),
                );
                let drag_resp = ui.interact(
                    drag_rect,
                    egui::Id::new("titlebar_drag"),
                    egui::Sense::click_and_drag(),
                );
                if drag_resp.double_clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                } else if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
            });

        // Hamburger dropdown popup
        if self.menu_open {
            let popup_pos = egui::pos2(burger_rect.left(), burger_rect.bottom() + 4.0);
            let area_resp = egui::Area::new(egui::Id::new("hamburger_menu"))
                .order(egui::Order::Foreground)
                .fixed_pos(popup_pos)
                .show(ctx, |ui| {
                    egui::Frame::NONE
                        .fill(p.bg_surface)
                        .stroke(Stroke::new(1.0_f32, p.border_strong))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(220.0);
                            let th = self.language == Language::Th;

                            // Theme pill slider
                            ui.horizontal(|ui| {
                                ui.label(thai_job(
                                    if th { "รูปแบบ" } else { "Theme" },
                                    12.5,
                                    p.text_primary,
                                    false,
                                ));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let is_dark = self.theme_mode == ThemeMode::Dark;
                                        let (l_lbl, r_lbl) = if th {
                                            ("สว่าง", "มืด")
                                        } else {
                                            ("Light", "Dark")
                                        };
                                        if pill_toggle_switch(ui, l_lbl, r_lbl, is_dark) {
                                            let next = if is_dark {
                                                ThemeMode::Light
                                            } else {
                                                ThemeMode::Dark
                                            };
                                            self.set_theme(ctx, next);
                                        }
                                    },
                                );
                            });

                            ui.add_space(8.0);

                            // Language pill slider
                            ui.horizontal(|ui| {
                                ui.label(thai_job(
                                    if th { "ภาษา" } else { "Language" },
                                    12.5,
                                    p.text_primary,
                                    false,
                                ));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let is_en = self.language == Language::En;
                                        if pill_toggle_switch(ui, "TH", "EN", is_en) {
                                            self.language = if is_en {
                                                Language::Th
                                            } else {
                                                Language::En
                                            };
                                            self.persist_settings();
                                        }
                                    },
                                );
                            });

                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(6.0);

                            let log_label = match (th, self.show_logs) {
                                (true, true) => "✓  แสดง Log กิจกรรม",
                                (true, false) => "    แสดง Log กิจกรรม",
                                (false, true) => "✓  Activity Log",
                                (false, false) => "    Activity Log",
                            };
                            if menu_item_button(ui, log_label, false, p) {
                                self.show_logs = !self.show_logs;
                                self.menu_open = false;
                                self.persist_settings();
                            }

                            let about_label = if th { "ℹ  เกี่ยวกับ (About)" } else { "ℹ  About" };
                            if menu_item_button(ui, about_label, self.about_open, p) {
                                self.about_open = true;
                                self.menu_open = false;
                            }

                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(4.0);

                            let upd_label = match &self.update_status {
                                UpdateStatus::Checking => {
                                    if th {
                                        "⟳  กำลังเช็คอัปเดต..."
                                    } else {
                                        "⟳  Checking..."
                                    }
                                }
                                UpdateStatus::Available { .. } => {
                                    if th {
                                        "⬇  อัปเดตเลย (มีเวอร์ชันใหม่)"
                                    } else {
                                        "⬇  Update Now (New!)"
                                    }
                                }
                                _ => {
                                    if th {
                                        "🔄  เช็คอัปเดต (Git)"
                                    } else {
                                        "🔄  Check Updates"
                                    }
                                }
                            };

                            let is_avail = matches!(self.update_status, UpdateStatus::Available { .. });
                            if menu_item_button(ui, upd_label, is_avail, p) {
                                if is_avail {
                                    self.launch_background_updater(ctx);
                                    self.menu_open = false;
                                } else {
                                    self.check_for_updates();
                                }
                            }

                            match &self.update_status {
                                UpdateStatus::UpToDate(sha) => {
                                    ui.label(thai_job(
                                        &format!(
                                            "{} ({})",
                                            if th { "ล่าสุดแล้ว" } else { "Up to date" },
                                            sha
                                        ),
                                        10.5,
                                        ACCENT_GREEN,
                                        false,
                                    ));
                                }
                                UpdateStatus::Error(err) => {
                                    ui.label(thai_job(err, 10.5, ACCENT_RED, false));
                                }
                                _ => {}
                            }
                        });
                });

            // Close only when clicking outside BOTH the popup rect and the hamburger button
            if ctx.input(|i| i.pointer.any_pressed()) {
                let pos = ctx.input(|i| i.pointer.interact_pos().unwrap_or_default());
                if !area_resp.response.rect.contains(pos) && !burger_rect.contains(pos) {
                    self.menu_open = false;
                }
            }
        }
    }

    fn render_sidebar(&mut self, ctx: &egui::Context, p: Palette) {
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(240.0)
            .frame(
                egui::Frame::NONE
                    .fill(p.bg_surface)
                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                    .inner_margin(Margin::same(14)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let th = self.language == Language::Th;
                        section_header(ui, if th { "ความละเอียด" } else { "RESOLUTION" }, p);
                        for profile in Profile::RESOLUTION_GROUP {
                            let selected = self.selected_profile == profile;
                            if profile_card_button(
                                ui,
                                profile_title(profile),
                                profile_badge(profile),
                                profile_tooltip(profile),
                                selected,
                                ACCENT_BLUE,
                                p,
                            ) && !selected
                                && !self.is_processing
                            {
                                self.selected_profile = profile;
                                self.persist_settings();
                                self.push_log(
                                    LogLevel::Info,
                                    format!("[INFO] Profile selected: {}", profile.label()),
                                );
                            }
                        }

                        ui.add_space(12.0);

                        let th = self.language == Language::Th;
                        section_header(ui, if th { "วัตถุประสงค์" } else { "PURPOSE" }, p);
                        for profile in Profile::PURPOSE_GROUP {
                            let selected = self.selected_profile == profile;
                            let accent = if profile == Profile::ForMailAuto20MB {
                                ACCENT_ORANGE
                            } else {
                                ACCENT_BLUE
                            };
                            if profile_card_button(
                                ui,
                                profile_title(profile),
                                profile_badge(profile),
                                profile_tooltip(profile),
                                selected,
                                accent,
                                p,
                            ) && !selected
                                && !self.is_processing
                            {
                                self.selected_profile = profile;
                                self.persist_settings();
                                self.push_log(
                                    LogLevel::Info,
                                    format!("[INFO] Profile selected: {}", profile.label()),
                                );
                            }
                        }

                        ui.add_space(14.0);

                        let th = self.language == Language::Th;
                        section_header(ui, if th { "โหมดสี" } else { "COLOR" }, p);
                        ui.columns(2, |cols| {
                            for (i, mode) in ColorMode::ALL.iter().enumerate() {
                                let col = &mut cols[i % 2];
                                let selected = self.selected_color == *mode;
                                let dot = match mode {
                                    ColorMode::Rgb => ACCENT_GREEN,
                                    ColorMode::Cmyk => ACCENT_CYAN,
                                    ColorMode::Grayscale => p.text_muted,
                                    ColorMode::Original => ACCENT_BLUE,
                                };
                                if color_chip_button(
                                    col,
                                    color_short_label(*mode),
                                    color_tooltip(*mode),
                                    dot,
                                    selected,
                                    p,
                                ) && !selected
                                    && !self.is_processing
                                {
                                    self.selected_color = *mode;
                                    self.push_log(
                                        LogLevel::Info,
                                        format!("[INFO] Color mode: {}", mode.label()),
                                    );
                                }
                                col.add_space(4.0);
                            }
                        });

                        ui.add_space(12.0);

                        // Output Folder card (full sidebar width)
                        egui::Frame::NONE
                            .fill(p.bg_card)
                            .stroke(Stroke::new(1.0_f32, p.border_subtle))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let th = self.language == Language::Th;
                                ui.label(thai_job(
                                    if th { "ปลายทาง" } else { "OUTPUT" },
                                    10.0,
                                    p.text_muted,
                                    false,
                                ));
                                ui.add_space(2.0);
                                let out_label = match &self.output_dir {
                                    Some(dir) => dir.to_string_lossy().to_string(),
                                    None => (if th {
                                        "โฟลเดอร์ต้นทาง"
                                    } else {
                                        "Source folder"
                                    })
                                    .to_string(),
                                };
                                let tip = self
                                    .output_dir
                                    .as_ref()
                                    .map(|d| d.to_string_lossy().to_string())
                                    .unwrap_or_else(|| {
                                        "Saves converted PDFs next to the original files"
                                            .to_string()
                                    });
                                ui.add(
                                    egui::Label::new(thai_job(
                                        &out_label,
                                        11.5,
                                        p.text_secondary,
                                        false,
                                    ))
                                    .truncate(),
                                )
                                .on_hover_text(thai_job(&tip, 11.5, p.text_primary, false));

                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    if ui
                                        .add_enabled(
                                            !self.is_processing,
                                            egui::Button::new(thai_job(
                                                if th { "เลือก..." } else { "Browse..." },
                                                12.0,
                                                p.text_primary,
                                                false,
                                            ))
                                            .min_size(Vec2::new(72.0, 26.0)),
                                        )
                                        .on_hover_text("Choose custom output folder")
                                        .clicked()
                                    {
                                        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                                            self.output_dir = Some(folder);
                                            self.persist_settings();
                                        }
                                    }
                                    if let Some(ref dir) = self.output_dir.clone() {
                                        if ui
                                            .add_enabled(
                                                !self.is_processing,
                                                egui::Button::new(thai_job(
                                                    if th { "รีเซ็ต" } else { "Reset" },
                                                    12.0,
                                                    p.text_primary,
                                                    false,
                                                ))
                                                .min_size(Vec2::new(48.0, 26.0)),
                                            )
                                            .on_hover_text("Reset to source folder")
                                            .clicked()
                                        {
                                            self.output_dir = None;
                                            self.persist_settings();
                                        }
                                        if ui
                                            .button(thai_job(
                                                if th { "เปิด" } else { "Open" },
                                                12.0,
                                                p.text_primary,
                                                false,
                                            ))
                                            .on_hover_text("Open output folder in Explorer")
                                            .clicked()
                                        {
                                            Self::open_in_explorer(dir);
                                        }
                                    }
                                });
                            });
                    });
            });
    }

    fn render_log_panel(&mut self, ctx: &egui::Context, p: Palette) {
        if !self.show_logs {
            return;
        }
        egui::TopBottomPanel::bottom("log_panel")
            .resizable(true)
            .default_height(165.0)
            .min_height(100.0)
            .frame(
                egui::Frame::NONE
                    .fill(p.bg_surface)
                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                    .inner_margin(Margin::same(10)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("ACTIVITY LOG")
                            .size(10.5)
                            .strong()
                            .color(p.text_muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Clear").on_hover_text("Clear log").clicked() {
                            self.logs.clear();
                        }
                        if ui
                            .small_button("Copy")
                            .on_hover_text("Copy all logs to clipboard")
                            .clicked()
                        {
                            let all = self
                                .logs
                                .iter()
                                .map(|l| l.text.as_str())
                                .collect::<Vec<_>>()
                                .join("\n");
                            ctx.copy_text(all);
                        }
                    });
                });
                ui.add_space(4.0);

                egui::ScrollArea::vertical()
                    .id_salt("log_scroll")
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for entry in &self.logs {
                            let color = match entry.level {
                                LogLevel::Info => p.text_secondary,
                                LogLevel::Success => ACCENT_GREEN,
                                LogLevel::Warning => ACCENT_ORANGE,
                                LogLevel::Error => ACCENT_RED,
                                LogLevel::Wait => p.log_wait,
                                LogLevel::Auto => ACCENT_CYAN,
                                LogLevel::Muted => p.text_muted,
                            };
                            ui.label(thai_job(&entry.text, 11.5, color, true));
                        }
                    });
            });
    }

    fn render_main_area(&mut self, ctx: &egui::Context, p: Palette) {
        let is_hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let th = self.language == Language::Th;

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(p.bg_canvas).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                // Top Action Toolbar
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.is_processing,
                            egui::Button::new(thai_job(
                                if th { "+ เพิ่ม PDF" } else { "+ Add PDFs" },
                                12.5,
                                p.text_primary,
                                false,
                            ))
                            .fill(p.bg_card)
                            .stroke(Stroke::new(1.0_f32, p.border_strong))
                            .corner_radius(CornerRadius::same(7))
                            .min_size(Vec2::new(112.0, 34.0)),
                        )
                        .on_hover_text("Select PDF files to add to the queue")
                        .clicked()
                    {
                        if let Some(files) = rfd::FileDialog::new()
                            .add_filter("PDF Files", &["pdf"])
                            .pick_files()
                        {
                            self.add_files(files);
                        }
                    }

                    if ui
                        .add_enabled(
                            !self.is_processing && !self.queue.is_empty(),
                            egui::Button::new(thai_job(
                                if th { "ล้างคิว" } else { "Clear" },
                                12.5,
                                p.text_secondary,
                                false,
                            ))
                                .fill(p.bg_card)
                                .corner_radius(CornerRadius::same(7))
                                .min_size(Vec2::new(72.0, 34.0)),
                        )
                        .on_hover_text("Clear all files from queue")
                        .clicked()
                    {
                        self.queue.clear();
                        self.textures.clear();
                        self.progress = 0.0;
                        self.completed_pages = 0;
                        self.total_pages = 0;
                        self.status_text = "Ready".to_string();
                    }

                    if !self.queue.is_empty() {
                        let total_sz: u64 = self.queue.iter().map(|q| q.size_bytes).sum();
                        let total_pg: usize = self.queue.iter().map(|q| q.page_count).sum();
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "{} files • {}p • {}",
                                self.queue.len(),
                                total_pg,
                                format_bytes(total_sz)
                            ))
                            .size(12.0)
                            .color(p.text_muted),
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.is_processing {
                            if ui
                                .add(
                                    egui::Button::new(thai_job(
                                        if th { "■  ยกเลิก" } else { "■  Cancel" },
                                        12.5,
                                        Color32::WHITE,
                                        false,
                                    ))
                                    .fill(ACCENT_RED)
                                    .corner_radius(CornerRadius::same(7))
                                    .min_size(Vec2::new(130.0, 34.0)),
                                )
                                .on_hover_text("Stop conversion immediately")
                                .clicked()
                            {
                                self.cancel_processing();
                            }
                        } else {
                            let can_start = !self.queue.is_empty() && self.gs_exe.is_some();
                            if ui
                                .add_enabled(
                                    can_start,
                                    egui::Button::new(thai_job(
                                        if th { "▶  แปลงไฟล์" } else { "▶  Convert" },
                                        12.5,
                                        if can_start {
                                            Color32::WHITE
                                        } else {
                                            p.text_muted
                                        },
                                        false,
                                    ))
                                    .fill(if can_start { ACCENT_GREEN } else { p.bg_card })
                                    .corner_radius(CornerRadius::same(7))
                                    .min_size(Vec2::new(130.0, 34.0)),
                                )
                                .on_hover_text("Start converting queued PDFs")
                                .clicked()
                            {
                                self.start_processing();
                            }
                        }
                    });
                });

                // Progress Bar Row (only visible while processing)
                if self.is_processing {
                    ui.add_space(10.0);
                    egui::Frame::NONE
                        .fill(p.bg_surface)
                        .stroke(Stroke::new(1.0_f32, p.border_subtle))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(12, 7))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().size(14.0).color(ACCENT_BLUE));
                                ui.label(
                                    RichText::new(&self.status_text)
                                        .size(12.0)
                                        .strong()
                                        .color(ACCENT_BLUE),
                                );
                                if self.total_pages > 0 {
                                    ui.label(
                                        RichText::new(format!(
                                            "({}/{})",
                                            self.completed_pages, self.total_pages
                                        ))
                                        .size(11.5)
                                        .color(p.text_muted),
                                    );
                                }
                                let pct = (self.progress * 100.0).round() as u32;
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(format!("{}%", pct))
                                                .size(11.5)
                                                .strong()
                                                .color(p.text_primary),
                                        );
                                        ui.add(
                                            egui::ProgressBar::new(self.progress)
                                                .desired_height(8.0)
                                                .corner_radius(CornerRadius::same(4))
                                                .desired_width(ui.available_width()),
                                        );
                                    },
                                );
                            });
                        });
                }

                ui.add_space(12.0);

                // Drop Zone / Queue Grid
                let border_color = if is_hovering_files {
                    ACCENT_BLUE
                } else {
                    p.border_subtle
                };
                let frame = egui::Frame::NONE
                    .fill(p.bg_surface)
                    .stroke(Stroke::new(
                        if is_hovering_files { 2.0_f32 } else { 1.0_f32 },
                        border_color,
                    ))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(14));

                let mut to_remove: Option<usize> = None;
                let mut to_open: Option<PathBuf> = None;

                frame.show(ui, |ui| {
                    let avail = ui.available_size();
                    ui.set_min_size(Vec2::new(avail.x, avail.y.max(220.0)));

                    if self.queue.is_empty() {
                        ui.centered_and_justified(|ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space((avail.y * 0.25).max(32.0));

                                let (badge_rect, badge_resp) = ui.allocate_exact_size(
                                    Vec2::new(54.0, 54.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().rect(
                                    badge_rect,
                                    CornerRadius::same(14),
                                    p.bg_selected,
                                    Stroke::new(1.5_f32, ACCENT_BLUE),
                                    egui::StrokeKind::Inside,
                                );
                                ui.painter().text(
                                    badge_rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    "PDF",
                                    egui::FontId::proportional(15.0),
                                    ACCENT_BLUE,
                                );
                                badge_resp.on_hover_text(
                                    "Supports Thai/Unicode filenames • CMYK Multiply Overprint • True RGB",
                                );

                                ui.add_space(10.0);
                                ui.label(thai_job(
                                    if th {
                                        "วางไฟล์ PDF ที่นี่"
                                    } else {
                                        "Drop PDFs here"
                                    },
                                    17.0,
                                    if is_hovering_files {
                                        ACCENT_BLUE
                                    } else {
                                        p.text_primary
                                    },
                                    false,
                                ));
                                ui.add_space(12.0);
                                if ui
                                    .add(
                                        egui::Button::new(thai_job(
                                            if th {
                                                "+ เลือกไฟล์ PDF"
                                            } else {
                                                "+ Browse PDFs"
                                            },
                                            13.0,
                                            Color32::WHITE,
                                            false,
                                        ))
                                        .fill(ACCENT_BLUE)
                                        .corner_radius(CornerRadius::same(7))
                                        .min_size(Vec2::new(140.0, 32.0)),
                                    )
                                    .on_hover_text("Drag & drop PDFs or click to browse")
                                    .clicked()
                                {
                                    if let Some(files) = rfd::FileDialog::new()
                                        .add_filter("PDF Files", &["pdf"])
                                        .pick_files()
                                    {
                                        self.add_files(files);
                                    }
                                }
                            });
                        });
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("queue_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(12.0, 12.0);
                                    for (idx, item) in self.queue.iter().enumerate() {
                                        let card_stroke = match &item.status {
                                            FileStatus::Done(_) => {
                                                Stroke::new(1.0_f32, ACCENT_GREEN)
                                            }
                                            FileStatus::Failed(_) => {
                                                Stroke::new(1.0_f32, ACCENT_RED)
                                            }
                                            FileStatus::Processing(_) => {
                                                Stroke::new(1.5_f32, ACCENT_BLUE)
                                            }
                                            _ => Stroke::new(1.0_f32, p.border_subtle),
                                        };

                                        egui::Frame::NONE
                                            .fill(p.bg_card)
                                            .stroke(card_stroke)
                                            .corner_radius(CornerRadius::same(8))
                                            .inner_margin(Margin::same(10))
                                            .show(ui, |ui| {
                                                ui.set_width(176.0);
                                                ui.set_height(218.0);

                                                ui.vertical(|ui| {
                                                    ui.allocate_ui_with_layout(
                                                        Vec2::new(ui.available_width(), 20.0),
                                                        egui::Layout::left_to_right(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.label(
                                                                RichText::new(format!(
                                                                    "{}p • {}",
                                                                    item.page_count,
                                                                    format_bytes(item.size_bytes)
                                                                ))
                                                                .size(10.5)
                                                                .color(p.text_muted),
                                                            );
                                                            ui.with_layout(
                                                                egui::Layout::right_to_left(
                                                                    egui::Align::Center,
                                                                ),
                                                                |ui| {
                                                                    if !self.is_processing
                                                                        && ui
                                                                            .small_button("×")
                                                                            .on_hover_text("Remove")
                                                                            .clicked()
                                                                    {
                                                                        to_remove = Some(idx);
                                                                    }
                                                                },
                                                            );
                                                        },
                                                    );

                                                    ui.add_space(6.0);

                                                    ui.vertical_centered(|ui| {
                                                        egui::Frame::NONE
                                                            .fill(p.bg_canvas)
                                                            .corner_radius(CornerRadius::same(4))
                                                            .inner_margin(Margin::same(4))
                                                            .show(ui, |ui| {
                                                                if let Some(tex) =
                                                                    self.textures.get(&item.path)
                                                                {
                                                                    let sz = tex.size_vec2();
                                                                    let max_h = 112.0;
                                                                    let scale = (max_h / sz.y)
                                                                        .min(144.0 / sz.x);
                                                                    ui.image((
                                                                        tex.id(),
                                                                        sz * scale,
                                                                    ));
                                                                } else {
                                                                    let (rect, _) = ui
                                                                        .allocate_exact_size(
                                                                            Vec2::new(84.0, 112.0),
                                                                            egui::Sense::hover(),
                                                                        );
                                                                    ui.painter().text(
                                                                        rect.center(),
                                                                        egui::Align2::CENTER_CENTER,
                                                                        "PDF",
                                                                        egui::FontId::proportional(
                                                                            14.0,
                                                                        ),
                                                                        p.text_muted,
                                                                    );
                                                                }
                                                            });
                                                    });

                                                    ui.add_space(8.0);

                                                    let display_name =
                                                        if item.name.chars().count() > 22 {
                                                            format!(
                                                                "{}…",
                                                                item.name
                                                                    .chars()
                                                                    .take(21)
                                                                    .collect::<String>()
                                                            )
                                                        } else {
                                                            item.name.clone()
                                                        };
                                                    ui.label(thai_job(
                                                        &display_name,
                                                        11.5,
                                                        p.text_primary,
                                                        false,
                                                    ))
                                                    .on_hover_text(thai_job(
                                                        &format!(
                                                            "{}\n{}",
                                                            item.name,
                                                            item.path.display()
                                                        ),
                                                        11.5,
                                                        p.text_primary,
                                                        false,
                                                    ));

                                                    ui.add_space(2.0);

                                                    let (s_text, s_color) = match &item.status {
                                                        FileStatus::Ready => {
                                                            ("Ready".to_string(), p.text_muted)
                                                        }
                                                        FileStatus::Processing(msg) => {
                                                            (format!("⚙ {}", msg), ACCENT_BLUE)
                                                        }
                                                        FileStatus::Done(sz) => (
                                                            format!("✓ {}", sz),
                                                            ACCENT_GREEN,
                                                        ),
                                                        FileStatus::Failed(_) => {
                                                            ("✕ Failed".to_string(), ACCENT_RED)
                                                        }
                                                        FileStatus::Cancelled => {
                                                            ("■ Cancelled".to_string(), p.text_muted)
                                                        }
                                                    };
                                                    ui.horizontal(|ui| {
                                                        let s_lbl = ui.label(
                                                            RichText::new(s_text)
                                                                .size(11.0)
                                                                .strong()
                                                                .color(s_color),
                                                        );
                                                        if let FileStatus::Failed(ref err) =
                                                            item.status
                                                        {
                                                            s_lbl.on_hover_text(err);
                                                        }
                                                        if let Some(ref out) = item.output_path {
                                                            ui.with_layout(
                                                                egui::Layout::right_to_left(
                                                                    egui::Align::Center,
                                                                ),
                                                                |ui| {
                                                                    if ui
                                                                        .small_button("Open")
                                                                        .on_hover_text(
                                                                            out.to_string_lossy(),
                                                                        )
                                                                        .clicked()
                                                                    {
                                                                        to_open = Some(out.clone());
                                                                    }
                                                                },
                                                            );
                                                        }
                                                    });
                                                });
                                            });
                                    }
                                });
                            });
                    }
                });

                if let Some(idx) = to_remove {
                    let removed = self.queue.remove(idx);
                    self.textures.remove(&removed.path);
                }
                if let Some(out) = to_open {
                    Self::open_in_explorer(&out);
                }
            });
    }

    fn render_about_modal(&mut self, ctx: &egui::Context, p: Palette) {
        if !self.about_open {
            return;
        }
        let th = self.language == Language::Th;
        let title = if th { "เกี่ยวกับ PDF2Img-Beta" } else { "About PDF2Img-Beta" };

        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .auto_sized()
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(410.0);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if let Some(ref icon_tex) = self.app_icon_tex {
                        ui.image((icon_tex.id(), Vec2::splat(36.0)));
                        ui.add_space(8.0);
                    }
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("PDF2Img-Beta")
                                .size(17.0)
                                .strong()
                                .color(p.text_primary),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Rust Native Engine  •  Ghostscript 10.06  •  Built {}",
                                env!("BUILD_DATE")
                            ))
                            .size(11.0)
                            .color(ACCENT_BLUE),
                        );
                    });
                });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);

                let desc = if th {
                    "โปรแกรมแปลงไฟล์ PDF จาก Vector เป็น Raster อย่างแม่นยำ ช่วยให้เอกสารแสดงผลได้ถูกต้องตรงกันบนทุกอุปกรณ์ ในระดับความละเอียดที่เหมาะสมกับการใช้งานจริง พร้อมช่วยปกป้องไฟล์ Vector ต้นฉบับความละเอียดสูงจากการนำไปใช้งานต่อโดยไม่ได้รับอนุญาต"
                } else {
                    "A precision Vector-to-Raster PDF converter that ensures consistent, accurate rendering across every device at the exact resolution you need—while protecting high-resolution source vector artwork from unauthorized reuse."
                };
                ui.label(thai_job(desc, 12.5, p.text_secondary, false));

                ui.add_space(8.0);
                let highlights = if th {
                    "• คงค่าสี CMYK Multiply / Overprint และ K-only\n• แปลงสี True RGB ด้วย ICC Color Management\n• ปรับความละเอียดอัตโนมัติสำหรับส่งเมล (< 20 MB)\n• ประมวลผลหลายหน้าพร้อมกันด้วย Multi-Core CPU"
                } else {
                    "• Preserves CMYK Multiply / Overprint & K-only black\n• True RGB conversion with ICC Color Management\n• Auto-compress binary search (< 20 MB for mail)\n• Multi-core parallel page rasterization"
                };
                ui.label(thai_job(highlights, 11.5, p.text_muted, false));

                ui.add_space(8.0);
                ui.hyperlink_to(
                    RichText::new("GitHub: hokpeephokpeep/PDF2Img-beta")
                        .size(11.5)
                        .color(ACCENT_BLUE),
                    "https://github.com/hokpeephokpeep/PDF2Img-beta",
                );

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("© tonwtch  •  Built {}", env!("BUILD_DATE")))
                            .size(11.0)
                            .color(p.text_muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(thai_job(
                                    if th { "ปิด" } else { "Close" },
                                    12.0,
                                    Color32::WHITE,
                                    false,
                                ))
                                .fill(ACCENT_BLUE)
                                .min_size(Vec2::new(76.0, 28.0)),
                            )
                            .clicked()
                        {
                            self.about_open = false;
                        }
                    });
                });
            });
    }

    fn render_overwrite_modal(&mut self, ctx: &egui::Context, p: Palette) {
        let Some(ref mut pending) = self.pending_overwrite else {
            return;
        };

        let mut decision: Option<OverwriteChoice> = None;
        let filename = pending
            .dst_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();

        egui::Window::new("File Exists")
            .collapsible(false)
            .resizable(false)
            .auto_sized()
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(340.0);
                ui.add_space(4.0);
                ui.label(RichText::new(filename).strong().color(p.text_primary));
                ui.add_space(6.0);
                ui.checkbox(&mut pending.apply_to_all, "Apply to all");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Overwrite").color(Color32::WHITE))
                                .fill(ACCENT_RED),
                        )
                        .clicked()
                    {
                        decision = Some(OverwriteChoice::Overwrite);
                    }
                    if ui.button("Save as New").clicked() {
                        decision = Some(OverwriteChoice::SaveAsNew);
                    }
                    if ui.button("Cancel").clicked() {
                        decision = Some(OverwriteChoice::Cancel);
                    }
                });
            });

        if let Some(choice) = decision {
            if let Some(p_req) = self.pending_overwrite.take() {
                let _ = p_req.reply.send(OverwriteResponse {
                    choice,
                    apply_to_all: p_req.apply_to_all,
                });
            }
        }
    }
}

impl eframe::App for Pdf2ImgApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.win32_taskbar_fixed {
            self.win32_taskbar_fixed = true;
            fix_win32_taskbar_styles();
        }
        self.poll_events(ctx);

        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() && !self.is_processing {
            self.add_files(dropped);
        }

        if self.is_processing {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }

        if !ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
            let sr = ctx.screen_rect();
            if sr.width() >= 740.0 && sr.height() >= 560.0 {
                self.last_window_size = (sr.width(), sr.height());
            }
        }

        let p = Palette::from_mode(self.theme_mode);
        self.render_top_header(ctx, p);
        self.render_sidebar(ctx, p);
        self.render_log_panel(ctx, p);
        self.render_main_area(ctx, p);
        self.render_overwrite_modal(ctx, p);
        self.render_about_modal(ctx, p);
        handle_borderless_resize(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.persist_settings();
    }
}

fn run_git_update_check() -> UpdateStatus {
    let repo_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));

    let git_cmd = |args: &[&str]| -> Result<String, String> {
        let mut cmd = std::process::Command::new("git");
        cmd.arg("-C").arg(&repo_dir).args(args);
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let out = cmd.output().map_err(|e| format!("git failed: {}", e))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if err.is_empty() {
                "git command failed".to_string()
            } else {
                err
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };

    let local_full = match git_cmd(&["rev-parse", "HEAD"]) {
        Ok(s) => s,
        Err(e) => return UpdateStatus::Error(e),
    };
    let remote_out = match git_cmd(&["ls-remote", "origin", "refs/heads/main"]) {
        Ok(s) => s,
        Err(e) => return UpdateStatus::Error(e),
    };
    let remote_full = match remote_out.split_whitespace().next() {
        Some(s) => s.to_string(),
        None => return UpdateStatus::Error("Remote main branch not found".to_string()),
    };

    let short = |s: &str| s.chars().take(7).collect::<String>();
    if local_full == remote_full {
        UpdateStatus::UpToDate(short(&local_full))
    } else {
        UpdateStatus::Available {
            local: short(&local_full),
            remote: short(&remote_full),
        }
    }
}

fn fix_win32_taskbar_styles() {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        extern "system" {
            fn FindWindowW(class_name: *const u16, window_name: *const u16) -> isize;
            fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
            fn SetWindowLongW(hwnd: isize, index: i32, new_long: i32) -> i32;
            fn SetWindowPos(
                hwnd: isize,
                after: isize,
                x: i32,
                y: i32,
                cx: i32,
                cy: i32,
                flags: u32,
            ) -> i32;
        }

        const GWL_STYLE: i32 = -16;
        const GWL_EXSTYLE: i32 = -20;
        const WS_SYSMENU: i32 = 0x0008_0000;
        const WS_MINIMIZEBOX: i32 = 0x0002_0000;
        const WS_MAXIMIZEBOX: i32 = 0x0001_0000;
        const WS_EX_APPWINDOW: i32 = 0x0004_0000;
        const WS_EX_TOOLWINDOW: i32 = 0x0000_0080;
        const SWP_NOSIZE: u32 = 0x0001;
        const SWP_NOMOVE: u32 = 0x0002;
        const SWP_NOZORDER: u32 = 0x0004;
        const SWP_FRAMECHANGED: u32 = 0x0020;

        let title: Vec<u16> = "PDF2Img-Beta\0".encode_utf16().collect();
        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if hwnd != 0 {
                let style = GetWindowLongW(hwnd, GWL_STYLE);
                SetWindowLongW(
                    hwnd,
                    GWL_STYLE,
                    style | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX,
                );
                let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
                SetWindowLongW(
                    hwnd,
                    GWL_EXSTYLE,
                    (ex & !WS_EX_TOOLWINDOW) | WS_EX_APPWINDOW,
                );
                SetWindowPos(
                    hwnd,
                    0,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
                );
            }
        }
    }
}

fn handle_borderless_resize(ctx: &egui::Context) {
    if ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
        return;
    }
    let screen_rect = ctx.screen_rect();
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let local = pos - screen_rect.min;
    let w = screen_rect.width();
    let h = screen_rect.height();
    let edge = 5.0_f32;

    let left = local.x < edge;
    let right = local.x > w - edge;
    let top = local.y < edge;
    let bottom = local.y > h - edge;

    let dir = match (left, right, top, bottom) {
        (true, _, true, _) => Some(egui::ResizeDirection::NorthWest),
        (_, true, true, _) => Some(egui::ResizeDirection::NorthEast),
        (true, _, _, true) => Some(egui::ResizeDirection::SouthWest),
        (_, true, _, true) => Some(egui::ResizeDirection::SouthEast),
        (true, _, _, _) => Some(egui::ResizeDirection::West),
        (_, true, _, _) => Some(egui::ResizeDirection::East),
        (_, _, true, _) => Some(egui::ResizeDirection::North),
        (_, _, _, true) => Some(egui::ResizeDirection::South),
        _ => None,
    };

    if let Some(d) = dir {
        let icon = match d {
            egui::ResizeDirection::North | egui::ResizeDirection::South => {
                egui::CursorIcon::ResizeVertical
            }
            egui::ResizeDirection::East | egui::ResizeDirection::West => {
                egui::CursorIcon::ResizeHorizontal
            }
            egui::ResizeDirection::NorthWest | egui::ResizeDirection::SouthEast => {
                egui::CursorIcon::ResizeNwSe
            }
            egui::ResizeDirection::NorthEast | egui::ResizeDirection::SouthWest => {
                egui::CursorIcon::ResizeNeSw
            }
        };
        ctx.set_cursor_icon(icon);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(d));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WinBtnKind {
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn window_ctrl_button(
    ui: &mut egui::Ui,
    kind: WinBtnKind,
    tooltip: &str,
    p: Palette,
) -> bool {
    let desired = Vec2::new(30.0, 26.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    let hovered = resp.hovered();
    let is_close = kind == WinBtnKind::Close;
    let fill = if hovered {
        if is_close {
            ACCENT_RED
        } else {
            p.bg_card_hover
        }
    } else {
        Color32::TRANSPARENT
    };
    let fg = if hovered && is_close {
        Color32::WHITE
    } else if hovered {
        p.text_primary
    } else {
        p.text_secondary
    };

    ui.painter().rect_filled(rect, CornerRadius::same(5), fill);
    let c = rect.center();
    let stroke = Stroke::new(1.25_f32, fg);
    match kind {
        WinBtnKind::Minimize => {
            let y = c.y.round() + 0.5;
            ui.painter().line_segment(
                [egui::pos2((c.x - 5.0).round(), y), egui::pos2((c.x + 5.0).round(), y)],
                stroke,
            );
        }
        WinBtnKind::Maximize => {
            let r = egui::Rect::from_center_size(
                egui::pos2(c.x.round() + 0.5, c.y.round() + 0.5),
                Vec2::splat(9.0),
            );
            ui.painter()
                .rect_stroke(r, CornerRadius::ZERO, stroke, egui::StrokeKind::Middle);
        }
        WinBtnKind::Restore => {
            let r_back = egui::Rect::from_center_size(
                egui::pos2(c.x.round() + 2.0, c.y.round() - 1.5),
                Vec2::splat(7.5),
            );
            let r_front = egui::Rect::from_center_size(
                egui::pos2(c.x.round() - 1.5, c.y.round() + 2.0),
                Vec2::splat(7.5),
            );
            ui.painter().rect_stroke(
                r_back,
                CornerRadius::ZERO,
                stroke,
                egui::StrokeKind::Middle,
            );
            ui.painter().rect_filled(r_front, CornerRadius::ZERO, fill);
            ui.painter().rect_stroke(
                r_front,
                CornerRadius::ZERO,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        WinBtnKind::Close => {
            let d = 4.5_f32;
            ui.painter().line_segment(
                [egui::pos2(c.x - d, c.y - d), egui::pos2(c.x + d, c.y + d)],
                stroke,
            );
            ui.painter().line_segment(
                [egui::pos2(c.x + d, c.y - d), egui::pos2(c.x - d, c.y + d)],
                stroke,
            );
        }
    }
    resp.on_hover_text(tooltip).clicked()
}

fn pill_toggle_switch(
    ui: &mut egui::Ui,
    left_label: &str,
    right_label: &str,
    is_right_selected: bool,
) -> bool {
    let total_w = 114.0_f32;
    let total_h = 28.0_f32;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(total_w, total_h), egui::Sense::click());

    let track_color = Color32::from_rgb(0x38, 0xbd, 0xf8);
    let thumb_color = Color32::WHITE;
    let active_text = Color32::from_rgb(0x02, 0x84, 0xc7);
    let inactive_text = Color32::from_rgb(0x0c, 0x4a, 0x6e);

    // Outer pill track
    ui.painter()
        .rect_filled(rect, CornerRadius::same(14), track_color);

    // White sliding thumb
    let pad = 3.0_f32;
    let half_w = (total_w - pad * 2.0) * 0.5;
    let thumb_rect = if is_right_selected {
        egui::Rect::from_min_max(
            egui::pos2(rect.left() + pad + half_w, rect.top() + pad),
            egui::pos2(rect.right() - pad, rect.bottom() - pad),
        )
    } else {
        egui::Rect::from_min_max(
            egui::pos2(rect.left() + pad, rect.top() + pad),
            egui::pos2(rect.left() + pad + half_w, rect.bottom() - pad),
        )
    };
    ui.painter()
        .rect_filled(thumb_rect, CornerRadius::same(11), thumb_color);

    // Left & Right labels
    let left_center = egui::pos2(rect.left() + pad + half_w * 0.5, rect.center().y);
    let right_center = egui::pos2(rect.right() - pad - half_w * 0.5, rect.center().y);

    ui.painter().text(
        left_center,
        egui::Align2::CENTER_CENTER,
        left_label,
        egui::FontId::proportional(11.5),
        if !is_right_selected {
            active_text
        } else {
            inactive_text
        },
    );
    ui.painter().text(
        right_center,
        egui::Align2::CENTER_CENTER,
        right_label,
        egui::FontId::proportional(11.5),
        if is_right_selected {
            active_text
        } else {
            inactive_text
        },
    );

    resp.clicked()
}

fn menu_item_button(ui: &mut egui::Ui, label: &str, active: bool, p: Palette) -> bool {
    let desired = Vec2::new(ui.available_width(), 28.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    let fill = if active {
        p.bg_selected
    } else if resp.hovered() {
        p.bg_card_hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(5), fill);
    let fg = if active { ACCENT_BLUE } else { p.text_primary };
    let galley = thai_galley(ui, label, 12.0, fg, false);
    let pos = egui::pos2(rect.left() + 8.0, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(pos, galley, fg);
    resp.clicked()
}

fn section_header(ui: &mut egui::Ui, title: &str, p: Palette) {
    ui.label(thai_job(title, 10.5, p.text_muted, false));
    ui.add_space(5.0);
}

fn profile_title(p: Profile) -> &'static str {
    match p {
        Profile::Small150 => "Small",
        Profile::Preview200 => "Preview",
        Profile::Print300 => "Print",
        Profile::PrintPro600 => "Print Pro",
        Profile::PrintProMax1200 => "Print Pro Max",
        Profile::ForMailAuto20MB => "For Mail",
        Profile::ForScreen144 => "For Screen",
    }
}

fn profile_badge(p: Profile) -> &'static str {
    match p {
        Profile::Small150 => "150 DPI",
        Profile::Preview200 => "200 DPI",
        Profile::Print300 => "300 DPI",
        Profile::PrintPro600 => "600 DPI",
        Profile::PrintProMax1200 => "1200 DPI",
        Profile::ForMailAuto20MB => "< 20 MB",
        Profile::ForScreen144 => "144 DPI",
    }
}

fn profile_tooltip(p: Profile) -> &'static str {
    match p {
        Profile::Small150 => "Compact raster PDF at 150 DPI",
        Profile::Preview200 => "Balanced preview quality at 200 DPI",
        Profile::Print300 => "Standard print quality at 300 DPI",
        Profile::PrintPro600 => "High-detail professional print at 600 DPI",
        Profile::PrintProMax1200 => "Maximum archival sharpness at 1200 DPI",
        Profile::ForMailAuto20MB => "Auto-tunes DPI (72–1200) to keep output under 20 MB",
        Profile::ForScreen144 => "Retina/screen-optimized raster PDF at 144 DPI",
    }
}

fn color_short_label(m: ColorMode) -> &'static str {
    match m {
        ColorMode::Original => "Original",
        ColorMode::Rgb => "RGB",
        ColorMode::Cmyk => "CMYK",
        ColorMode::Grayscale => "Grayscale",
    }
}

fn color_tooltip(m: ColorMode) -> &'static str {
    match m {
        ColorMode::Original => "Auto-detects native CMYK or RGB per document",
        ColorMode::Rgb => "Converts to True RGB (DeviceRGB) with ICC color management",
        ColorMode::Cmyk => "Preserves CMYK channels, K-only black, and Multiply/Overprint",
        ColorMode::Grayscale => "Converts output to 8-bit Grayscale",
    }
}

fn profile_card_button(
    ui: &mut egui::Ui,
    title: &str,
    badge: &str,
    tooltip: &str,
    selected: bool,
    accent: Color32,
    p: Palette,
) -> bool {
    let desired = Vec2::new(ui.available_width(), 32.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    let fill = if selected {
        p.bg_selected
    } else if resp.hovered() {
        p.bg_card_hover
    } else {
        p.bg_card
    };
    let stroke = if selected {
        Stroke::new(1.5_f32, accent)
    } else {
        Stroke::new(1.0_f32, p.border_subtle)
    };
    let title_color = if selected {
        p.text_primary
    } else {
        p.text_secondary
    };
    let badge_color = if selected { accent } else { p.text_muted };

    ui.painter()
        .rect(rect, CornerRadius::same(7), fill, stroke, egui::StrokeKind::Inside);

    ui.painter().text(
        egui::pos2(rect.left() + 10.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        title,
        egui::FontId::proportional(12.5),
        title_color,
    );
    ui.painter().text(
        egui::pos2(rect.right() - 10.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        badge,
        egui::FontId::proportional(10.5),
        badge_color,
    );

    ui.add_space(4.0);
    resp.on_hover_text(tooltip).clicked()
}

fn color_chip_button(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: &str,
    dot: Color32,
    selected: bool,
    p: Palette,
) -> bool {
    let desired = Vec2::new(ui.available_width(), 30.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    let fill = if selected {
        p.bg_selected
    } else if resp.hovered() {
        p.bg_card_hover
    } else {
        p.bg_card
    };
    let stroke = if selected {
        Stroke::new(1.5_f32, dot)
    } else {
        Stroke::new(1.0_f32, p.border_subtle)
    };

    ui.painter()
        .rect(rect, CornerRadius::same(7), fill, stroke, egui::StrokeKind::Inside);
    ui.painter()
        .circle_filled(egui::pos2(rect.left() + 12.0, rect.center().y), 4.0, dot);
    ui.painter().text(
        egui::pos2(rect.left() + 22.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.0),
        if selected {
            p.text_primary
        } else {
            p.text_secondary
        },
    );
    resp.on_hover_text(tooltip).clicked()
}
