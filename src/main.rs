#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod engine;
mod models;
mod settings;
mod thai;

use std::path::PathBuf;

use app::Pdf2ImgApp;
use eframe::egui;

fn load_window_icon() -> Option<egui::IconData> {
    let mut candidates = vec![PathBuf::from("icon/pdf.ico")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("icon").join("pdf.ico"));
        }
    }

    for path in candidates {
        if path.exists() {
            if let Ok(img) = image::open(&path) {
                let rgba = img.to_rgba8();
                let (width, height) = rgba.dimensions();
                return Some(egui::IconData {
                    rgba: rgba.into_raw(),
                    width,
                    height,
                });
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
#[link(name = "shell32")]
extern "system" {
    fn SetCurrentProcessExplicitAppUserModelID(app_id: *const u16) -> i32;
}

fn set_windows_app_id() {
    #[cfg(target_os = "windows")]
    {
        let wide: Vec<u16> = "PDF2Img.Beta.App\0".encode_utf16().collect();
        unsafe {
            SetCurrentProcessExplicitAppUserModelID(wide.as_ptr());
        }
    }
}

fn main() -> eframe::Result<()> {
    set_windows_app_id();
    let saved = settings::load_settings();
    let w = saved.window_width.max(740.0);
    let h = saved.window_height.max(560.0);

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("PDF2Img-Beta")
        .with_decorations(false)
        .with_resizable(true)
        .with_inner_size([w, h])
        .with_min_inner_size([740.0, 560.0])
        .with_drag_and_drop(true);

    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "PDF2Img-Beta",
        options,
        Box::new(|cc| Ok(Box::new(Pdf2ImgApp::new(cc)))),
    )
}
