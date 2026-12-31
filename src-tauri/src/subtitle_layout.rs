//! Give libass a 720-unit canvas matching the current playback surface.
//! Keep all positioning, wrapping, and clipping in that same coordinate space.
use crate::features::Settings;

pub const HEIGHT: u32 = 720;
pub fn canvas_width(aspect: f64) -> u32 {
    if aspect.is_finite() && aspect > 0.0 {
        (aspect * HEIGHT as f64).round().clamp(1., 65535.) as u32
    } else {
        1280
    }
}

// Height is a line, not the size of a box. The bilingual block is centred
// on this line; only move it when it would otherwise cross a safe edge.
fn line_y(s: &Settings) -> u32 {
    let offset = (HEIGHT * s.subtitle_height.clamp(1, 100) + 50) / 100;
    match s.subtitle_position.as_str() {
        "top" => offset,
        "center" => HEIGHT / 2,
        _ => HEIGHT - offset,
    }
}

// Estimate an advance in hundredths of an em. Break Latin words at spaces
// where possible and allow CJK or an unusually long word to wrap mid-run.
fn advance(c: char) -> u32 {
    match c {
        ' ' | 'i' | 'l' | 'I' | '.' | ',' | ':' | ';' | '!' => 34,
        'w' | 'm' | 'W' | 'M' => 96,
        'A'..='Z' => 75,
        ' '..='~' => 60,
        _ => 100,
    }
}
fn wrap(text: &str, limit: u32) -> Vec<String> {
    let mut lines = vec![];
    for paragraph in text.lines() {
        let mut line = String::new();
        let mut width = 0;
        for word in paragraph.split_whitespace() {
            if width > 0 {
                if width + advance(' ') + word.chars().map(advance).sum::<u32>() > limit {
                    lines.push(std::mem::take(&mut line));
                    width = 0;
                } else {
                    line.push(' ');
                    width += advance(' ');
                }
            }
            for c in word.chars() {
                if width > 0 && width + advance(c) > limit {
                    lines.push(std::mem::take(&mut line));
                    width = 0;
                }
                width += advance(c);
                line.push(c);
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines
}
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(600)
        .collect::<String>()
        .replace('\\', "＼")
        .replace('{', "｛")
        .replace('}', "｝")
}
fn color(hex: &str) -> String {
    let h = hex.trim_start_matches('#');
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return "FFFFFF".into();
    }
    format!("{}{}{}", &h[4..6], &h[2..4], &h[0..2])
}

pub fn render(canvas: u32, original: &str, translation: &str, s: &Settings) -> String {
    let w = (canvas * s.subtitle_width.clamp(1, 100) / 100).max(1);
    let x = match s.subtitle_align.as_str() {
        "left" => 0,
        "right" => canvas - w,
        _ => (canvas - w) / 2,
    };
    let pad = 3.min(w / 5);
    let mut blocks = Vec::new();
    if !original.is_empty() && (translation.is_empty() || s.subtitle_order != "translation_only") {
        blocks.push((clean(original), color(&s.subtitle_original_color)));
    }
    if !translation.is_empty() {
        blocks.push((clean(translation), color(&s.subtitle_color)));
    }
    if s.subtitle_order == "above" {
        blocks.reverse();
    }
    // Fit both languages together, giving the requested font priority over
    // excess edge padding. The final clip is a guard for unusual fallback fonts.
    let layout = |size: u32| {
        let limit = (w - 2 * pad) * 100 / size;
        blocks
            .iter()
            .map(|(t, _)| wrap(t, limit))
            .collect::<Vec<_>>()
    };
    let text_height = |size: u32, lines: &[Vec<String>]| {
        (lines.iter().map(Vec::len).sum::<usize>() as u32 * size * 11).div_ceil(10)
    };
    let (mut lo, mut hi) = (1, s.subtitle_size.clamp(1, 72).min(w - 2 * pad));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if text_height(mid, &layout(mid)) <= HEIGHT - 2 * pad {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let size = lo;
    let lines = layout(size);
    let half = text_height(size, &lines).div_ceil(2);
    let edge = (half + s.subtitle_margin.max(pad)).min(HEIGHT / 2);
    let py = line_y(s).clamp(edge, HEIGHT - edge);
    let (anchor, px) = match s.subtitle_align.as_str() {
        "left" => (4, x + pad),
        "right" => (6, x + w - pad),
        _ => (5, x + w / 2),
    };
    let content = blocks
        .iter()
        .zip(lines)
        .map(|((_, bgr), lines)| format!(r"{{\1c&H{bgr}&}}{}", lines.join(r"\N")))
        .collect::<Vec<_>>()
        .join(r"\N");
    format!(
        r"{{\an{anchor}\pos({px},{py})\q2\fs{size}\clip({x},0,{},{HEIGHT})}}{content}",
        x + w
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn percentages_anchor_the_block_not_its_height() {
        let mut s = Settings {
            subtitle_height: 40,
            subtitle_width: 60,
            subtitle_size: 32,
            ..Default::default()
        };
        for (original, translation) in [("One", ""), ("First\nSecond", "双语字幕")] {
            let a = render(canvas_width(16. / 9.), original, translation, &s);
            assert!(
                a.starts_with(r"{\an5\pos(640,432)\q2\fs32\clip(256,0,1024,720)}"),
                "{a}"
            );
        }
        s.subtitle_position = "top".into();
        s.subtitle_align = "right".into();
        assert!(render(canvas_width(4. / 3.), "Test", "", &s).contains(r"\an6\pos(957,288)"));
        s.subtitle_position = "center".into();
        s.subtitle_align = "left".into();
        assert!(render(canvas_width(0.5), "Test", "", &s).contains(r"\an4\pos(3,360)"));
    }
    #[test]
    fn wraps_and_fits_both_languages_without_injecting_ass() {
        let mut s = Settings {
            subtitle_height: 1,
            subtitle_width: 50,
            subtitle_size: 72,
            subtitle_margin: 30,
            ..Default::default()
        };
        let a = render(1280, r"{\an7}$", "原文", &s);
        assert!(
            a.starts_with(r"{\an5\pos(640,610)\q2\fs72\clip(320,0,960,720)}"),
            "{a}"
        );
        assert!(a.contains(r"｛＼an7｝$\N"));
        assert_eq!(
            wrap("Hello there\n你好世界", 300),
            ["Hello", "there", "你好世", "界"]
        );
        s.subtitle_order = "translation_only".into();
        assert!(!render(1280, "Hello", "你好", &s).contains("Hello"));
        assert!(render(1280, "Hello", "", &s).contains("Hello"));
    }
}
