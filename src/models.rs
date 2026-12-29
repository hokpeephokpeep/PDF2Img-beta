use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Profile {
    Small150,
    Preview200,
    Print300,
    PrintPro600,
    PrintProMax1200,
    ForMailAuto20MB,
    ForScreen144,
}

impl Profile {
    pub const RESOLUTION_GROUP: [Profile; 5] = [
        Profile::Small150,
        Profile::Preview200,
        Profile::Print300,
        Profile::PrintPro600,
        Profile::PrintProMax1200,
    ];

    pub const PURPOSE_GROUP: [Profile; 2] = [
        Profile::ForMailAuto20MB,
        Profile::ForScreen144,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Profile::Small150 => "Small (150 DPI)",
            Profile::Preview200 => "Preview (200 DPI)",
            Profile::Print300 => "Print (300 DPI)",
            Profile::PrintPro600 => "Print Pro (600 DPI)",
            Profile::PrintProMax1200 => "Print Pro Max (1200 DPI)",
            Profile::ForMailAuto20MB => "For Mail (Under 20MB)",
            Profile::ForScreen144 => "For Screen (144 DPI)",
        }
    }

    pub fn suffix(self) -> &'static str {
        match self {
            Profile::Small150 => "150dpi",
            Profile::Preview200 => "200dpi",
            Profile::Print300 => "300dpi",
            Profile::PrintPro600 => "600dpi",
            Profile::PrintProMax1200 => "1200dpi",
            Profile::ForMailAuto20MB => "mail",
            Profile::ForScreen144 => "144dpi",
        }
    }

    pub fn fixed_dpi(self) -> Option<u32> {
        match self {
            Profile::Small150 => Some(150),
            Profile::Preview200 => Some(200),
            Profile::Print300 => Some(300),
            Profile::PrintPro600 => Some(600),
            Profile::PrintProMax1200 => Some(1200),
            Profile::ForScreen144 => Some(144),
            Profile::ForMailAuto20MB => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorMode {
    Original,
    Rgb,
    Cmyk,
    Grayscale,
}

impl ColorMode {
    pub const ALL: [ColorMode; 4] = [
        ColorMode::Original,
        ColorMode::Rgb,
        ColorMode::Cmyk,
        ColorMode::Grayscale,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ColorMode::Original => "Original Color",
            ColorMode::Rgb => "RGB",
            ColorMode::Cmyk => "CMYK",
            ColorMode::Grayscale => "Grayscale",
        }
    }

    pub fn suffix(self) -> &'static str {
        match self {
            ColorMode::Original => "",
            ColorMode::Rgb => "_rgb",
            ColorMode::Cmyk => "_cmyk",
            ColorMode::Grayscale => "_gray",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Success,
    Warning,
    Error,
    Wait,
    Auto,
    Muted,
}

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub text: String,
    pub level: LogLevel,
    pub replace_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileStatus {
    Ready,
    Processing(String),
    Done(String),
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct QueueItem {
    pub path: PathBuf,
    pub name: String,
    pub size_bytes: u64,
    pub page_count: usize,
    pub status: FileStatus,
    pub thumb_rgba: Option<(usize, usize, Vec<u8>)>,
    pub output_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverwriteChoice {
    Overwrite,
    SaveAsNew,
    Cancel,
}

#[derive(Debug, Clone, Copy)]
pub struct OverwriteResponse {
    pub choice: OverwriteChoice,
    pub apply_to_all: bool,
}

pub enum EngineEvent {
    Log(LogEntry),
    DeleteLogKey(String),
    FileStatus {
        path: PathBuf,
        status: FileStatus,
        output_path: Option<PathBuf>,
    },
    Progress {
        completed_pages: usize,
        total_pages: usize,
    },
    AskOverwrite {
        dst_path: PathBuf,
        reply: crossbeam_channel::Sender<OverwriteResponse>,
    },
    ThumbnailReady {
        path: PathBuf,
        width: usize,
        height: usize,
        rgba: Vec<u8>,
        page_count: usize,
    },
    BatchFinished {
        succeeded: usize,
        failed: usize,
        cancelled: bool,
    },
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}
