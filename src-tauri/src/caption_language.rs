//! Decide before starting a recognizer. A missing/ambiguous hint is not a match.
use crate::features::Settings;
use vvu3_core::translation::Target;

fn tag(raw: &str) -> &str {
    match raw.split(['-', '_']).next().unwrap_or("").trim() {
        "und" | "mul" | "zxx" | "auto" | "unknown" => "",
        "chi" | "zho" | "cmn" | "yue" | "chinese" => "zh",
        "eng" | "english" => "en",
        "jpn" | "japanese" => "ja",
        "kor" | "korean" => "ko",
        "fre" | "fra" | "french" => "fr",
        "deu" | "ger" | "german" => "de",
        "spa" | "spanish" => "es",
        other => other,
    }
}

fn channel_hint(name: &str) -> Option<&'static str> {
    let name = name.to_lowercase();
    if ["双语", "雙語", "bilingual"]
        .iter()
        .any(|label| name.contains(label))
    {
        return None;
    }
    let words: Vec<_> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let mut hint = None;
    for (lang, labels, codes) in [
        (
            "zh",
            &["中文", "国语", "國語", "普通话", "粤语", "粵語"][..],
            &["zh", "zho", "chi", "chinese", "mandarin", "cantonese"][..],
        ),
        ("en", &["英文", "英语", "英語"], &["en", "eng", "english"]),
        ("ja", &["日语", "日語", "日文"], &["ja", "jpn", "japanese"]),
        ("ko", &["韩语", "韓語", "韩文"], &["ko", "kor", "korean"]),
        (
            "de",
            &["德语", "德語", "德文"],
            &["de", "deu", "german", "deutsch"],
        ),
        (
            "fr",
            &["法语", "法語", "法文", "français"],
            &["fr", "fra", "french"],
        ),
        (
            "es",
            &["西班牙语", "西班牙語", "西语", "español"],
            &["es", "spa", "spanish"],
        ),
    ] {
        if labels.iter().any(|s| name.contains(s)) || words.iter().any(|w| codes.contains(w)) {
            if hint.is_some() {
                return None;
            }
            hint = Some(lang);
        }
    }
    if hint.is_some() {
        return hint;
    }
    // Explicit language editions above outrank the network's usual language.
    if name.contains("cctv-news")
        || name.contains("nhk world")
        || words
            .iter()
            .any(|w| matches!(*w, "cnn" | "bbc" | "cnbc" | "msnbc" | "cgtn"))
    {
        return Some("en");
    }
    if name.contains("卫视")
        || name.contains("衛視")
        || name.contains("凤凰资讯")
        || name.contains("凤凰中文")
        || name.contains("央视")
        || name.contains("中央电视台")
        || words.iter().any(|w| {
            w.strip_prefix("cctv").is_some_and(|rest| {
                rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_digit())
            })
        })
    {
        return Some("zh");
    }
    if words.contains(&"nhk") {
        return Some("ja");
    }
    None
}

impl Settings {
    pub fn skip_target(&self) -> Option<Target> {
        if self.translate_subtitles && self.skip_target_language {
            Target::fixed(&self.target_language)
        } else {
            None
        }
    }
    pub fn skip_reason(&self, audio: &str, channel: &str) -> Option<&'static str> {
        let target = self.skip_target()?;
        let audio = audio.trim().to_ascii_lowercase();
        let (language, reason) = if !tag(&audio).is_empty() {
            (tag(&audio), "音轨语言")
        } else if let Some(lang) = channel_hint(channel) {
            (lang, "频道名称")
        } else {
            (tag(&self.asr_language), "原声语言设置")
        };
        (Target::fixed(language) == Some(target)).then_some(reason)
    }
    pub fn detected_target(&self, detected: &str) -> bool {
        self.skip_target()
            .is_some_and(|t| Target::fixed(tag(&detected.to_ascii_lowercase())) == Some(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn track_then_station_then_hint_and_never_auto() {
        let mut s = Settings {
            target_language: "zh".into(),
            skip_target_language: true,
            ..Default::default()
        };
        assert_eq!(s.skip_reason("zho-Hans", "BBC News"), Some("音轨语言"));
        assert_eq!(s.skip_reason("eng", "CCTV-1"), None);
        assert_eq!(s.skip_reason("rus", "CCTV-1"), None);
        for name in ["CCTV-1 综合", "CCTV5+", "广东卫视", "BBC 中文", "音乐 [ZH]"] {
            assert_eq!(s.skip_reason("und", name), Some("频道名称"));
        }
        for name in [
            "CCTV-9 English",
            "CCTV-NEWS",
            "电影",
            "中英双语",
            "CCTV-双语",
            "English 中文",
            "本地媒体",
        ] {
            assert_eq!(s.skip_reason("", name), None);
        }
        s.asr_language = "zh".into();
        assert_eq!(s.skip_reason("", "BBC News"), None);
        assert_eq!(s.skip_reason("", "Test"), Some("原声语言设置"));
        s.target_language = "auto".into();
        assert_eq!(s.skip_reason("zh", "CCTV1"), None);
        s.target_language = "en".into();
        assert!(s.detected_target("English"));
        s.skip_target_language = false;
        assert_eq!(s.skip_reason("en", "CNN"), None);
    }
}
