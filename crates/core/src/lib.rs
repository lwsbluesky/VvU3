//! Platform-independent catalog and session rules. No media/AI runtime is loaded here.
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
pub mod guide;
pub mod translation;

pub const MAX_PLAYLIST: usize = 32 * 1024 * 1024;
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Route {
    pub id: String,
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub catchup: String,
    #[serde(default)]
    pub catchup_mode: String,
    #[serde(default)]
    pub catchup_days: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub group: String,
    #[serde(default)]
    pub epg_id: String,
    #[serde(default)]
    pub logo: String,
    #[serde(default)]
    pub favorite: bool,
    pub routes: Vec<Route>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Catalog {
    pub schema: u32,
    pub channels: Vec<Channel>,
    #[serde(default)]
    pub current: Option<String>,
}
pub fn stable_id(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))[..24].to_owned()
}
pub fn valid_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|u| {
        matches!(
            u.scheme(),
            "http" | "https" | "rtsp" | "rtmp" | "udp" | "rtp"
        )
    })
}
pub fn validate_headers(headers: &BTreeMap<String, String>) -> Result<(), String> {
    for (key, value) in headers {
        if key.is_empty()
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            || ["host", "content-length", "transfer-encoding", "connection"]
                .contains(&key.to_ascii_lowercase().as_str())
            || value.contains(['\r', '\n', '\0'])
        {
            return Err("请求头格式不安全".into());
        }
    }
    Ok(())
}
pub fn parse_playlist(body: &str, base: &str, source: &str) -> Result<Vec<Channel>, String> {
    if body.len() > MAX_PLAYLIST {
        return Err("列表超过 32 MiB".into());
    }
    if body.lines().any(|l| {
        [
            "#EXT-X-TARGETDURATION",
            "#EXT-X-STREAM-INF",
            "#EXT-X-MEDIA-SEQUENCE",
        ]
        .iter()
        .any(|p| l.starts_with(p))
    }) {
        if !valid_url(base) {
            return Err("HLS 清单须使用直接播放地址".into());
        }
        return Ok(vec![channel(
            "网络直播",
            "直播",
            "",
            "",
            base,
            source,
            BTreeMap::new(),
        )]);
    }
    let attr = Regex::new(r#"([\w-]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s,]+))"#).unwrap();
    let attributes = |line: &str| {
        attr.captures_iter(line)
            .map(|c| {
                let value = c.get(2).or_else(|| c.get(3)).or_else(|| c.get(4)).unwrap();
                (c[1].to_ascii_lowercase(), value.as_str().trim().to_owned())
            })
            .collect::<BTreeMap<_, _>>()
    };
    let mut attrs = BTreeMap::<String, String>::new();
    let mut group = String::from("默认");
    let mut name = String::new();
    let mut rows = Vec::new();
    let mut defaults = BTreeMap::<String, String>::new();
    for raw in body.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXTM3U") {
            defaults = attributes(line);
            continue;
        }
        if line.to_uppercase().starts_with("#EXTINF:") {
            // A comma inside a quoted attribute does not start the display name.
            let mut pos = 0;
            for m in attr.find_iter(line) {
                if line[pos..m.start()].contains(',') {
                    break;
                }
                pos = m.end();
            }
            let split = line[pos..].find(',').map(|i| pos + i).unwrap_or(line.len());
            attrs = attributes(&line[..split]);
            name = line[split..].trim_start_matches(',').trim().into();
            continue;
        }
        if let Some(value) = line.strip_prefix("#EXTGRP:") {
            attrs.insert("group-title".into(), value.trim().into());
            continue;
        }
        if let Some(value) = line.strip_prefix("#EXTVLCOPT:http-") {
            if let Some((k, v)) = value.split_once('=') {
                attrs.insert(k.replace("referrer", "referer"), v.trim().into());
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let (mut target, opts) = line.split_once('|').unwrap_or((line, ""));
        if !valid_url(target) {
            if let Some((n, u)) = target.split_once(',') {
                if u.trim().eq_ignore_ascii_case("#genre#") {
                    group = n.trim().into();
                    name.clear();
                    attrs.clear();
                    continue;
                }
                name = n.trim().into();
                target = u.trim();
            }
        }
        let address = if valid_url(target) {
            target.to_owned()
        } else {
            url::Url::parse(base)
                .and_then(|u| u.join(target))
                .map(|u| u.to_string())
                .unwrap_or_default()
        };
        if !valid_url(&address) {
            return Err(format!("第 {} 个频道地址无效", rows.len() + 1));
        }
        let mut headers: BTreeMap<String, String> = attrs
            .iter()
            .filter(|(k, _)| ["user-agent", "referer", "cookie", "origin"].contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (k, v) in url::form_urlencoded::parse(opts.as_bytes()) {
            if ["user-agent", "referer", "cookie", "origin"]
                .contains(&k.to_ascii_lowercase().as_str())
            {
                headers.insert(k.to_ascii_lowercase(), v.into());
            }
        }
        validate_headers(&headers)?;
        let mut row = channel(
            if name.is_empty() {
                attrs
                    .get("tvg-name")
                    .map(String::as_str)
                    .unwrap_or("网络直播")
            } else {
                &name
            },
            attrs.get("group-title").unwrap_or(&group),
            attrs.get("tvg-id").map(String::as_str).unwrap_or(""),
            attrs.get("tvg-logo").map(String::as_str).unwrap_or(""),
            &address,
            source,
            headers,
        );
        let setting = |key: &str| {
            attrs
                .get(key)
                .or_else(|| defaults.get(key))
                .cloned()
                .unwrap_or_default()
        };
        // Keep the existing stable channel ID even if only tvg-name is supplied.
        if row.epg_id.is_empty() {
            row.epg_id = attrs.get("tvg-name").cloned().unwrap_or_default();
        }
        let route = &mut row.routes[0];
        route.catchup = setting("catchup-source");
        route.catchup_mode = setting("catchup").to_ascii_lowercase();
        let declared_days = setting("catchup-days").parse().ok();
        if declared_days == Some(0) {
            // Older cached entries use zero for *missing* metadata, not an opt-out.
            route.catchup_mode = "none".into();
        }
        route.catchup_days = declared_days.unwrap_or(if route.catchup.is_empty() { 0 } else { 7 });
        if !row.logo.is_empty() {
            row.logo = url::Url::parse(base)
                .ok()
                .and_then(|b| b.join(&row.logo).ok())
                .map(|u| u.to_string())
                .unwrap_or(row.logo);
        }
        rows.push(row);
        name.clear();
        attrs.clear();
    }
    if rows.is_empty() {
        Err("列表中没有频道".into())
    } else {
        Ok(merge_channels(rows))
    }
}
fn channel(
    name: &str,
    group: &str,
    epg: &str,
    logo: &str,
    target: &str,
    source: &str,
    headers: BTreeMap<String, String>,
) -> Channel {
    // With no provider identity retain URL in identity to avoid false merges.
    let identity = if epg.is_empty() { target } else { epg };
    Channel {
        id: stable_id(&format!("{source}\0{identity}\0{name}\0{group}")),
        name: name.into(),
        group: group.into(),
        epg_id: epg.into(),
        logo: logo.into(),
        favorite: false,
        routes: vec![Route {
            id: stable_id(target),
            url: target.into(),
            headers,
            catchup: String::new(),
            catchup_mode: String::new(),
            catchup_days: 0,
        }],
    }
}
impl Catalog {
    pub fn replace(&mut self, mut channels: Vec<Channel>) {
        let stars: HashSet<_> = self
            .channels
            .iter()
            .filter(|c| c.favorite)
            .map(|c| channel_key(&c.name, &c.group))
            .collect();
        for c in &mut channels {
            c.favorite = c.favorite || stars.contains(&channel_key(&c.name, &c.group));
        }
        channels = merge_channels(channels);
        if !channels
            .iter()
            .any(|c| Some(&c.id) == self.current.as_ref())
        {
            self.current = None;
        }
        self.schema = 2;
        self.channels = channels;
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SessionKey {
    pub generation: u64,
    pub epoch: u64,
}
impl SessionKey {
    pub fn tune(&mut self) {
        self.generation += 1;
        self.epoch = 0;
    }
    pub fn discontinuity(&mut self) {
        self.epoch += 1;
    }
    pub fn accepts(&self, other: Self) -> bool {
        *self == other
    }
}
#[derive(Debug, Serialize, Deserialize)]
pub struct AiRequest {
    pub id: u64,
    pub session: SessionKey,
    pub operation: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_path: Option<String>,
}

/// Fold spelling/quality suffixes, while keeping 4K/8K and '+' services distinct.
pub fn normalized_name(value: &str) -> String {
    let mut name: String = value
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap(),
            '＋' => '+',
            _ => c,
        })
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_' | '·'))
        .collect::<String>()
        .to_uppercase();
    for suffix in ["超高清", "高清", "标清", "FHD", "UHD", "HD", "SD"] {
        if name.len() > suffix.len() && name.ends_with(suffix) {
            name.truncate(name.len() - suffix.len());
        }
    }
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(||Regex::new(r"^(CCTV[0-9]{1,2}\+?)(?:综合|财经|综艺|中文国际|体育赛事|体育|电影|国防军事|军事农业|电视剧|纪录|科教|戏曲|社会与法|新闻|少儿|音乐|奥林匹克|农业农村)$").unwrap());
    re.captures(&name).map(|c| c[1].to_owned()).unwrap_or(name)
}
pub fn channel_key(name: &str, group: &str) -> String {
    let n = normalized_name(name);
    if ["新闻", "综合", "电影", "体育", "直播", "频道", "网络直播"].contains(&n.as_str())
    {
        format!("{n}\0{group}")
    } else {
        n
    }
}
pub fn merge_channels(rows: Vec<Channel>) -> Vec<Channel> {
    let mut out: Vec<Channel> = Vec::new();
    let mut index = HashMap::<String, usize>::new();
    for mut c in rows {
        let key = channel_key(&c.name, &c.group);
        if let Some(&i) = index.get(&key) {
            let old = &mut out[i];
            old.favorite |= c.favorite;
            if old.logo.is_empty() {
                old.logo = c.logo;
            }
            if old.epg_id.is_empty() {
                old.epg_id = c.epg_id;
            }
            for route in c.routes {
                if !old.routes.iter().any(|r| {
                    r.url == route.url
                        && r.headers == route.headers
                        && r.catchup == route.catchup
                        && r.catchup_mode == route.catchup_mode
                        && r.catchup_days == route.catchup_days
                }) {
                    old.routes.push(route);
                }
            }
        } else {
            // Keep the first existing ID so favorites/current references survive regrouping.
            if c.id.is_empty() {
                c.id = stable_id(&key);
            }
            index.insert(key, out.len());
            out.push(c);
        }
    }
    out
}
pub fn playlist_guide(body: &str, base: &str) -> Option<String> {
    let line = body
        .lines()
        .find(|s| s.trim_start_matches('\u{feff}').starts_with("#EXTM3U"))?;
    let re = Regex::new(r#"(?:url-tvg|x-tvg-url|tvg-url)\s*=\s*"([^"]+)""#).unwrap();
    let value = re
        .captures(line)?
        .get(1)?
        .as_str()
        .split(',')
        .next()?
        .trim();
    let url = url::Url::parse(value)
        .or_else(|_| url::Url::parse(base)?.join(value))
        .ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}
#[derive(Debug, Serialize, Deserialize)]
pub struct AiResponse {
    pub id: u64,
    pub session: SessionKey,
    pub ok: bool,
    pub text: String,
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn m3u_relative_headers_and_comma() {
        let rows=parse_playlist("#EXTM3U\n#EXTINF:-1 tvg-id=\"a\" group-title=\"新闻,中文\",频道甲\n#EXTVLCOPT:http-referrer=https://a.test/\nlive.m3u8","https://a.test/list/index.m3u","s").unwrap();
        assert_eq!(rows[0].name, "频道甲");
        assert_eq!(rows[0].group, "新闻,中文");
        assert_eq!(rows[0].routes[0].url, "https://a.test/list/live.m3u8");
        assert!(rows[0].routes[0].headers.contains_key("referer"));
    }
    #[test]
    fn hls_not_segments() {
        assert_eq!(
            parse_playlist(
                "#EXTM3U\n#EXT-X-TARGETDURATION:6\nx.ts",
                "https://a.test/live.m3u8",
                "s"
            )
            .unwrap()
            .len(),
            1
        );
    }
    #[test]
    fn txt_group() {
        assert_eq!(
            parse_playlist("新闻,#genre#\n甲,https://a.test/a", "", "s").unwrap()[0].group,
            "新闻"
        );
    }
    #[test]
    fn refresh_retains_favorite_with_provider_id() {
        let a = "#EXTINF:-1 tvg-id=\"a\",甲\nhttps://a.test/one";
        let mut cat = Catalog::default();
        cat.replace(parse_playlist(a, "", "s").unwrap());
        cat.channels[0].favorite = true;
        cat.replace(parse_playlist(&a.replace("one", "two"), "", "s").unwrap());
        assert!(cat.channels[0].favorite);
    }
    #[test]
    fn duplicate_names_are_routes() {
        assert_eq!(
            parse_playlist("甲,https://a.test/a\n甲,https://a.test/b", "", "s")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(parse_playlist("CCTV1,https://a.test/a\nCCTV-1高清,https://a.test/b\nCCTV4K,https://a.test/c\nCCTV4,https://a.test/d\nCCTV5+,https://a.test/e\nCCTV5,https://a.test/f","","s").unwrap().len(),5);
    }
    #[test]
    fn stale_ai_rejected_after_tune_and_seek() {
        let mut key = SessionKey::default();
        let old = key;
        key.tune();
        assert!(!key.accepts(old));
        let old = key;
        key.discontinuity();
        assert!(!key.accepts(old));
    }
    #[test]
    fn regroup_preserves_favorite_headers_and_replay_metadata() {
        let mut rows = parse_playlist("CCTV1,https://a.test/a", "", "s").unwrap();
        let mut second = rows[0].clone();
        second.name = "CCTV-１高清".into();
        second.favorite = true;
        second.logo = "https://a.test/logo.png".into();
        second.routes[0]
            .headers
            .insert("referer".into(), "https://a.test/".into());
        let mut third = second.clone();
        third.routes[0].catchup_days = 3;
        let first_id = rows[0].id.clone();
        rows.extend([second, third]);
        let merged = merge_channels(rows);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].routes.len(), 3);
        assert_eq!(merged[0].id, first_id);
        assert!(merged[0].favorite);
        assert!(!merged[0].logo.is_empty());
    }
    #[test]
    fn guide_declaration_and_catchup_defaults() {
        let body = "#EXTM3U x-tvg-url=\"guide.xml.gz\" catchup=\"append\" catchup-days=\"3\" catchup-source=\"?s={utc}\"\n#EXTINF:-1 tvg-logo=\"logo.png\",CCTV1\nlive.m3u8";
        assert_eq!(
            playlist_guide(body, "https://a.test/list.m3u").as_deref(),
            Some("https://a.test/guide.xml.gz")
        );
        let rows = parse_playlist(body, "https://a.test/list.m3u", "s").unwrap();
        assert_eq!(rows[0].logo, "https://a.test/logo.png");
        assert_eq!(rows[0].routes[0].catchup_days, 3);
        assert_eq!(rows[0].routes[0].catchup, "?s={utc}");
    }
    #[test]
    fn injection_rejected() {
        let mut h = BTreeMap::new();
        h.insert("referer".into(), "ok\r\nX: bad".into());
        assert!(validate_headers(&h).is_err());
    }
}

/// Shared by the player cache scheduler and the speech worker (16 kHz mono).
// Pin the two matching components of the 2024-07-17 SenseVoice INT8 release.
pub const SENSE_MODEL_SHA: &str =
    "c71f0ce00bec95b07744e116345e33d8cbbe08cef896382cf907bf4b51a2cd51";
pub const SENSE_TOKENS_SHA: &str =
    "f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc";
pub const LOCAL_HOP_MS: usize = 2000;
/// Read-only SenseVoice preview. The subsequent complete hop still starts at zero offset.
pub const LOCAL_PREVIEW_MS: usize = 1280;
pub const ONLINE_HOP_MS: usize = 4000;
