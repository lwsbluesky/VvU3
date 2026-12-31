use crate::player::{HlsKind, RedirectedHls};
use crate::{features, storage, Shared};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, io::Read, sync::Mutex, time::Duration};
use tauri::State;
use vvu3_core::{Catalog, Channel, Route};

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub url: String,
    pub text: String,
    pub user: String,
    pub password: String,
    pub mac: String,
    pub epg_url: String,
    pub ua: String,
    pub referer: String,
    pub extra: String,
    pub update_hours: u32,
    pub update_on_open: bool,
    pub logos: bool,
    pub subtitles: bool,
    pub neighbor_mode: crate::neighbors::Mode,
    pub epg_shift: i32,
    pub replay_shift: i32,
    pub catchup: String,
    pub catchup_days: u32,
    pub updated: i64,
    pub channels: Vec<Channel>,
    pub deleted: Vec<String>,
}
impl Profile {
    // A replay-capable list with no XMLTV of its own (notably PLTV)
    // needs the configured global guide for both archives and bookings.
    pub fn auto_guide<'a>(&'a self, global: &'a str) -> Option<&'a str> {
        if !self.epg_url.is_empty() {
            return Some(&self.epg_url);
        }
        (!global.is_empty()
            && self
                .channels
                .iter()
                .flat_map(|c| &c.routes)
                .any(|r| r.replay_rule(self.catchup_days).is_some()))
        .then_some(global)
    }
    // Never round-trip cached playlists, route collections, tombstones or the
    // stored password through the edit form. Only pasted lists are editable.
    fn editable(&self) -> Self {
        Self {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: self.kind.clone(),
            url: self.url.clone(),
            text: if self.has_text_input() {
                self.text.clone()
            } else {
                String::new()
            },
            user: self.user.clone(),
            mac: self.mac.clone(),
            epg_url: self.epg_url.clone(),
            ua: self.ua.clone(),
            referer: self.referer.clone(),
            extra: self.extra.clone(),
            update_hours: self.update_hours,
            update_on_open: self.update_on_open,
            logos: self.logos,
            subtitles: self.subtitles,
            neighbor_mode: self.neighbor_mode,
            epg_shift: self.epg_shift,
            replay_shift: self.replay_shift,
            catchup: self.catchup.clone(),
            catchup_days: self.catchup_days,
            ..Default::default()
        }
    }
    fn has_text_input(&self) -> bool {
        matches!(self.kind.as_str(), "blank" | "clipboard")
    }
    fn same_playback_config(&self, other: &Profile) -> bool {
        self.kind == other.kind
            && self.url == other.url
            && (!self.has_text_input() || self.text.trim() == other.text.trim())
            && self.user == other.user
            && self.password == other.password
            && self.mac == other.mac
            && self.epg_url == other.epg_url
            && self.ua == other.ua
            && self.referer == other.referer
            && self.extra == other.extra
            && self.logos == other.logos
            && self.subtitles == other.subtitles
            && self.epg_shift == other.epg_shift
            && self.replay_shift == other.replay_shift
            && self.catchup == other.catchup
            && self.catchup_days == other.catchup_days
    }
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub selected: String,
    pub profiles: Vec<Profile>,
}
pub struct Sources(pub Mutex<Library>);
const PLAYLIST_USER_AGENT: &str = "Mozilla/5.0 VvU3/1.0";
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    #[test]
    fn auto_guide_prefers_profile_and_only_falls_back_for_replay() {
        let mut p = Profile {
            channels: vvu3_core::parse_playlist("News,https://tv.invalid/PLTV/1", "", "test")
                .unwrap(),
            catchup_days: 7,
            ..Default::default()
        };
        assert_eq!(p.auto_guide(""), None);
        assert_eq!(p.auto_guide("global"), Some("global"));
        p.catchup_days = 0;
        assert_eq!(p.auto_guide("global"), None);
        p.epg_url = "profile".into();
        assert_eq!(p.auto_guide("global"), Some("profile"));
        p.catchup_days = 7;
        assert_eq!(p.auto_guide("global"), Some("profile"));
    }
    #[test]
    fn editor_excludes_cache_and_only_metadata_can_reuse_playback() {
        let p = Profile {
            kind: "url".into(),
            text: "cached".into(),
            neighbor_mode: crate::neighbors::Mode::Both,
            password: "fixture".into(),
            deleted: vec!["removed".into()],
            ..Default::default()
        };
        let mut edit = p.editable();
        assert!(edit.text.is_empty() && edit.password.is_empty() && edit.deleted.is_empty());
        assert_eq!(edit.neighbor_mode, crate::neighbors::Mode::Both);
        edit.neighbor_mode = crate::neighbors::Mode::Off;
        edit.name = "renamed".into();
        edit.update_hours = 6;
        edit.password = p.password.clone();
        assert!(p.same_playback_config(&edit));
        edit.ua = "changed".into();
        assert!(!p.same_playback_config(&edit));
        let pasted = Profile {
            kind: "clipboard".into(),
            ..p
        };
        let mut edit = pasted.editable();
        assert_eq!(edit.text, "cached");
        edit.password = pasted.password.clone();
        edit.text.clear();
        assert!(!pasted.same_playback_config(&edit));
    }
    #[test]
    fn preroll_refresh_only_for_short_rolling_range_windows() {
        let init = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n";
        let part = "#EXTINF:6.006,\n#EXT-X-BYTERANGE:12000@512\nclip.mp4\n";
        let live = format!("{init}{part}{part}");
        assert!(short_range_window(&live));
        assert!(!short_range_window(&format!("{live}{part}{part}")));
        assert!(!short_range_window(&format!("{live}#EXT-X-ENDLIST")));
        assert!(!short_range_window(&format!(
            "{live}#EXT-X-PLAYLIST-TYPE:EVENT"
        )));
        assert!(!short_range_window(&format!(
            "{live}#EXT-X-KEY:METHOD=AES-128"
        )));
        assert!(!short_range_window(&live.replace("6.006", "NaN")));
        assert!(!short_range_window(
            &live.replace("#EXT-X-BYTERANGE:12000@512", "")
        ));
        assert!(!short_range_window(part));
        assert!(!short_range_window(init));
    }
    #[test]
    fn redirected_hls_keeps_variant_query_and_final_base() {
        let base = reqwest::Url::parse("https://cdn.test/sub/master.m3u8").unwrap();
        let master="#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=100,RESOLUTION=640x360\nsd.m3u8\n#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=400,BANDWIDTH=500\n../hd.m3u8?x=1&y=2";
        assert_eq!(
            hls_target(&base, master).unwrap().as_str(),
            "https://cdn.test/hd.m3u8?x=1&y=2"
        );
        assert_eq!(
            hls_target(&base, "#EXTM3U\n#EXTINF:4,\npart.ts").unwrap(),
            base
        );
        for body in [
            "<html>error",
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,AUDIO=\"audio\"\nvideo.m3u8",
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2\nfile:///other",
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=3\nhttps://other.test/4k.m3u8",
        ] {
            assert!(hls_target(&base, body).is_none());
        }
    }
    #[test]
    fn proxy_budget_is_order_independent_and_never_selects_an_audio_fallback() {
        let base = reqwest::Url::parse("https://cdn.test/sub/master.m3u8").unwrap();
        for (rates, expected) in [
            (vec![10_000_000, 5_000_000, 2_500_000, 1_200_000], 2_500_000),
            (vec![1_200_000, 2_500_000, 10_000_000], 2_500_000),
            (vec![5_000_000, 3_000_000, 8_000_000], 3_000_000),
            (vec![10_000_000], 10_000_000),
        ] {
            let mut body = String::from(
                "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=128000,CODECS=\"mp4a.40.2\"\naudio.m3u8\n",
            );
            for bps in rates {
                body.push_str(&format!("#EXT-X-STREAM-INF:CODECS=\"avc1.64001f,mp4a.40.2\",BANDWIDTH={bps}\n{bps}.m3u8?q=1\n"));
            }
            assert_eq!(
                hls_target(&base, &body).unwrap().as_str(),
                format!("https://cdn.test/sub/{expected}.m3u8?q=1")
            );
        }
        assert!(hls_target(&base, "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=0\nempty.m3u8").is_none());
    }
    #[test]
    fn pasted_playlist_url_is_fetched_with_legacy_compatibility_and_redirect_base() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/sub?test=fixture", listener.local_addr().unwrap());
        let task = std::thread::spawn(move || {
            for (path, status, headers, body) in [
                (
                    "/sub?test=fixture",
                    "302 Found",
                    "Location: /feed/list\r\n",
                    "",
                ),
                (
                    "/feed/list",
                    "200 OK",
                    "Content-Type: application/x-mpegurl\r\n",
                    "#EXTM3U x-tvg-url=\"guide.xml\"\n#EXTINF:-1,Fixture TV\nvideo.m3u8",
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line.split_whitespace().nth(1), Some(path));
                let mut agent_seen = false;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("user-agent")
                            && value.trim() == PLAYLIST_USER_AGENT
                        {
                            agent_seen = true;
                        }
                    }
                }
                assert!(agent_seen);
                write!(stream, "HTTP/1.1 {status}\r\n{headers}Connection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let mut source = Profile {
            kind: "clipboard".into(),
            text: url.clone(),
            ..Default::default()
        };
        load_profile(&mut source).unwrap();
        task.join().unwrap();
        let base = reqwest::Url::parse(&url).unwrap();
        assert_eq!(source.kind, "url");
        assert_eq!(source.url, url);
        assert_eq!(
            source.channels[0].routes[0].url,
            base.join("/feed/video.m3u8").unwrap().as_str()
        );
        assert_eq!(
            source.epg_url,
            base.join("/feed/guide.xml").unwrap().as_str()
        );
    }

    #[test]
    fn recognizes_clipboard_formats_without_mistaking_hls_playlists_for_stream_files() {
        for (value, kind) in [
            ("\u{feff}\"https://example.test/sub?id=42\"\r\n", "url"),
            ("https://example.test/channels.m3u8", "url"),
            ("https://example.test/live.ts?quality=hd", "stream"),
            ("rtsp://example.test/live", "stream"),
            ("file:///C:/TV/channels.m3u", "file"),
            (
                "#EXTM3U\n#EXTINF:-1,News\nhttps://example.test/live",
                "clipboard",
            ),
            ("News,https://example.test/live", "clipboard"),
            (
                "https://example.test/a\nhttps://example.test/b",
                "clipboard",
            ),
        ] {
            assert_eq!(classify_source_input(value.into()).kind, kind, "{value}");
        }
    }
    fn server(replies: Vec<(&'static str, &'static str)>) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            for (expected, body) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    request.push_str(&line);
                }
                assert!(request.contains(expected), "unexpected request: {request}");
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });
        (url, handle)
    }
    #[test]
    fn source_headers_tombstones_and_catchup() {
        let mut p = Profile { kind: "clipboard".into(), id: "fixture".into(), ua: "ProfileAgent".into(), extra: "Origin: https://origin.example".into(),
            catchup: "https://example.com/replay?utc={utc}".into(), catchup_days: 3,
            text: "#EXTM3U\n#EXTINF:-1,News\nhttps://example.com/live|User-Agent=ChannelAgent\n#EXTINF:-1,Delete\nhttps://example.com/deleted".into(),
            deleted: vec![vvu3_core::channel_key("Delete", "默认")], ..Default::default() };
        load_profile(&mut p).unwrap();
        assert_eq!(p.channels.len(), 1);
        let route = &p.channels[0].routes[0];
        assert_eq!(route.headers["user-agent"], "ChannelAgent");
        assert_eq!(route.headers["origin"], "https://origin.example");
        assert_eq!(route.catchup_days, 3);
        p.ua = "bad\r\nInjected: yes".into();
        assert!(headers(&p).is_err());
    }
    #[test]
    fn automatic_replay_request_respects_playlist_headers_and_time_zone() {
        let (url, server) = server(vec![(
            "/PLTV/88888888/224/1/1.m3u8?playseek=20261229233000-20261230003000 HTTP/1.1",
            "#EXTM3U\n#EXT-X-ENDLIST",
        )]);
        let mut profile = Profile {
            kind: "clipboard".into(), catchup_days: 7, ua: "fixture".into(),
            text:format!("#EXTM3U\n#EXT-X-APTV-TYPE:1\n#EXTINF:-1 tvg-name=\"test\",Test HD\n{url}/PLTV/88888888/224/1/1.m3u8"),
            ..Default::default()
        };
        load_profile(&mut profile).unwrap();
        let guide = vvu3_core::guide::parse_xmltv(br#"<tv><programme channel="test" start="20261229153000 Z" stop="20261229163000 Z"><title>Test</title></programme></tv>"#, 0).unwrap();
        let c = &profile.channels[0];
        let p = &guide.rows_for(c)[0];
        let rule = c.routes[0].replay_rule(profile.catchup_days).unwrap();
        let target = rule.url(p, p.end, 0, 480, false).unwrap();
        assert_eq!(rule.route.headers["user-agent"], "fixture");
        assert!(fetch(&target, &rule.route.headers)
            .unwrap()
            .starts_with(b"#EXTM3U"));
        server.join().unwrap();
    }
    #[test]
    fn xtream_login_catalog_and_archive() {
        let (url, task) = server(vec![
            (
                "action=get_live_streams",
                r#"[{"stream_id":12,"name":"News","category_id":"8","tv_archive":1,"tv_archive_duration":7}]"#,
            ),
            (
                "action=get_live_categories",
                r#"[{"category_id":"8","category_name":"World"}]"#,
            ),
        ]);
        let mut p = Profile {
            id: "test".into(),
            kind: "xtream".into(),
            url,
            user: "user".into(),
            password: "pass".into(),
            ..Default::default()
        };
        load_profile(&mut p).unwrap();
        task.join().unwrap();
        assert_eq!(p.channels[0].group, "World");
        assert!(p.channels[0].routes[0]
            .url
            .ends_with("/live/user/pass/12.ts"));
        assert!(p.channels[0].routes[0].catchup.contains("/timeshift/"));
        assert!(p.epg_url.contains("xmltv.php"));
    }
    #[test]
    fn stalker_authorized_session_sequence() {
        let (url, task) = server(vec![
            ("action=handshake", r#"{"js":{"token":"fixture-token"}}"#),
            ("action=get_profile", r#"{"js":{"id":1}}"#),
            (
                "action=get_all_channels",
                r#"{"js":{"data":[{"id":1,"name":"News","cmd":"ffmpeg http://localhost/ch/1"}]}}"#,
            ),
        ]);
        let mut p = Profile {
            id: "portal".into(),
            kind: "stalker".into(),
            url,
            mac: "00:1A:79:00:00:01".into(),
            ..Default::default()
        };
        load_profile(&mut p).unwrap();
        task.join().unwrap();
        assert_eq!(p.channels.len(), 1);
        assert!(p.channels[0].routes[0].url.starts_with("portal:"));
    }
}
impl Sources {
    pub fn load(dir: &std::path::Path) -> Result<Self, String> {
        Ok(Self(Mutex::new(storage::load_value(dir, "sources.json")?)))
    }
}
pub(crate) fn headers(p: &Profile) -> Result<BTreeMap<String, String>, String> {
    let mut h = BTreeMap::new();
    if !p.ua.is_empty() {
        h.insert("user-agent".into(), p.ua.clone());
    }
    if !p.referer.is_empty() {
        h.insert("referer".into(), p.referer.clone());
    }
    for line in p.extra.lines().filter(|s| !s.trim().is_empty()) {
        let (k, v) = line
            .split_once(':')
            .ok_or("其他请求头应每行填写 名称: 值")?;
        h.insert(k.trim().to_ascii_lowercase(), v.trim().into());
    }
    vvu3_core::validate_headers(&h)?;
    Ok(h)
}
fn request(
    url: &str,
    h: &BTreeMap<String, String>,
    playlist: bool,
) -> Result<reqwest::blocking::Response, String> {
    features::validate_http(url)?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(25))
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
        .map_err(|_| "连接初始化失败")?;
    let mut req = client.get(url);
    if playlist && !h.contains_key("user-agent") {
        req = req.header(reqwest::header::USER_AGENT, PLAYLIST_USER_AGENT);
    }
    for (k, v) in h {
        req = req.header(k, v);
    }
    let response = req.send().map_err(|_| "直播源请求失败或超时")?;
    if !response.status().is_success() {
        return Err(format!("直播源返回 HTTP {}", response.status().as_u16()));
    }
    Ok(response)
}

fn read_list_bytes(reader: impl Read) -> Result<Vec<u8>, String> {
    let mut b = Vec::new();
    reader
        .take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut b)
        .map_err(|_| "直播源读取失败")?;
    if b.len() > 32 * 1024 * 1024 {
        return Err("直播源超过 32 MiB".into());
    }
    Ok(b)
}
pub(crate) fn fetch(url: &str, h: &BTreeMap<String, String>) -> Result<Vec<u8>, String> {
    read_list_bytes(request(url, h, false)?)
}

fn playlist_text(bytes: Vec<u8>) -> Result<String, String> {
    let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
        read_list_bytes(flate2::read::MultiGzDecoder::new(bytes.as_slice()))?
    } else {
        bytes
    };
    let text = String::from_utf8(bytes).map_err(|_| "请使用 UTF-8 编码的列表")?;
    let start = text.trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n']);
    if start.starts_with('<')
        || (matches!(start.chars().next(), Some('{' | '['))
            && serde_json::from_str::<Value>(start).is_ok())
    {
        return Err("返回内容不是 M3U 或 TXT 频道列表，请检查订阅地址和授权".into());
    }
    Ok(text)
}

pub(crate) fn remote_playlist(
    url: &str,
    headers: &BTreeMap<String, String>,
) -> Result<(String, String), String> {
    let response = request(url, headers, true)?;
    let base = response.url().to_string();
    let media = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|header| header.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if (media.starts_with("video/") || media.starts_with("audio/")) && !media.contains("mpegurl") {
        return Ok((base.clone(), base));
    }
    Ok((playlist_text(read_list_bytes(response)?)?, base))
}

#[derive(Serialize)]
pub struct SourceInput {
    kind: &'static str,
    value: String,
}

#[tauri::command]
pub fn classify_source_input(text: String) -> SourceInput {
    let trimmed = text.trim().trim_start_matches('\u{feff}').trim();
    let value = trimmed.trim_matches('"').trim();
    if !value.contains(['\r', '\n']) {
        if let Ok(url) = reqwest::Url::parse(value) {
            let path = url.path().to_ascii_lowercase();
            let kind = match url.scheme() {
                "http" | "https"
                    if !value.contains(['|', ' '])
                        && ![".ts", ".mp4", ".mkv", ".flv", ".webm", ".mp3", ".aac"]
                            .iter()
                            .any(|suffix| path.ends_with(suffix)) =>
                {
                    "url"
                }
                "http" | "https" | "rtsp" | "rtmp" | "udp" | "rtp" => "stream",
                "file" => {
                    if let Ok(path) = url.to_file_path() {
                        return SourceInput {
                            kind: "file",
                            value: path.to_string_lossy().into_owned(),
                        };
                    }
                    "clipboard"
                }
                _ => "clipboard",
            };
            if kind != "clipboard" {
                return SourceInput {
                    kind,
                    value: value.into(),
                };
            }
        }
        let path = std::path::Path::new(value);
        if path.is_absolute()
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ["m3u", "m3u8", "txt", "gz"]
                        .iter()
                        .any(|kind| ext.eq_ignore_ascii_case(kind))
                })
        {
            return SourceInput {
                kind: "file",
                value: value.into(),
            };
        }
    }
    SourceInput {
        kind: "clipboard",
        value: trimmed.into(),
    }
}
fn query(base: &str, params: &[(&str, &str)]) -> Result<String, String> {
    let mut u = reqwest::Url::parse(base).map_err(|_| "源地址无效")?;
    u.query_pairs_mut().extend_pairs(params.iter().copied());
    Ok(u.to_string())
}
fn val(v: &Value, key: &str) -> String {
    v[key].as_str().map(str::to_owned).unwrap_or_else(|| {
        if v[key].is_null() {
            String::new()
        } else {
            v[key].to_string()
        }
    })
}
fn remote_json(url: &str, h: &BTreeMap<String, String>) -> Result<Value, String> {
    serde_json::from_slice(&fetch(url, h)?).map_err(|_| "服务商响应格式不支持".into())
}
fn encode(s: &str) -> String {
    url_encode(s)
}
fn url_encode(s: &str) -> String {
    let mut u = reqwest::Url::parse("https://local.invalid/").unwrap();
    u.path_segments_mut().unwrap().push(s);
    u.path().trim_start_matches('/').into()
}
fn xtream(p: &Profile, h: &BTreeMap<String, String>) -> Result<Vec<Channel>, String> {
    if p.user.is_empty() || p.password.is_empty() {
        return Err("请输入 Xtream 用户名和密码".into());
    }
    let base = p.url.trim_end_matches('/');
    let api = |action: &str| {
        remote_json(
            &query(
                &format!("{base}/player_api.php"),
                &[
                    ("username", &p.user),
                    ("password", &p.password),
                    ("action", action),
                ],
            )?,
            h,
        )
    };
    let list = api("get_live_streams")?;
    let rows = list.as_array().ok_or("未取得直播频道，请检查账号")?;
    let groups = api("get_live_categories").unwrap_or(json!([]));
    let mut out = Vec::new();
    for c in rows {
        let id = val(c, "stream_id");
        if id.is_empty() {
            continue;
        }
        let name = val(c, "name");
        let category = val(c, "category_id");
        let group = groups
            .as_array()
            .and_then(|g| g.iter().find(|g| val(g, "category_id") == category))
            .map(|g| val(g, "category_name"))
            .unwrap_or("直播".into());
        let archive = val(c, "tv_archive") == "1" || c["tv_archive"] == true;
        out.push(Channel {
            id: vvu3_core::stable_id(&format!("{}:{id}", p.id)),
            name,
            group,
            epg_id: val(c, "epg_channel_id"),
            logo: val(c, "stream_icon"),
            favorite: false,
            routes: vec![Route {
                id: id.clone(),
                url: format!(
                    "{base}/live/{}/{}/{id}.ts",
                    encode(&p.user),
                    encode(&p.password)
                ),
                headers: h.clone(),
                catchup: if archive {
                    format!(
                        "{base}/timeshift/{}/{}/{{minutes}}/{{Y}}-{{m}}-{{d}}:{{H}}-{{M}}/{id}.ts",
                        encode(&p.user),
                        encode(&p.password)
                    )
                } else {
                    String::new()
                },
                catchup_mode: "default".into(),
                catchup_days: val(c, "tv_archive_duration").parse().unwrap_or(0),
            }],
        });
    }
    Ok(vvu3_core::merge_channels(out))
}
fn portal_call(
    endpoint: &str,
    h: &BTreeMap<String, String>,
    kind: &str,
    action: &str,
    args: &[(&str, &str)],
) -> Result<Value, String> {
    let mut params = vec![
        ("type", kind),
        ("action", action),
        ("JsHttpRequest", "1-xml"),
    ];
    params.extend_from_slice(args);
    let v = remote_json(&query(endpoint, &params)?, h)?;
    v.get("js").cloned().ok_or("Portal 响应不支持".into())
}
fn portal_session(p: &Profile) -> Result<(String, BTreeMap<String, String>), String> {
    if p.mac.len() != 17
        || !p
            .mac
            .split(':')
            .all(|s| s.len() == 2 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err("请输入已授权设备的 MAC 地址".into());
    }
    let base = p.url.trim_end_matches('/');
    let endpoint = if base.ends_with(".php") {
        base.to_owned()
    } else {
        format!("{}/portal.php", base.trim_end_matches("/c"))
    };
    let mut h = headers(p)?;
    h.insert(
        "cookie".into(),
        format!(
            "mac={}; stb_lang=en; timezone=Asia%2FShanghai",
            p.mac.to_uppercase().replace(':', "%3A")
        ),
    );
    let info = portal_call(&endpoint, &h, "stb", "handshake", &[])?;
    let token = info["token"].as_str().ok_or("Portal 未授权此设备")?;
    h.insert("authorization".into(), format!("Bearer {token}"));
    portal_call(&endpoint, &h, "stb", "get_profile", &[])?;
    Ok((endpoint, h))
}
fn stalker(p: &Profile) -> Result<Vec<Channel>, String> {
    let (e, h) = portal_session(p)?;
    let v = portal_call(&e, &h, "itv", "get_all_channels", &[])?;
    let list = v
        .get("data")
        .unwrap_or(&v)
        .as_array()
        .ok_or("Portal 频道格式不支持")?;
    Ok(list
        .iter()
        .filter(|c| c["cmd"].is_string())
        .map(|c| Channel {
            id: vvu3_core::stable_id(&format!("{}:{}", p.id, val(c, "id"))),
            name: val(c, "name"),
            group: c["tv_genre_name"].as_str().unwrap_or("直播").into(),
            epg_id: val(c, "xmltv_id"),
            logo: val(c, "logo"),
            favorite: false,
            routes: vec![Route {
                id: val(c, "id"),
                url: format!("portal:{}", val(c, "cmd")),
                ..Default::default()
            }],
        })
        .collect())
}
// A high-bitrate variant can take longer than a live segment to arrive
// through a proxy. Choose the best within budget, or the lowest above it.
const PROXY_START_BPS: u64 = 2_500_000;
fn variant_rank(bps: u64) -> (bool, u64) {
    if bps <= PROXY_START_BPS {
        (true, bps)
    } else {
        (false, u64::MAX - bps)
    }
}

// A signed redirect may lead to a multivariant HLS master. Probing every rendition
// via the proxy can stall playback for tens of seconds. Resolve one self-contained
// rendition at the final base URL, without changing the saved/signed channel URL.
fn hls_target(base: &reqwest::Url, body: &str) -> Option<reqwest::Url> {
    let mut lines = body.trim_start_matches('\u{feff}').lines().map(str::trim);
    if lines.next()? != "#EXTM3U" {
        return None;
    }
    let mut best = None;
    let mut media = false;
    let mut master = false;
    while let Some(line) = lines.next() {
        if line.starts_with("#EXTINF:") {
            media = true;
        }
        if line.starts_with("#EXT-X-SESSION-KEY:") || line.starts_with("#EXT-X-DEFINE:") {
            return None;
        }
        let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") else {
            continue;
        };
        master = true;
        // Leave external audio groups and complex masters to the native demuxer.
        if attrs
            .split(',')
            .any(|a| a.trim_start().starts_with("AUDIO="))
        {
            return None;
        }
        let bandwidth = attrs
            .split(',')
            .find_map(|a| a.trim().strip_prefix("BANDWIDTH=")?.parse::<u64>().ok())?;
        let path = lines.next()?;
        if path.is_empty() || path.starts_with('#') {
            return None;
        }
        if bandwidth == 0 {
            return None;
        }
        // Audio fallback renditions are often the cheapest entry. A quoted
        // CODECS list may contain commas; do not mistake a muxed stream for one.
        if let Some((_, codecs)) = attrs.split_once("CODECS=\"") {
            let codecs = codecs.split_once('"')?.0;
            if codecs.split(',').all(|codec| {
                matches!(
                    codec.trim().split('.').next(),
                    Some("mp4a" | "ac-3" | "ec-3" | "opus" | "flac")
                )
            }) {
                continue;
            }
        }
        let target = base.join(path).ok()?;
        if target.origin() != base.origin()
            || !target.username().is_empty()
            || target.password().is_some()
        {
            return None;
        }
        if best
            .as_ref()
            .is_none_or(|(rate, _)| variant_rank(bandwidth) > variant_rank(*rate))
        {
            best = Some((bandwidth, target));
        }
    }
    if master {
        best.map(|(_, url)| url)
    } else if media {
        Some(base.clone())
    } else {
        None
    }
}

// Only consider rolling, clear fMP4 playlists whose entire window fits
// inside the preroll limit. Never restart a VOD or an ordinary TS playlist.
fn short_range_window(body: &str) -> bool {
    let (mut map, mut segments, mut ranges, mut seconds) = (false, 0, 0, 0.0);
    for line in body.lines().map(str::trim) {
        if line == "#EXT-X-ENDLIST"
            || line.starts_with("#EXT-X-PLAYLIST-TYPE:")
            || line.starts_with("#EXT-X-KEY:")
            || line.starts_with("#EXT-X-STREAM-INF:")
        {
            return false;
        }
        if line.starts_with("#EXT-X-MAP:") {
            map = true;
        } else if line.starts_with("#EXT-X-BYTERANGE:") {
            ranges += 1;
        } else if let Some(info) = line.strip_prefix("#EXTINF:") {
            let Ok(duration) = info.split(',').next().unwrap_or_default().parse::<f64>() else {
                return false;
            };
            if !duration.is_finite() || duration <= 0.0 {
                return false;
            }
            seconds += duration;
            segments += 1;
        }
    }
    map && segments > 0 && segments == ranges && seconds <= 20.0
}

pub fn redirected_hls(route: &Route) -> Option<RedirectedHls> {
    if !route.headers.is_empty() {
        return None;
    }
    let url = reqwest::Url::parse(&route.url).ok()?;
    if url.scheme() != "https"
        || !url.path().to_ascii_lowercase().ends_with(".m3u8")
        || url.query().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let matcher = hyper_util::client::proxy::matcher::Matcher::from_system();
    crate::player::media_proxy(url.as_str(), &matcher)?;
    // This optimization is optional: preserve libmpv's normal route on any error.
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::limited(3))
        .user_agent(PLAYLIST_USER_AGENT)
        .build()
        .ok()?;
    let response = client
        .get(url.clone())
        .send()
        .ok()?
        .error_for_status()
        .ok()?;
    let base = response.url().clone();
    if base == url || !base.username().is_empty() || base.password().is_some() {
        return None;
    }
    crate::player::media_proxy(base.as_str(), &matcher)?;
    let mut text = String::new();
    const LIMIT: u64 = 128 * 1024;
    response.take(LIMIT + 1).read_to_string(&mut text).ok()?;
    if text.len() as u64 > LIMIT {
        return None;
    }
    let target = hls_target(&base, &text)?;
    Some(RedirectedHls {
        kind: if target != base {
            HlsKind::Variant
        } else if short_range_window(&text) {
            HlsKind::ShortRanges
        } else {
            HlsKind::Media
        },
        url: target.into(),
    })
}

pub fn resolve(state: &Shared, route: &Route, owner: &str) -> Result<Route, String> {
    let Some(cmd) = route.url.strip_prefix("portal:") else {
        return Ok(route.clone());
    };
    let profile = {
        let lib = state.sources.0.lock().map_err(|_| "来源不可用")?;
        lib.profiles
            .iter()
            .find(|p| p.id == owner)
            .cloned()
            .ok_or("来源不存在")?
    };
    let (e, h) = portal_session(&profile)?;
    let v = portal_call(&e, &h, "itv", "create_link", &[("cmd", cmd)])?;
    let address = v["cmd"]
        .as_str()
        .and_then(|s| s.split_whitespace().last())
        .ok_or("Portal 播放链接无效")?;
    if !vvu3_core::valid_url(address) {
        return Err("Portal 未返回有效播放链接".into());
    }
    let mut r = route.clone();
    r.url = address.into();
    r.headers = h;
    Ok(r)
}
fn load_profile(p: &mut Profile) -> Result<(), String> {
    if p.kind == "clipboard" {
        let input = classify_source_input(p.text.clone());
        if input.kind != "clipboard" {
            p.kind = input.kind.into();
            p.url = input.value;
            p.text.clear();
        }
    }
    let h = headers(p)?;
    let mut base = p.url.clone();
    if p.name.len() > 200
        || p.text.len() > vvu3_core::MAX_PLAYLIST
        || !(-840..=840).contains(&p.epg_shift)
        || !(-1440..=1440).contains(&p.replay_shift)
    {
        return Err("配置内容超出范围".into());
    }
    p.channels = match p.kind.as_str() {
        "xtream" => xtream(p, &h)?,
        "stalker" => stalker(p)?,
        "blank" => {
            if p.text.trim().is_empty() {
                p.channels.clone()
            } else {
                vvu3_core::parse_playlist(&p.text, &p.url, &p.id)?
            }
        }
        "file" => {
            let file = std::fs::File::open(&p.url).map_err(|_| "本地列表无法读取")?;
            p.text = playlist_text(read_list_bytes(file)?)?;
            vvu3_core::parse_playlist(&p.text, &p.url, &p.id)?
        }
        "clipboard" => vvu3_core::parse_playlist(&p.text, "", &p.id)?,
        "stream" => {
            let url = p.url.split_once('|').map_or(p.url.as_str(), |(url, _)| url);
            if !vvu3_core::valid_url(url) || url.contains(char::is_whitespace) {
                return Err("请填写单条有效的直播地址".into());
            }
            vvu3_core::parse_playlist(&p.url, "", &p.id)?
        }
        "url" => {
            (p.text, base) = remote_playlist(&p.url, &h)?;
            vvu3_core::parse_playlist(&p.text, &base, &p.id)?
        }
        _ => return Err("请选择直播源类型".into()),
    };
    if p.epg_url.is_empty() {
        p.epg_url = vvu3_core::playlist_guide(&p.text, &base).unwrap_or_default();
    }
    if !p.has_text_input() {
        // Channels and the resolved guide URL are the persistent cache.
        p.text = String::new();
    }
    if p.epg_url.is_empty() && p.kind == "xtream" {
        p.epg_url = query(
            &format!("{}/xmltv.php", p.url.trim_end_matches('/')),
            &[("username", &p.user), ("password", &p.password)],
        )?;
    }
    for c in &mut p.channels {
        for r in &mut c.routes {
            for (k, v) in &h {
                r.headers.entry(k.clone()).or_insert(v.clone());
            }
            if r.catchup.is_empty()
                && !p.catchup.is_empty()
                && !matches!(r.catchup_mode.as_str(), "none" | "0" | "off")
            {
                r.catchup = p.catchup.clone();
                r.catchup_days = p.catchup_days;
                r.catchup_mode = "default".into();
            }
        }
    }
    p.channels.retain(|c| {
        !p.deleted
            .contains(&vvu3_core::channel_key(&c.name, &c.group))
    });
    p.updated = features::now();
    Ok(())
}
fn snapshot(state: &Shared, lib: &mut Library) -> Result<(), String> {
    let m = state.model.lock().map_err(|_| "频道不可用")?;
    if let Some(p) = lib.profiles.iter_mut().find(|p| p.id == lib.selected) {
        p.channels = m.catalog.channels.clone();
    } else if !m.catalog.channels.is_empty() {
        let id = vvu3_core::stable_id(&format!("legacy:{}", features::now()));
        lib.profiles.push(Profile {
            id: id.clone(),
            name: "原有频道".into(),
            kind: "blank".into(),
            catchup_days: 7,
            channels: m.catalog.channels.clone(),
            logos: true,
            subtitles: true,
            ..Default::default()
        });
        lib.selected = id;
    }
    Ok(())
}
pub fn import_channels(
    state: &Shared,
    channels: Vec<Channel>,
    epg: Option<String>,
) -> Result<usize, String> {
    let mut lib = state.sources.0.lock().map_err(|_| "来源不可用")?;
    snapshot(state, &mut lib)?;
    let profile = Profile {
        id: fresh_id(),
        kind: "blank".into(),
        name: "导入的频道".into(),
        channels,
        epg_url: epg.unwrap_or_default(),
        logos: true,
        subtitles: true,
        catchup_days: 7,
        updated: features::now(),
        ..Default::default()
    };
    let count = activate(state, &profile)?;
    lib.selected = profile.id.clone();
    lib.profiles.push(profile);
    storage::save_value(&state.features.dir, "sources.json", &*lib)?;
    Ok(count)
}
fn fresh_id() -> String {
    vvu3_core::stable_id(&format!(
        "source:{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ))
}
fn activate(state: &Shared, p: &Profile) -> Result<usize, String> {
    let guide = p
        .auto_guide(
            &state
                .features
                .settings
                .lock()
                .map_err(|_| "设置不可用")?
                .epg_url,
        )
        .map(str::to_owned);
    // Never send a subscription's cookies or authorization to the global host.
    let h = if p.epg_url.is_empty() {
        BTreeMap::new()
    } else {
        headers(p)?
    };
    let (n, epoch) = crate::replace_catalog(state, p.channels.clone(), Some(p))?;
    if let Some(url) = guide {
        let state = state.clone();
        std::thread::spawn(move || {
            let result = fetch(&url, &h)
                .and_then(|b| features::import_guide_expected(&state, b, &url, epoch));
            if let Err(e) = result {
                if let Ok(mut s) = state.features.guide_status.lock() {
                    if state
                        .features
                        .guide_epoch
                        .load(std::sync::atomic::Ordering::Acquire)
                        == epoch
                    {
                        *s = format!("节目单加载失败：{e}");
                        state
                            .features
                            .guide_revision
                            .fetch_add(1, std::sync::atomic::Ordering::Release);
                    }
                }
            }
        });
    }
    Ok(n)
}
#[tauri::command(async)]
pub fn list_sources(state: State<'_, Shared>) -> Result<Value, String> {
    let lib = state.sources.0.lock().map_err(|_| "来源不可用")?;
    Ok(
        json!({"selected":lib.selected,"profiles":lib.profiles.iter().map(|p|json!({
            "id":p.id,"name":p.name,"kind":p.kind,"count":p.channels.len(),"updated":p.updated,
            "updateHours":p.update_hours,"updateOnOpen":p.update_on_open
        })).collect::<Vec<_>>()}),
    )
}
#[tauri::command(async)]
pub fn get_source(state: State<'_, Shared>, id: String) -> Result<Profile, String> {
    let lib = state.sources.0.lock().map_err(|_| "来源不可用")?;
    lib.profiles
        .iter()
        .find(|p| p.id == id)
        .map(Profile::editable)
        .ok_or_else(|| "来源不存在".into())
}

fn select_cached(state: &Shared, lib: &mut Library, id: &str) -> Result<usize, String> {
    snapshot(state, lib)?;
    let p = lib
        .profiles
        .iter()
        .find(|p| p.id == id)
        .ok_or("来源不存在")?;
    let count = activate(state, p)?;
    lib.selected = id.to_owned();
    storage::save_value(&state.features.dir, "sources.json", &*lib)?;
    Ok(count)
}

fn store_profile(state: &Shared, mut profile: Profile, refresh: bool) -> Result<usize, String> {
    if profile.id.is_empty() {
        profile.id = fresh_id();
    } else {
        let mut lib = state.sources.0.lock().map_err(|_| "来源不可用")?;
        let selected = lib.selected == profile.id;
        let old = lib
            .profiles
            .iter_mut()
            .find(|p| p.id == profile.id)
            .ok_or("来源不存在")?;
        if refresh {
            profile = old.editable();
        }
        if profile.password.is_empty() {
            profile.password = old.password.clone();
        }
        if !refresh && old.same_playback_config(&profile) && !profile.name.is_empty() {
            if profile.name.len() > 200 {
                return Err("配置内容超出范围".into());
            }
            let count = old.channels.len();
            let changed = old.name != profile.name
                || old.update_hours != profile.update_hours
                || old.update_on_open != profile.update_on_open
                || old.neighbor_mode != profile.neighbor_mode;
            if !changed {
                return if selected {
                    Ok(count)
                } else {
                    select_cached(state, &mut lib, &profile.id)
                };
            }
            let previous = (
                old.name.clone(),
                old.update_hours,
                old.update_on_open,
                old.neighbor_mode,
            );
            old.name = profile.name;
            old.update_hours = profile.update_hours;
            old.update_on_open = profile.update_on_open;
            old.neighbor_mode = profile.neighbor_mode;
            let saved = if selected {
                storage::save_value(&state.features.dir, "sources.json", &*lib).map(|_| count)
            } else {
                // select_cached persists both changes in one library write.
                select_cached(state, &mut lib, &profile.id)
            };
            if saved.is_err() {
                if let Some(old) = lib.profiles.iter_mut().find(|p| p.id == profile.id) {
                    (
                        old.name,
                        old.update_hours,
                        old.update_on_open,
                        old.neighbor_mode,
                    ) = previous;
                }
            } else if selected && previous.3 != profile.neighbor_mode {
                // Changing the connection budget must not re-download the playlist or retune.
                state
                    .model
                    .lock()
                    .map_err(|_| "频道不可用")?
                    .neighbors
                    .configure(profile.neighbor_mode);
            }
            return saved;
        }
        if profile.kind == "blank" && profile.text.trim().is_empty() {
            profile.channels = old.channels.clone();
        }
        profile.deleted = old.deleted.clone();
    }
    // All file and network reads run outside the source and player locks.
    load_profile(&mut profile)?;
    if profile.name.is_empty() {
        profile.name = if profile.url.is_empty() {
            "我的频道".into()
        } else {
            reqwest::Url::parse(&profile.url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or("本地频道".into())
        };
    }
    let mut lib = state.sources.0.lock().map_err(|_| "来源不可用")?;
    snapshot(state, &mut lib)?;
    let existing = lib.profiles.iter().position(|p| p.id == profile.id);
    if let Some(index) = existing {
        let mut cat = Catalog {
            channels: lib.profiles[index].channels.clone(),
            ..Default::default()
        };
        cat.replace(profile.channels);
        profile.channels = cat.channels;
    }
    let count = activate(state, &profile)?;
    lib.selected = profile.id.clone();
    if let Some(index) = existing {
        lib.profiles[index] = profile;
    } else {
        lib.profiles.push(profile);
    }
    storage::save_value(&state.features.dir, "sources.json", &*lib)?;
    Ok(count)
}
#[tauri::command]
pub async fn save_source(state: State<'_, Shared>, profile: Profile) -> Result<usize, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store_profile(&state, profile, false))
        .await
        .map_err(|_| "保存来源失败")?
}
#[tauri::command]
pub async fn refresh_source(state: State<'_, Shared>, id: String) -> Result<usize, String> {
    if id.is_empty() {
        return Err("请先选择订阅源".into());
    }
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store_profile(
            &state,
            Profile {
                id,
                ..Default::default()
            },
            true,
        )
    })
    .await
    .map_err(|_| "刷新来源失败")?
}
#[tauri::command]
pub async fn select_source(state: State<'_, Shared>, id: String) -> Result<usize, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut lib = state.sources.0.lock().map_err(|_| "来源不可用")?;
        select_cached(&state, &mut lib, &id)
    })
    .await
    .map_err(|_| "切换来源失败")?
}
#[tauri::command(async)]
pub fn delete_source(state: State<'_, Shared>, id: String) -> Result<(), String> {
    let mut lib = state.sources.0.lock().map_err(|_| "来源不可用")?;
    lib.profiles.retain(|p| p.id != id);
    if lib.selected == id {
        lib.selected.clear();
        activate(
            &state,
            &Profile {
                logos: true,
                subtitles: true,
                ..Default::default()
            },
        )?;
    }
    storage::save_value(&state.features.dir, "sources.json", &*lib)
}
#[tauri::command]
pub fn choose_source_file() -> Option<String> {
    rfd::FileDialog::new()
        .add_filter("频道列表", &["m3u", "m3u8", "txt"])
        .pick_file()
        .map(|p| p.to_string_lossy().into_owned())
}
#[tauri::command]
pub async fn source_menu(
    window: tauri::Window,
    anchor: Option<[i32; 2]>,
) -> Result<String, String> {
    crate::desktop::menu(
        window,
        anchor,
        [
            ("clipboard", "从剪贴板添加…"),
            ("url", "订阅地址…"),
            ("file", "本地文件…"),
            ("xtream", "Xtream Codes…"),
            ("stalker", "Stalker Portal…"),
            ("blank", "空白配置…"),
        ],
    )
    .await
}
#[tauri::command]
pub fn read_clipboard() -> Result<String, String> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::{DataExchange::*, Memory::*};
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err("剪贴板忙，请稍后重试".into());
        }
        let result = (|| {
            let handle = GetClipboardData(13);
            if handle.is_null() {
                return Err("剪贴板中没有文字".into());
            }
            let size = GlobalSize(handle).min(vvu3_core::MAX_PLAYLIST);
            let ptr = GlobalLock(handle) as *const u16;
            if ptr.is_null() {
                return Err("无法读取剪贴板".into());
            }
            let data = std::slice::from_raw_parts(ptr, size / 2);
            let len = data.iter().position(|c| *c == 0).unwrap_or(data.len());
            let text = String::from_utf16_lossy(&data[..len]);
            GlobalUnlock(handle);
            Ok(text)
        })();
        CloseClipboard();
        result
    }
    #[cfg(not(windows))]
    {
        Err("剪贴板当前只支持 Windows".into())
    }
}
pub fn scheduler(state: Shared) {
    std::thread::spawn(move || {
        let mut first = true;
        loop {
            let due = {
                let Ok(lib) = state.sources.0.lock() else {
                    return;
                };
                lib.profiles
                    .iter()
                    .filter(|p| {
                        (first && p.update_on_open)
                            || (p.update_hours > 0
                                && features::now() - p.updated >= i64::from(p.update_hours) * 3600)
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            };
            for mut p in due {
                let previous_update = p.updated;
                if load_profile(&mut p).is_ok() {
                    if let Ok(mut lib) = state.sources.0.lock() {
                        if let Some(old) = lib.profiles.iter_mut().find(|x| x.id == p.id) {
                            if old.updated != previous_update {
                                continue;
                            }
                            // A rename or schedule change during this fetch must survive.
                            p.name = old.name.clone();
                            p.update_hours = old.update_hours;
                            p.update_on_open = old.update_on_open;
                            p.deleted = old.deleted.clone();
                            p.channels.retain(|c| {
                                !p.deleted
                                    .contains(&vvu3_core::channel_key(&c.name, &c.group))
                            });
                            let mut cat = Catalog {
                                channels: old.channels.clone(),
                                ..Default::default()
                            };
                            cat.replace(p.channels);
                            p.channels = cat.channels;
                            *old = p.clone();
                            if lib.selected == p.id {
                                if let Ok(mut m) = state.model.lock() {
                                    let mut cat = m.catalog.clone();
                                    cat.replace(p.channels.clone());
                                    if storage::save(&m.dir, &cat).is_ok() {
                                        m.catalog = cat;
                                    }
                                }
                            }
                            let _ = storage::save_value(&state.features.dir, "sources.json", &*lib);
                        }
                    }
                }
            }
            first = false;
            std::thread::sleep(Duration::from_secs(30));
        }
    });
}
