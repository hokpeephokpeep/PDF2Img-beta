use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crossbeam_channel::Sender;
use lopdf::Document;
use rayon::prelude::*;
use uuid::Uuid;

use crate::models::{
    format_bytes, ColorMode, EngineEvent, FileStatus, LogEntry, LogLevel, OverwriteChoice,
    OverwriteResponse, Profile,
};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

const TARGET_EST_MAX_BYTES: u64 = 18 * 1024 * 1024; // 18.0 MB
const FINAL_MAX_BYTES: u64 = 19 * 1024 * 1024; // 19.0 MB
const HEADROOM_BYTES: u64 = 12 * 1024 * 1024; // 12.0 MB
const HARD_FALLBACK_MAX_BYTES: u64 = 19_900_000; // ~19.9 MB

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeColorSpace {
    Rgb,
    Cmyk,
}

impl NativeColorSpace {
    pub fn as_str(self) -> &'static str {
        match self {
            NativeColorSpace::Rgb => "RGB",
            NativeColorSpace::Cmyk => "CMYK",
        }
    }
}

pub fn find_gs_executable() -> Option<PathBuf> {
    let mut candidates = Vec::new();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("gs_bin").join("gswin64c.exe"));
            candidates.push(dir.join("..").join("..").join("gs_bin").join("gswin64c.exe"));
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("gs_bin").join("gswin64c.exe"));
    }

    for path in candidates {
        if path.exists() {
            return Some(path);
        }
    }

    // Fallback to PATH
    for name in ["gswin64c.exe", "gswin64c", "gswin32c", "gs"] {
        if which_exists(name) {
            return Some(PathBuf::from(name));
        }
    }

    None
}

fn which_exists(name: &str) -> bool {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.join(name).is_file() {
                return true;
            }
        }
    }
    false
}

pub fn gs_command(gs_exe: &Path) -> Command {
    let mut cmd = Command::new(gs_exe);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

pub fn cleanup_stale_temp_dirs() {
    let temp_dir = std::env::temp_dir();
    if let Ok(entries) = fs::read_dir(temp_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("pdf2img_rs_") {
                let p = entry.path();
                if p.is_dir() {
                    let _ = fs::remove_dir_all(p);
                } else {
                    let _ = fs::remove_file(p);
                }
            }
        }
    }
}

pub struct PdfMeta {
    pub page_count: usize,
    pub is_encrypted: bool,
    pub native_cs: NativeColorSpace,
    pub raster_ratio: f32,
}

pub fn inspect_pdf(path: &Path) -> PdfMeta {
    let doc = match Document::load(path) {
        Ok(d) => d,
        Err(_) => {
            return PdfMeta {
                page_count: 1,
                is_encrypted: true,
                native_cs: NativeColorSpace::Rgb,
                raster_ratio: 0.5,
            };
        }
    };

    let is_encrypted = doc.is_encrypted();
    if is_encrypted {
        return PdfMeta {
            page_count: 0,
            is_encrypted: true,
            native_cs: NativeColorSpace::Rgb,
            raster_ratio: 0.5,
        };
    }

    let pages = doc.get_pages();
    let page_count = pages.len().max(1);
    let native_cs = detect_colorspace(&doc);
    let raster_ratio = estimate_raster_ratio(&doc);

    PdfMeta {
        page_count,
        is_encrypted: false,
        native_cs,
        raster_ratio,
    }
}

fn detect_colorspace(doc: &Document) -> NativeColorSpace {
    if let Ok(catalog) = doc.catalog() {
        if catalog.has(b"OutputIntents") {
            return NativeColorSpace::Cmyk;
        }
    }

    let pages = doc.get_pages();
    for (_, &page_id) in pages.iter().take(15) {
        // Check page images for DeviceCMYK
        if let Ok(images) = doc.get_page_images(page_id) {
            for img in images {
                if img.color_space.as_deref().unwrap_or("").contains("CMYK") {
                    return NativeColorSpace::Cmyk;
                }
            }
        }

        // Check raw content stream for CMYK markers
        if let Ok(content) = doc.get_page_content(page_id) {
            if contains_bytes(&content, b"/DeviceCMYK")
                || contains_bytes(&content, b" k\n")
                || contains_bytes(&content, b" K\n")
                || contains_bytes(&content, b" k\r")
                || contains_bytes(&content, b" K\r")
            {
                return NativeColorSpace::Cmyk;
            }
        }
    }

    NativeColorSpace::Rgb
}

fn estimate_raster_ratio(doc: &Document) -> f32 {
    let pages = doc.get_pages();
    let mut img_bytes: u64 = 0;
    let mut other_bytes: u64 = 0;

    for (_, &page_id) in pages.iter().take(10) {
        if let Ok(images) = doc.get_page_images(page_id) {
            for img in images {
                img_bytes += (img.content.len() as u64).max(100_000);
            }
        }
        if let Ok(content) = doc.get_page_content(page_id) {
            other_bytes += content.len() as u64;
        }
    }

    let total = img_bytes + other_bytes;
    if total == 0 {
        0.5
    } else {
        img_bytes as f32 / total as f32
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

pub fn target_colorspace_name(native: NativeColorSpace, mode: ColorMode) -> &'static str {
    match mode {
        ColorMode::Original => native.as_str(),
        ColorMode::Rgb => "RGB",
        ColorMode::Cmyk => "CMYK",
        ColorMode::Grayscale => "GRAY",
    }
}

pub fn recommended_workers(dpi: u32) -> usize {
    let cores = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    if dpi >= 1200 {
        (cores / 4).clamp(1, 2)
    } else if dpi >= 600 {
        (cores / 2).clamp(2, 4)
    } else {
        cores.clamp(2, 6)
    }
}

pub fn build_auto_steps() -> Vec<u32> {
    let mut steps = vec![72, 96, 120, 144];
    let mut r = 150;
    while r <= 1200 {
        steps.push(r);
        r += 50;
    }
    steps
}

pub fn get_new_name(dst_base: &Path) -> PathBuf {
    let parent = dst_base.parent().unwrap_or_else(|| Path::new("."));
    let stem = dst_base
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "output".to_string());
    let mut copy_num = 1;
    loop {
        let candidate = parent.join(format!("{} ({}).pdf", stem, copy_num));
        if !candidate.exists() {
            return candidate;
        }
        copy_num += 1;
    }
}

pub fn render_thumbnail(gs_exe: &Path, src: &Path) -> Option<(usize, usize, Vec<u8>)> {
    let temp_dir = std::env::temp_dir();
    let id = Uuid::new_v4().simple().to_string();
    let safe_src = temp_dir.join(format!("pdf2img_rs_thumb_{}_in.pdf", id));
    let safe_png = temp_dir.join(format!("pdf2img_rs_thumb_{}.png", id));

    let res = (|| {
        fs::copy(src, &safe_src).ok()?;
        let output = gs_command(gs_exe)
            .args([
                "-dSAFER",
                "-dBATCH",
                "-dNOPAUSE",
                "-q",
                "-sDEVICE=png16m",
                "-r36",
                "-dFirstPage=1",
                "-dLastPage=1",
                "-dTextAlphaBits=2",
                "-dGraphicsAlphaBits=2",
                &format!("-sOutputFile={}", to_gs_path(&safe_png)),
                &to_gs_path(&safe_src),
            ])
            .output()
            .ok()?;

        if !output.status.success() || !safe_png.exists() {
            return None;
        }

        let img = image::open(&safe_png).ok()?;
        let thumb = img.thumbnail(140, 180).to_rgba8();
        let (w, h) = thumb.dimensions();
        Some((w as usize, h as usize, thumb.into_raw()))
    })();

    let _ = fs::remove_file(&safe_src);
    let _ = fs::remove_file(&safe_png);
    res
}

fn to_gs_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub struct ConversionEngine {
    gs_exe: PathBuf,
    tx: Sender<EngineEvent>,
    cancelled: Arc<AtomicBool>,
    default_overwrite: Arc<Mutex<Option<OverwriteChoice>>>,
}

impl ConversionEngine {
    pub fn new(gs_exe: PathBuf, tx: Sender<EngineEvent>, cancelled: Arc<AtomicBool>) -> Self {
        Self {
            gs_exe,
            tx,
            cancelled,
            default_overwrite: Arc::new(Mutex::new(None)),
        }
    }

    fn log(&self, level: LogLevel, text: impl Into<String>) {
        let _ = self.tx.send(EngineEvent::Log(LogEntry {
            text: text.into(),
            level,
            replace_key: None,
        }));
    }

    fn log_replace(&self, level: LogLevel, key: &str, text: impl Into<String>) {
        let _ = self.tx.send(EngineEvent::Log(LogEntry {
            text: text.into(),
            level,
            replace_key: Some(key.to_string()),
        }));
    }

    fn delete_log_key(&self, key: &str) {
        let _ = self.tx.send(EngineEvent::DeleteLogKey(key.to_string()));
    }

    fn set_status(&self, path: &Path, status: FileStatus, output_path: Option<PathBuf>) {
        let _ = self.tx.send(EngineEvent::FileStatus {
            path: path.to_path_buf(),
            status,
            output_path,
        });
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn resolve_destination(&self, dst_base: &Path) -> Option<PathBuf> {
        let dst = dst_base.with_extension("pdf");
        if !dst.exists() {
            return Some(dst);
        }

        let remembered = *self.default_overwrite.lock().unwrap();
        let choice = if let Some(c) = remembered {
            c
        } else {
            let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
            let _ = self.tx.send(EngineEvent::AskOverwrite {
                dst_path: dst.clone(),
                reply: reply_tx,
            });
            match reply_rx.recv() {
                Ok(OverwriteResponse {
                    choice,
                    apply_to_all,
                }) => {
                    if apply_to_all && choice != OverwriteChoice::Cancel {
                        *self.default_overwrite.lock().unwrap() = Some(choice);
                    }
                    choice
                }
                Err(_) => OverwriteChoice::Cancel,
            }
        };

        match choice {
            OverwriteChoice::Overwrite => {
                self.log(LogLevel::Info, "  - [INFO] Overwriting existing file...");
                Some(dst)
            }
            OverwriteChoice::SaveAsNew => {
                let new_dst = get_new_name(dst_base);
                let name = new_dst
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                self.log(LogLevel::Info, format!("  - [INFO] Saving as new name: \"{}\"", name));
                Some(new_dst)
            }
            OverwriteChoice::Cancel => {
                self.cancelled.store(true, Ordering::Relaxed);
                None
            }
        }
    }

    pub fn run_batch(
        &self,
        files: Vec<PathBuf>,
        profile: Profile,
        color_mode: ColorMode,
        output_dir: Option<PathBuf>,
        max_workers: usize,
    ) {
        let total_files = files.len();
        let mut total_pages = 0usize;
        let mut metas = Vec::with_capacity(total_files);

        for f in &files {
            let meta = inspect_pdf(f);
            total_pages += meta.page_count.max(1);
            metas.push(meta);
        }

        let completed_pages = Arc::new(AtomicUsize::new(0));
        let mut succeeded = 0usize;
        let mut failed = 0usize;

        for (idx, (file, meta)) in files.into_iter().zip(metas.into_iter()).enumerate() {
            if self.is_cancelled() {
                self.set_status(&file, FileStatus::Cancelled, None);
                break;
            }

            let filename = file
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| file.to_string_lossy().to_string());
            self.log(
                LogLevel::Info,
                format!("\n--- [{}/{}] Processing: {} ---", idx + 1, total_files, filename),
            );
            self.set_status(&file, FileStatus::Processing("Starting...".to_string()), None);

            let src_size = fs::metadata(&file).map(|m| m.len()).unwrap_or(0);

            if meta.is_encrypted {
                self.log(
                    LogLevel::Error,
                    format!(
                        "  - [ERROR] Cannot read \"{}\". File might be corrupt or password protected.",
                        filename
                    ),
                );
                self.set_status(&file, FileStatus::Failed("Encrypted/Corrupt".to_string()), None);
                failed += 1;
                continue;
            }

            let stem = file
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "output".to_string());
            let base_dir = output_dir
                .clone()
                .unwrap_or_else(|| file.parent().unwrap_or_else(|| Path::new(".")).to_path_buf());
            let suffix = format!("{}{}", profile.suffix(), color_mode.suffix());
            let dst_base = base_dir.join(format!("{}_{}", stem, suffix));

            let dst_file = match self.resolve_destination(&dst_base) {
                Some(p) => p,
                None => {
                    self.set_status(&file, FileStatus::Cancelled, None);
                    break;
                }
            };

            let target_cs = target_colorspace_name(meta.native_cs, color_mode);
            self.log(
                LogLevel::Info,
                format!("  - [INFO] Document Native Colorspace: {}", meta.native_cs.as_str()),
            );
            self.log(
                LogLevel::Info,
                format!("  - [INFO] Target Output Colorspace: {}", target_cs),
            );

            let result = match profile.fixed_dpi() {
                Some(dpi) => self.convert_fixed(
                    &file,
                    &dst_file,
                    &meta,
                    dpi,
                    target_cs,
                    max_workers,
                    &completed_pages,
                    total_pages,
                ),
                None => self.auto_compress(
                    &file,
                    &dst_file,
                    &meta,
                    src_size,
                    target_cs,
                    max_workers,
                    &completed_pages,
                    total_pages,
                ),
            };

            match result {
                Ok(out_path) => {
                    let out_size = fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
                    let out_name = out_path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    self.log(
                        LogLevel::Success,
                        format!(
                            "  - [SUCCESS] {} → {}  |  Saved as: \"{}\"",
                            format_bytes(src_size),
                            format_bytes(out_size),
                            out_name
                        ),
                    );
                    self.set_status(
                        &file,
                        FileStatus::Done(format_bytes(out_size)),
                        Some(out_path),
                    );
                    succeeded += 1;
                }
                Err(e) => {
                    if self.is_cancelled() {
                        self.set_status(&file, FileStatus::Cancelled, None);
                    } else {
                        self.log(LogLevel::Error, format!("  - [ERROR] {}", e));
                        self.set_status(&file, FileStatus::Failed(e), None);
                        failed += 1;
                    }
                }
            }
        }

        let _ = self.tx.send(EngineEvent::BatchFinished {
            succeeded,
            failed,
            cancelled: self.is_cancelled(),
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn convert_fixed(
        &self,
        src: &Path,
        dst: &Path,
        meta: &PdfMeta,
        dpi: u32,
        target_cs: &str,
        max_workers: usize,
        completed_pages: &Arc<AtomicUsize>,
        total_pages: usize,
    ) -> Result<PathBuf, String> {
        let page_count = meta.page_count.max(1);
        let c_msg = if target_cs == "GRAY" {
            " (Grayscale)"
        } else {
            ""
        };

        if page_count <= 1 {
            self.log(
                LogLevel::Wait,
                format!("  - [Wait] Converting single-page PDF at {} DPI{}...", dpi, c_msg),
            );
            self.set_status(src, FileStatus::Processing(format!("{} DPI...", dpi)), None);
            self.run_gs_single(src, dst, dpi, 100, target_cs, None)?;
            let done = completed_pages.fetch_add(1, Ordering::Relaxed) + 1;
            let _ = self.tx.send(EngineEvent::Progress {
                completed_pages: done,
                total_pages,
            });
            Ok(dst.to_path_buf())
        } else {
            self.render_multipage_parallel(
                src,
                dst,
                page_count,
                dpi,
                100,
                target_cs,
                max_workers,
                "Converting multipage PDF",
                completed_pages,
                total_pages,
                true,
            )?;
            Ok(dst.to_path_buf())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_multipage_parallel(
        &self,
        src: &Path,
        dst: &Path,
        page_count: usize,
        dpi: u32,
        qual: u32,
        target_cs: &str,
        max_workers: usize,
        label: &str,
        completed_pages: &Arc<AtomicUsize>,
        total_pages: usize,
        count_towards_global: bool,
    ) -> Result<(), String> {
        let tmp_dir = std::env::temp_dir().join(format!("pdf2img_rs_{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&tmp_dir).map_err(|e| format!("Cannot create temp dir: {}", e))?;

        let safe_src = tmp_dir.join("input.pdf");
        if let Err(e) = fs::copy(src, &safe_src) {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(format!("Cannot stage source PDF: {}", e));
        }

        let file_done = Arc::new(AtomicUsize::new(0));
        self.log_replace(
            LogLevel::Wait,
            label,
            format!("  - [Wait] {} (0/{} pages) at {} DPI...", label, page_count, dpi),
        );

        let workers = max_workers.clamp(1, 8).min(page_count);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .build()
            .map_err(|e| format!("Thread pool error: {}", e))?;

        let page_results: Vec<Result<PathBuf, String>> = pool.install(|| {
            (1..=page_count)
                .into_par_iter()
                .map(|page_num| {
                    if self.is_cancelled() {
                        return Err("Cancelled".to_string());
                    }
                    let page_dst = tmp_dir.join(format!("page_{:05}.pdf", page_num));
                    self.run_gs_single(&safe_src, &page_dst, dpi, qual, target_cs, Some(page_num))?;

                    let f_done = file_done.fetch_add(1, Ordering::Relaxed) + 1;
                    self.log_replace(
                        LogLevel::Wait,
                        label,
                        format!(
                            "  - [Wait] {} ({}/{} pages) at {} DPI...",
                            label, f_done, page_count, dpi
                        ),
                    );
                    self.set_status(
                        src,
                        FileStatus::Processing(format!("{}/{} ({} DPI)", f_done, page_count, dpi)),
                        None,
                    );
                    if count_towards_global {
                        let g_done = completed_pages.fetch_add(1, Ordering::Relaxed) + 1;
                        let _ = self.tx.send(EngineEvent::Progress {
                            completed_pages: g_done,
                            total_pages,
                        });
                    }
                    Ok(page_dst)
                })
                .collect()
        });

        let mut page_paths = Vec::with_capacity(page_count);
        for res in page_results {
            match res {
                Ok(p) => page_paths.push(p),
                Err(e) => {
                    let _ = fs::remove_dir_all(&tmp_dir);
                    self.delete_log_key(label);
                    return Err(e);
                }
            }
        }

        if self.is_cancelled() {
            let _ = fs::remove_dir_all(&tmp_dir);
            self.delete_log_key(label);
            return Err("Cancelled".to_string());
        }

        self.log(
            LogLevel::Wait,
            format!("  - [Wait] Merging {} pages back together...", page_paths.len()),
        );
        let merged_tmp = tmp_dir.join("merged.pdf");
        let merge_res = self.merge_pdfs_gs(&page_paths, &merged_tmp);
        if let Err(e) = merge_res {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(e);
        }

        fs::copy(&merged_tmp, dst).map_err(|e| format!("Failed to write output PDF: {}", e))?;
        let _ = fs::remove_dir_all(&tmp_dir);
        Ok(())
    }

    fn merge_pdfs_gs(&self, inputs: &[PathBuf], output: &Path) -> Result<(), String> {
        let mut cmd = gs_command(&self.gs_exe);
        cmd.args([
            "-dSAFER",
            "-dBATCH",
            "-dNOPAUSE",
            "-q",
            "-sDEVICE=pdfwrite",
            "-dColorConversionStrategy=/LeaveColorUnchanged",
            "-dPassThroughJPEGImages=true",
            "-dAutoRotatePages=/None",
            &format!("-sOutputFile={}", to_gs_path(output)),
        ]);
        for p in inputs {
            cmd.arg(to_gs_path(p));
        }

        self.run_command_cancellable(cmd, "PDF Merge")
    }

    fn run_gs_single(
        &self,
        src: &Path,
        dst: &Path,
        dpi: u32,
        qual: u32,
        target_cs: &str,
        page_num: Option<usize>,
    ) -> Result<(), String> {
        let temp_dir = std::env::temp_dir();
        let id = Uuid::new_v4().simple().to_string();
        let safe_src = temp_dir.join(format!("pdf2img_rs_{}_in.pdf", id));
        let safe_dst = temp_dir.join(format!("pdf2img_rs_{}_out.pdf", id));

        let res = (|| {
            fs::copy(src, &safe_src).map_err(|e| format!("Temp copy failed: {}", e))?;

            let cs_upper = target_cs.to_uppercase();
            let (device, process_model, is_cmyk) = match cs_upper.as_str() {
                "CMYK" => ("pdfimage32", "DeviceCMYK", true),
                "GRAY" | "GRAYSCALE" => ("pdfimage8", "DeviceGray", false),
                _ => ("pdfimage24", "DeviceRGB", false),
            };

            let mut cmd = gs_command(&self.gs_exe);
            cmd.args([
                "-dSAFER",
                "-dBATCH",
                "-dNOPAUSE",
                "-q",
                &format!("-sDEVICE={}", device),
                &format!("-sProcessColorModel={}", process_model),
                &format!("-r{}", dpi),
                &format!("-dJPEGQ={}", qual),
                "-dDownScaleFactor=1",
                "-dRenderIntent=1",
                "-dOverprint=/simulate",
                "-dTextAlphaBits=4",
                "-dGraphicsAlphaBits=4",
            ]);

            if is_cmyk {
                // Preserve CMYK K-only blacks and raw CMYK channels without re-profiling
                cmd.args(["-dKPreserve=2", "-dOverrideICC=true"]);
            }

            if let Some(p) = page_num {
                cmd.arg(format!("-dFirstPage={}", p));
                cmd.arg(format!("-dLastPage={}", p));
            }

            cmd.arg(format!("-sOutputFile={}", to_gs_path(&safe_dst)));
            cmd.arg(to_gs_path(&safe_src));

            self.run_command_cancellable(cmd, "Ghostscript Render")?;

            fs::copy(&safe_dst, dst).map_err(|e| format!("Failed saving output: {}", e))?;
            Ok(())
        })();

        let _ = fs::remove_file(&safe_src);
        let _ = fs::remove_file(&safe_dst);
        res
    }

    fn run_command_cancellable(&self, mut cmd: Command, step_name: &str) -> Result<(), String> {
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("{} failed to launch: {}", step_name, e))?;

        loop {
            if self.is_cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Cancelled".to_string());
            }

            match child.try_wait() {
                Ok(Some(status)) => {
                    let output = child.wait_with_output().ok();
                    if status.success() {
                        return Ok(());
                    }
                    let stderr = output
                        .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
                        .unwrap_or_default();
                    return Err(format!("{} failed ({}): {}", step_name, status, stderr));
                }
                Ok(None) => thread::sleep(Duration::from_millis(60)),
                Err(e) => return Err(format!("{} wait error: {}", step_name, e)),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn auto_compress(
        &self,
        src: &Path,
        dst: &Path,
        meta: &PdfMeta,
        src_size: u64,
        target_cs: &str,
        max_workers: usize,
        completed_pages: &Arc<AtomicUsize>,
        total_pages: usize,
    ) -> Result<PathBuf, String> {
        let page_count = meta.page_count.max(1);
        let steps = build_auto_steps();
        let max_steps = steps.len();

        self.log(
            LogLevel::Auto,
            format!("  - [Auto] Finetuning quality under 18.0MB (for ~15-19MB target)... ({})", target_cs),
        );

        let tmp_dir = std::env::temp_dir().join(format!("pdf2img_rs_auto_{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&tmp_dir).map_err(|e| format!("Temp dir error: {}", e))?;
        let best_pdf = tmp_dir.join("best.pdf");

        // Massive document fast-track (>= 80 pages)
        if page_count >= 80 {
            let is_huge_vector = meta.raster_ratio < 0.5 && src_size > 15 * 1024 * 1024;
            let is_huge_raster = meta.raster_ratio >= 0.5 && src_size > 100 * 1024 * 1024;
            if is_huge_vector || is_huge_raster {
                let doc_type = if meta.raster_ratio >= 0.5 {
                    "Image-based"
                } else {
                    "Vector-based"
                };
                self.log(
                    LogLevel::Info,
                    format!(
                        "  - [INFO] Huge {} document ({} pages). Bypassing search, using 72 DPI.",
                        doc_type, page_count
                    ),
                );
                let res = self.render_multipage_parallel(
                    src,
                    &best_pdf,
                    page_count,
                    72,
                    100,
                    target_cs,
                    max_workers,
                    "Compressing multipage PDF",
                    completed_pages,
                    total_pages,
                    true,
                );
                if let Err(e) = res {
                    let _ = fs::remove_dir_all(&tmp_dir);
                    return Err(e);
                }
                fs::copy(&best_pdf, dst).map_err(|e| format!("Save failed: {}", e))?;
                let _ = fs::remove_dir_all(&tmp_dir);
                return Ok(dst.to_path_buf());
            }
        }

        // Sample up to 3 representative pages: first, middle, last
        let mut sample_set: HashSet<usize> = HashSet::new();
        sample_set.insert(1);
        if page_count == 2 {
            sample_set.insert(2);
        } else if page_count >= 3 {
            sample_set.insert((page_count / 2).max(1));
            sample_set.insert(page_count);
        }
        let mut sample_pages: Vec<usize> = sample_set.into_iter().collect();
        sample_pages.sort_unstable();

        let sample_label = sample_pages
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join(",");

        let sample_tmp = tmp_dir.join("sample_out.pdf");

        // Binary search via page sampling + extrapolation
        let mut lo: isize = 0;
        let mut hi: isize = max_steps as isize - 1;
        let mut best_idx: Option<usize> = None;

        while lo <= hi {
            if self.is_cancelled() {
                let _ = fs::remove_dir_all(&tmp_dir);
                return Err("Cancelled".to_string());
            }

            let mid = ((lo + hi) / 2) as usize;
            let dpi = steps[mid];
            self.log(
                LogLevel::Auto,
                format!(
                    "  - Estimating Step {}/{}: {} DPI (Sampling pages: {})...",
                    mid + 1,
                    max_steps,
                    dpi,
                    sample_label
                ),
            );
            self.set_status(
                src,
                FileStatus::Processing(format!("Est. {} DPI...", dpi)),
                None,
            );

            // Render sampled pages individually and sum their sizes
            let mut total_sample_size: u64 = 0;
            for &p in &sample_pages {
                if let Err(e) = self.run_gs_single(src, &sample_tmp, dpi, 100, target_cs, Some(p)) {
                    let _ = fs::remove_dir_all(&tmp_dir);
                    return Err(e);
                }
                let sz = fs::metadata(&sample_tmp).map(|m| m.len()).unwrap_or(0);
                total_sample_size += sz;
            }

            let avg_page = total_sample_size / sample_pages.len() as u64;
            let extrapolated = avg_page * page_count as u64;

            if extrapolated <= TARGET_EST_MAX_BYTES {
                self.log(
                    LogLevel::Info,
                    format!("    [Est. Result] ~{} (Acceptable)", format_bytes(extrapolated)),
                );
                best_idx = Some(mid);
                lo = mid as isize + 1;
            } else {
                self.log(
                    LogLevel::Muted,
                    format!("    [Est. Result] ~{} (Too Large) Trying lower...", format_bytes(extrapolated)),
                );
                hi = mid as isize - 1;
            }
        }

        // Final full render with verification loop
        let mut has_stepped_down = false;
        let mut has_stepped_up = false;

        while let Some(idx) = best_idx {
            let dpi = steps[idx];
            self.log(
                LogLevel::Wait,
                format!("  - [Wait] Target parameter found. Full render at {} DPI...", dpi),
            );

            let res = if page_count <= 1 {
                self.run_gs_single(src, &best_pdf, dpi, 100, target_cs, None)
            } else {
                self.render_multipage_parallel(
                    src,
                    &best_pdf,
                    page_count,
                    dpi,
                    100,
                    target_cs,
                    max_workers,
                    "Compressing multipage PDF",
                    completed_pages,
                    total_pages,
                    false,
                )
            };

            if let Err(e) = res {
                let _ = fs::remove_dir_all(&tmp_dir);
                return Err(e);
            }

            let filesize = fs::metadata(&best_pdf).map(|m| m.len()).unwrap_or(0);
            if filesize > FINAL_MAX_BYTES {
                if idx > 0 {
                    self.log(
                        LogLevel::Warning,
                        format!(
                            "  - [WARNING] Final result {} exceeds 19 MB. Stepping down...",
                            format_bytes(filesize)
                        ),
                    );
                    best_idx = Some(idx - 1);
                    has_stepped_down = true;
                    continue;
                } else {
                    self.log(
                        LogLevel::Warning,
                        "  - [WARNING] Final result still too large at lowest step (72 DPI).",
                    );
                    break;
                }
            } else if filesize < HEADROOM_BYTES
                && idx + 1 < max_steps
                && !has_stepped_down
                && !has_stepped_up
            {
                self.log(
                    LogLevel::Info,
                    format!(
                        "  - [INFO] Final result {} has headroom. Stepping up resolution...",
                        format_bytes(filesize)
                    ),
                );
                best_idx = Some(idx + 1);
                has_stepped_up = true;
                continue;
            } else {
                self.log(
                    LogLevel::Info,
                    format!("    [Final Result] {} at {} DPI", format_bytes(filesize), dpi),
                );
                break;
            }
        }

        // Aggressive fallback if binary search couldn't find any acceptable step
        if best_idx.is_none() {
            self.log(
                LogLevel::Warning,
                "  - [WARNING] Could not estimate below 18MB. Running 72 DPI fallback...",
            );
            let res = if page_count <= 1 {
                self.run_gs_single(src, &best_pdf, 72, 100, target_cs, None)
            } else {
                self.render_multipage_parallel(
                    src,
                    &best_pdf,
                    page_count,
                    72,
                    100,
                    target_cs,
                    max_workers,
                    "Compressing fallback PDF",
                    completed_pages,
                    total_pages,
                    false,
                )
            };
            if let Err(e) = res {
                let _ = fs::remove_dir_all(&tmp_dir);
                return Err(e);
            }
            let sz = fs::metadata(&best_pdf).map(|m| m.len()).unwrap_or(0);
            if sz > HARD_FALLBACK_MAX_BYTES {
                self.log(
                    LogLevel::Warning,
                    format!("  - [WARNING] Saved at minimum 72 DPI ({} - OVER 20MB LIMIT).", format_bytes(sz)),
                );
            }
        }

        fs::copy(&best_pdf, dst).map_err(|e| format!("Failed saving output: {}", e))?;
        let _ = fs::remove_dir_all(&tmp_dir);

        let done = completed_pages.fetch_add(page_count, Ordering::Relaxed) + page_count;
        let _ = self.tx.send(EngineEvent::Progress {
            completed_pages: done.min(total_pages),
            total_pages,
        });

        Ok(dst.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_profile_fixed_dpi_print_pro_max_is_1200() {
        assert_eq!(Profile::Small150.fixed_dpi(), Some(150));
        assert_eq!(Profile::Preview200.fixed_dpi(), Some(200));
        assert_eq!(Profile::Print300.fixed_dpi(), Some(300));
        assert_eq!(Profile::PrintPro600.fixed_dpi(), Some(600));
        // Previously bugged in Python version (returned 600 DPI instead of 1200 DPI)
        assert_eq!(Profile::PrintProMax1200.fixed_dpi(), Some(1200));
        assert_eq!(Profile::ForScreen144.fixed_dpi(), Some(144));
        assert_eq!(Profile::ForMailAuto20MB.fixed_dpi(), None);
    }

    #[test]
    fn test_build_auto_steps() {
        let steps = build_auto_steps();
        assert_eq!(steps.first().copied(), Some(72));
        assert_eq!(steps.last().copied(), Some(1200));
        assert!(steps.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn test_format_bytes() {
        assert_eq!(format_bytes(500), "500 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
    }

    #[test]
    fn test_target_colorspace_name() {
        assert_eq!(
            target_colorspace_name(NativeColorSpace::Cmyk, ColorMode::Original),
            "CMYK"
        );
        assert_eq!(
            target_colorspace_name(NativeColorSpace::Rgb, ColorMode::Original),
            "RGB"
        );
        assert_eq!(
            target_colorspace_name(NativeColorSpace::Rgb, ColorMode::Grayscale),
            "GRAY"
        );
    }
}
