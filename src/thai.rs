use std::sync::Arc;

use eframe::egui::text::{FontData, FontDefinitions, FontFamily, LayoutJob};
use eframe::egui::{self, Color32, FontId, FontTweak, Galley, TextFormat};

pub const THAI_HIGH_FAMILY: &str = "thai_high";
pub const THAI_HIGH_MONO_FAMILY: &str = "thai_high_mono";

/// Registers Windows Thai font (`tahoma.ttf` -> `leelawad.ttf` -> `LeelaUI.ttf`)
/// plus lifted `thai_high` variants for 2-level stacked tone marks (Illustrator-style).
pub fn register_thai_fonts(fonts: &mut FontDefinitions, bytes: Vec<u8>) {
    let base = Arc::new(FontData::from_owned(bytes.clone()));
    fonts.font_data.insert("thai_ui".to_owned(), base);

    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .push("thai_ui".to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .push("thai_ui".to_owned());

    // Lifted font variant for 2nd-level Thai tone marks above upper vowels
    let mut high_data = FontData::from_owned(bytes);
    high_data.tweak = FontTweak {
        y_offset_factor: -0.22,
        ..Default::default()
    };
    fonts
        .font_data
        .insert("thai_ui_high".to_owned(), Arc::new(high_data));

    fonts.families.insert(
        FontFamily::Name(THAI_HIGH_FAMILY.into()),
        vec!["thai_ui_high".to_owned()],
    );
    fonts.families.insert(
        FontFamily::Name(THAI_HIGH_MONO_FAMILY.into()),
        vec!["thai_ui_high".to_owned()],
    );
}

fn is_upper_vowel(c: char) -> bool {
    matches!(
        c,
        '\u{0E31}' // ั
        | '\u{0E34}' // ิ
        | '\u{0E35}' // ี
        | '\u{0E36}' // ึ
        | '\u{0E37}' // ื
        | '\u{0E47}' // ็
    )
}

fn is_tone_or_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0E48}' // ่
        | '\u{0E49}' // ้
        | '\u{0E4A}' // ๊
        | '\u{0E4B}' // ๋
        | '\u{0E4C}' // ์
    )
}

/// Splits text into runs where 2nd-level Thai tone marks (following an upper vowel)
/// use the lifted `thai_high` font family so they never sink into `ิ ี ึ ื ั ็`.
pub fn shape_thai_runs(text: &str) -> Vec<(&str, bool)> {
    let mut runs = Vec::new();
    let mut start = 0usize;
    let mut prev_was_upper_vowel = false;

    for (idx, ch) in text.char_indices() {
        let lift = prev_was_upper_vowel && is_tone_or_mark(ch);
        if lift {
            if idx > start {
                runs.push((&text[start..idx], false));
            }
            let end = idx + ch.len_utf8();
            runs.push((&text[idx..end], true));
            start = end;
            prev_was_upper_vowel = false;
        } else {
            prev_was_upper_vowel = is_upper_vowel(ch);
        }
    }

    if start < text.len() {
        runs.push((&text[start..], false));
    }

    runs
}

pub fn thai_job(text: &str, size: f32, color: Color32, mono: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    let base_family = if mono {
        FontFamily::Monospace
    } else {
        FontFamily::Proportional
    };
    let high_family = FontFamily::Name(
        if mono {
            THAI_HIGH_MONO_FAMILY
        } else {
            THAI_HIGH_FAMILY
        }
        .into(),
    );

    for (slice, is_high) in shape_thai_runs(text) {
        job.append(
            slice,
            0.0,
            TextFormat {
                font_id: FontId::new(
                    size,
                    if is_high {
                        high_family.clone()
                    } else {
                        base_family.clone()
                    },
                ),
                color,
                ..Default::default()
            },
        );
    }
    job
}

pub fn thai_galley(
    ui: &egui::Ui,
    text: &str,
    size: f32,
    color: Color32,
    mono: bool,
) -> Arc<Galley> {
    let job = thai_job(text, size, color, mono);
    ui.fonts(|f| f.layout_job(job))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shape_thai_runs_lifts_stacked_tones() {
        // "เพิ่ม" = เ พ ิ ่ ม -> ิ (upper) + ่ (lifted)
        let runs = shape_thai_runs("เพิ่ม");
        assert_eq!(runs, vec![("เพิ", false), ("่", true), ("ม", false)]);

        // "ที่นี่" = ท ี ่ น ี ่ -> both ่ lifted
        let runs2 = shape_thai_runs("ที่นี่");
        assert_eq!(
            runs2,
            vec![("ที", false), ("่", true), ("นี", false), ("่", true)]
        );

        // "ไฟล์" = ไ ฟ ล ์ -> no upper vowel before ์, not lifted
        let runs3 = shape_thai_runs("ไฟล์");
        assert_eq!(runs3, vec![("ไฟล์", false)]);
    }
}
