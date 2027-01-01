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

pub fn valid_font(name: &str) -> bool {
    name.chars().count() <= 100
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | '{' | '}' | '"'))
}

struct Block<'a> {
    text: String,
    font: &'a str,
    size: u32,
    bgr: String,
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
    if !original.trim().is_empty() && s.subtitle_order != "translation_only" {
        blocks.push(Block {
            text: clean(original),
            font: &s.subtitle_original_font,
            size: s
                .subtitle_original_size
                .unwrap_or(s.subtitle_size)
                .clamp(1, 72),
            bgr: color(&s.subtitle_original_color),
        });
    }
    if !translation.trim().is_empty() {
        blocks.push(Block {
            text: clean(translation),
            font: &s.subtitle_font,
            size: s.subtitle_size.clamp(1, 72),
            bgr: color(&s.subtitle_color),
        });
    }
    let Some(largest) = blocks.iter().map(|b| b.size).max() else {
        return String::new();
    };
    if s.subtitle_order == "above" {
        blocks.reverse();
    }
    // Wrap each language at its own size. Scale both proportionally only
    // when the combined block would overflow the canvas.
    let layout = |max_size: u32| {
        blocks
            .iter()
            .map(|b| {
                let size = ((b.size * max_size + largest / 2) / largest).max(1);
                (size, wrap(&b.text, (w - 2 * pad) * 100 / size))
            })
            .collect::<Vec<_>>()
    };
    let text_height = |lines: &[(u32, Vec<String>)]| {
        (lines
            .iter()
            .map(|(size, rows)| rows.len() as u32 * size)
            .sum::<u32>()
            * 11)
            .div_ceil(10)
    };
    let (mut lo, mut hi) = (1, largest.min(w - 2 * pad));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if text_height(&layout(mid)) <= HEIGHT - 2 * pad {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let lines = layout(lo);
    let half = text_height(&lines).div_ceil(2);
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
        .map(|(b, (size, lines))| {
            // An empty \fn restores the default after a custom first line.
            let font = if valid_font(b.font) {
                b.font.trim()
            } else {
                ""
            };
            format!(
                r"{{\fn{font}\fs{size}\1c&H{}&}}{}",
                b.bgr,
                lines.join(r"\N")
            )
        })
        .collect::<Vec<_>>()
        .join(r"\N");
    format!(
        r"{{\an{anchor}\pos({px},{py})\q2\clip({x},0,{},{HEIGHT})}}{content}",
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
                a.starts_with(r"{\an5\pos(640,432)\q2\clip(256,0,1024,720)}"),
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
            a.starts_with(r"{\an5\pos(640,610)\q2\clip(320,0,960,720)}"),
            "{a}"
        );
        assert!(a.contains(r"｛＼an7｝$\N"));
        assert_eq!(
            wrap("Hello there\n你好世界", 300),
            ["Hello", "there", "你好世", "界"]
        );
        s.subtitle_order = "translation_only".into();
        assert!(!render(1280, "Hello", "你好", &s).contains("Hello"));
        assert!(render(1280, "Hello", "", &s).is_empty());
        assert!(render(1280, "Hello", "  ", &s).is_empty());
    }

    #[test]
    fn independent_styles_follow_their_language_in_either_order() {
        let mut s = Settings {
            subtitle_width: 100,
            subtitle_original_font: "Arial".into(),
            subtitle_font: "Microsoft YaHei".into(),
            subtitle_original_color: "#123456".into(),
            subtitle_color: "#abcdef".into(),
            subtitle_size: 40,
            ..Default::default()
        };
        let legacy = render(1280, "One", "一", &s);
        assert_eq!(legacy.matches(r"\fs40").count(), 2);
        s.subtitle_original_size = Some(20);
        let original = r"{\fnArial\fs20\1c&H563412&}One";
        let translated = r"{\fnMicrosoft YaHei\fs40\1c&Hefcdab&}一";
        assert!(render(1280, "One", "一", &s).ends_with(&format!(r"{original}\N{translated}")));
        s.subtitle_order = "above".into();
        assert!(render(1280, "One", "一", &s).ends_with(&format!(r"{translated}\N{original}")));
        s.subtitle_font = r"Arial}\pos(0,0){".into();
        assert!(!valid_font(&s.subtitle_font));
        assert!(!render(1280, "One", "一", &s).contains(r"\pos(0,0)"));
    }
}
