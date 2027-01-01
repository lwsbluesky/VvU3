use crate::{normalized_name, Channel, Route};
use quick_xml::{events::Event, Reader};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

pub const MAX_XML: usize = 128 * 1024 * 1024;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Programme {
    pub start: i64,
    pub end: i64,
    pub title: String,
    pub description: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GuideChannel {
    pub names: Vec<String>,
    pub icon: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Guide {
    /// Owner of the on-disk cache. Legacy unscoped caches only belong to an unprofiled library.
    #[serde(default)]
    pub source_id: String,
    pub channels: BTreeMap<String, GuideChannel>,
    pub programmes: BTreeMap<String, Vec<Programme>>,
    #[serde(default)]
    pub aliases: BTreeMap<String, Option<String>>,
    // Also works for existing guide caches. Build only if stripping quality
    // suffixes made two otherwise distinct XMLTV names ambiguous.
    #[serde(skip)]
    pub exact_names: std::sync::OnceLock<BTreeMap<String, Option<String>>>,
}

/// XMLTV's missing offset uses the configured feed timezone, never the host locale.
pub fn timestamp(value: &str, default_offset: i32) -> Result<i64, String> {
    let mut pieces = value.split_whitespace();
    let digits = pieces.next().ok_or("节目时间为空")?;
    if ![12, 14].contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("节目时间格式错误".into());
    }
    let n = |a: usize, b: usize| {
        digits[a..b]
            .parse::<u8>()
            .map_err(|_| "节目时间格式错误".to_string())
    };
    let date = Date::from_calendar_date(
        digits[..4].parse().map_err(|_| "年份错误")?,
        Month::try_from(n(4, 6)?).map_err(|_| "月份错误")?,
        n(6, 8)?,
    )
    .map_err(|_| "日期错误")?;
    let clock = Time::from_hms(
        n(8, 10)?,
        n(10, 12)?,
        if digits.len() == 14 { n(12, 14)? } else { 0 },
    )
    .map_err(|_| "时间错误")?;
    let offset = match pieces.next() {
        None => default_offset,
        Some("Z") => 0,
        Some(raw) => {
            let s = raw.replace(':', "");
            if s.len() != 5
                || !matches!(s.as_bytes()[0], b'+' | b'-')
                || !s.as_bytes()[1..].iter().all(u8::is_ascii_digit)
            {
                return Err("时区格式错误".into());
            }
            let h: i32 = s[1..3].parse().map_err(|_| "时区错误")?;
            let m: i32 = s[3..5].parse().map_err(|_| "时区错误")?;
            if h > 23 || m > 59 {
                return Err("时区范围错误".into());
            }
            (h * 3600 + m * 60) * if s.starts_with('-') { -1 } else { 1 }
        }
    };
    Ok(PrimitiveDateTime::new(date, clock)
        .assume_offset(UtcOffset::from_whole_seconds(offset).map_err(|_| "时区范围错误")?)
        .unix_timestamp())
}
pub fn parse_xmltv(body: &[u8], default_offset: i32) -> Result<Guide, String> {
    if body.len() > MAX_XML {
        return Err("节目单解压后超过 128 MiB".into());
    }
    let mut reader = Reader::from_reader(body);
    let mut guide = Guide::default();
    let mut channel = String::new();
    let mut programme: Option<(String, Programme)> = None;
    let mut field = String::new();
    let mut text = String::new();
    let mut count = 0;
    loop {
        match reader.read_event() {
            Ok(Event::DocType(e)) => {
                if e.as_ref().contains(&b'[') {
                    return Err("节目单不支持自定义 DTD 实体".into());
                }
            }
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let mut attrs = BTreeMap::new();
                for a in e.attributes() {
                    let a = a.map_err(|_| "节目单属性损坏")?;
                    attrs.insert(
                        String::from_utf8_lossy(a.key.as_ref()).into_owned(),
                        a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            .map_err(|_| "节目单属性编码错误")?
                            .into_owned(),
                    );
                }
                match name.as_str() {
                    "channel" => {
                        channel = attrs.get("id").cloned().unwrap_or_default();
                        if guide.channels.len() > 50_000 {
                            return Err("节目单频道数量超限".into());
                        }
                        guide.channels.entry(channel.clone()).or_default();
                    }
                    "icon" if !channel.is_empty() && programme.is_none() => {
                        if let Some(icon) = attrs.get("src") {
                            guide.channels.entry(channel.clone()).or_default().icon = icon.clone();
                        }
                    }
                    "programme" => {
                        programme = None;
                        let start = attrs
                            .get("start")
                            .and_then(|s| timestamp(s, default_offset).ok());
                        let end = attrs
                            .get("stop")
                            .and_then(|s| timestamp(s, default_offset).ok());
                        if let (Some(a), Some(b), Some(id)) = (start, end, attrs.get("channel")) {
                            if b > a {
                                programme = Some((
                                    id.clone(),
                                    Programme {
                                        start: a,
                                        end: b,
                                        title: String::new(),
                                        description: String::new(),
                                    },
                                ));
                            }
                        }
                    }
                    "display-name" | "title" | "desc" => {
                        field = name;
                        text.clear();
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(e)) => {
                if !field.is_empty() {
                    let decoded = e.xml10_content().map_err(|_| "节目单文本编码错误")?;
                    text.push_str(
                        &quick_xml::escape::unescape(&decoded).map_err(|_| "节目单转义错误")?,
                    );
                    if text.len() > 16_384 {
                        return Err("节目单文本过长".into());
                    }
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if !field.is_empty() {
                    let entity = format!("&{};", String::from_utf8_lossy(e.as_ref()));
                    text.push_str(
                        &quick_xml::escape::unescape(&entity).map_err(|_| "节目单包含未知实体")?,
                    );
                }
            }
            Ok(Event::CData(e)) => {
                if !field.is_empty() {
                    text.push_str(&String::from_utf8_lossy(e.as_ref()));
                    if text.len() > 16_384 {
                        return Err("节目单文本过长".into());
                    }
                }
            }
            Ok(Event::End(e)) => match e.name().as_ref() {
                b"display-name" => {
                    if !channel.is_empty() {
                        guide
                            .channels
                            .entry(channel.clone())
                            .or_default()
                            .names
                            .push(text.trim().to_owned());
                    }
                    field.clear();
                }
                b"title" => {
                    if let Some((_, p)) = &mut programme {
                        if p.title.is_empty() {
                            p.title = text.trim().chars().take(240).collect();
                        }
                    }
                    field.clear();
                }
                b"desc" => {
                    if let Some((_, p)) = &mut programme {
                        p.description = text.trim().chars().take(2000).collect();
                    }
                    field.clear();
                }
                b"channel" => channel.clear(),
                b"programme" => {
                    if let Some((id, p)) = programme.take() {
                        if !p.title.is_empty() {
                            guide.programmes.entry(id).or_default().push(p);
                            count += 1;
                            if count > 250_000 {
                                return Err("节目单超过 25 万条".into());
                            }
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(_) => return Err("XMLTV 格式错误".into()),
            _ => {}
        }
    }
    if count == 0 {
        return Err("XMLTV 中没有有效的节目和时间".into());
    }
    for rows in guide.programmes.values_mut() {
        rows.sort_by_key(|p| p.start);
        rows.dedup_by(|a, b| a.start == b.start && a.end == b.end && a.title == b.title);
    }
    guide.aliases = guide.name_index(normalized_name);
    Ok(guide)
}
impl Guide {
    fn name_index(&self, key_for: fn(&str) -> String) -> BTreeMap<String, Option<String>> {
        let mut aliases = BTreeMap::<String, Option<String>>::new();
        for (id, c) in &self.channels {
            for name in std::iter::once(id).chain(c.names.iter()) {
                aliases
                    .entry(key_for(name))
                    .and_modify(|value| {
                        if value.as_ref() != Some(id) {
                            *value = None;
                        }
                    })
                    .or_insert(Some(id.clone()));
            }
        }
        aliases
    }
    pub fn key_for(&self, c: &Channel) -> Option<String> {
        if !c.epg_id.is_empty()
            && (self.programmes.contains_key(&c.epg_id) || self.channels.contains_key(&c.epg_id))
        {
            return Some(c.epg_id.clone());
        }
        [&c.epg_id, &c.name]
            .into_iter()
            .filter(|n| !n.is_empty())
            .find_map(|name| match self.aliases.get(&normalized_name(name))? {
                Some(id) => Some(id.clone()),
                None => self
                    .exact_names
                    .get_or_init(|| self.name_index(str::to_owned))
                    .get(name)
                    .cloned()
                    .flatten(),
            })
    }
    pub fn rows_for(&self, c: &Channel) -> &[Programme] {
        self.key_for(c)
            .and_then(|id| self.programmes.get(&id))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
    pub fn logo_for(&self, c: &Channel) -> String {
        if !c.logo.is_empty() {
            return c.logo.clone();
        }
        self.key_for(c)
            .and_then(|id| self.channels.get(&id))
            .map(|e| e.icon.clone())
            .unwrap_or_default()
    }
}
/// Resolve at use time: old catalogs have no template or day count for PLTV.
/// Never write inferred rules into the source or change the live URL.
pub struct ReplayRule<'a> {
    pub route: &'a Route,
    pub days: u32,
    pub automatic: bool,
    pub can_use_tvod: bool,
}

impl Route {
    pub fn replay_rule(&self, default_days: u32) -> Option<ReplayRule<'_>> {
        if !matches!(
            self.catchup_mode.as_str(),
            "" | "default" | "append" | "shift"
        ) {
            return None;
        }
        let automatic = self.catchup.is_empty();
        let mut days = self.catchup_days;
        let mut can_use_tvod = false;
        if automatic {
            let url = url::Url::parse(&self.url).ok()?;
            if !matches!(url.scheme(), "http" | "https" | "rtsp") || self.catchup_mode == "shift" {
                return None;
            }
            // Match a path segment only, not a hostname, query parameter or partial name.
            let segment = url
                .path_segments()?
                .find(|s| s.eq_ignore_ascii_case("PLTV") || s.eq_ignore_ascii_case("TVOD"))?;
            can_use_tvod = segment.eq_ignore_ascii_case("PLTV");
            if days == 0 {
                days = default_days;
            }
        }
        (days > 0).then_some(ReplayRule {
            route: self,
            days,
            automatic,
            can_use_tvod,
        })
    }
}

fn compact(d: OffsetDateTime) -> String {
    format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}",
        d.year(),
        d.month() as u8,
        d.day(),
        d.hour(),
        d.minute(),
        d.second()
    )
}

fn append_query(address: &str, query: &str, tvod: bool) -> Result<String, String> {
    let mut url = url::Url::parse(address).map_err(|_| "回看地址格式错误")?;
    if tvod {
        let mut parts: Vec<_> = url.path().split('/').collect();
        if let Some(segment) = parts.iter_mut().find(|s| s.eq_ignore_ascii_case("PLTV")) {
            *segment = "TVOD";
        }
        let path = parts.join("/");
        url.set_path(&path);
    }
    // Do not re-encode signed query values or append behind a fragment.
    let mut params: Vec<_> = url
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|v| !v.is_empty())
        .filter(|v| {
            !(query.starts_with("playseek=")
                && v.split('=')
                    .next()
                    .unwrap_or_default()
                    .eq_ignore_ascii_case("playseek"))
        })
        .collect();
    params.push(query);
    let combined = params.join("&");
    url.set_query(Some(&combined));
    Ok(url.into())
}

impl ReplayRule<'_> {
    pub fn url(
        &self,
        p: &Programme,
        now: i64,
        offset_minutes: i32,
        timezone_minutes: i32,
        tvod: bool,
    ) -> Result<String, String> {
        if p.start >= p.end || p.end > now {
            return Err("请选择已经播完的时间段".into());
        }
        if p.start < now.saturating_sub(i64::from(self.days) * 86400) {
            return Err("节目已超出服务商回看期限".into());
        }
        let offset = i64::from(offset_minutes) * 60;
        let zone = UtcOffset::from_whole_seconds(timezone_minutes.saturating_mul(60))
            .map_err(|_| "回看时区无效")?;
        let local = |stamp: i64| {
            OffsetDateTime::from_unix_timestamp(stamp.saturating_add(offset))
                .ok()
                .and_then(|d| d.checked_to_offset(zone))
                .ok_or("节目日期无效")
        };
        let dt = local(p.start)?;
        let de = local(p.end)?;
        if self.automatic {
            let query = format!("playseek={}-{}", compact(dt), compact(de));
            return append_query(&self.route.url, &query, tvod && self.can_use_tvod);
        }
        expand_template(self.route, dt, de, now)
    }
}

pub fn replay_url(
    route: &Route,
    p: &Programme,
    now: i64,
    offset_minutes: i32,
    timezone_minutes: i32,
) -> Result<String, String> {
    route
        .replay_rule(7)
        .ok_or("此线路未提供可用的回看信息")?
        .url(p, now, offset_minutes, timezone_minutes, false)
}

fn expand_template(
    route: &Route,
    dt: OffsetDateTime,
    de: OffsetDateTime,
    now: i64,
) -> Result<String, String> {
    let start = dt.unix_timestamp();
    let end = de.unix_timestamp();
    let mut target = route.catchup.clone();
    let mut tags = vec![
        ("utc".into(), start.to_string()),
        ("start".into(), start.to_string()),
        ("end".into(), end.to_string()),
        ("utcend".into(), end.to_string()),
        ("duration".into(), (end - start).to_string()),
        ("lutc".into(), now.to_string()),
        ("offset".into(), (now - start).to_string()),
        ("minutes".into(), ((end - start + 59) / 60).to_string()),
    ];
    for (key, utc_key, d) in [("b", "utc", dt), ("e", "utcend", de)] {
        let utc = compact(d.to_offset(UtcOffset::UTC));
        tags.push((format!("({key})yyyyMMddHHmmss"), compact(d)));
        tags.push((format!("({key})yyyyMMddHHmmss:utc"), utc.clone()));
        tags.push((format!("({key})timestamp"), d.unix_timestamp().to_string()));
        tags.push((format!("{utc_key}:YmdHMS"), utc));
    }
    for (suffix, d) in [("", dt), ("end", de)] {
        for (key, val) in [
            ("Y", format!("{:04}", d.year())),
            ("m", format!("{:02}", d.month() as u8)),
            ("d", format!("{:02}", d.day())),
            ("H", format!("{:02}", d.hour())),
            ("M", format!("{:02}", d.minute())),
            ("S", format!("{:02}", d.second())),
        ] {
            tags.push((format!("{key}{suffix}"), val));
        }
    }
    for (key, val) in tags {
        target = target
            .replace(&format!("${{{key}}}"), &val)
            .replace(&format!("{{{key}}}"), &val);
    }
    if target.contains(['{', '}']) {
        return Err("服务商回看模板包含不支持的占位符".into());
    }
    let url = if target.starts_with(['?', '&']) {
        append_query(&route.url, &target[1..], false)?
    } else if target.starts_with("playseek=") {
        append_query(&route.url, &target, false)?
    } else {
        url::Url::parse(&route.url)
            .and_then(|u| u.join(&target))
            .map_err(|_| "回看地址格式错误")?
            .to_string()
    };
    let parsed = url::Url::parse(&url).map_err(|_| "回看地址格式错误")?;
    if !matches!(parsed.scheme(), "http" | "https" | "rtsp") {
        return Err("回看须使用 HTTP(S) 或 RTSP 地址".into());
    }
    Ok(url)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xml_timezone_entities_and_icons() {
        let g=parse_xmltv(br#"<tv><channel id="one"><display-name>CCTV-1</display-name><icon src="https://a.test/logo.png"/></channel><programme channel="one" start="20261229190000 +0800" stop="20261229200000 +0800"><title>A &amp; B</title><desc><![CDATA[plain <text>]]></desc></programme></tv>"#,28800).unwrap();
        assert_eq!(g.programmes["one"][0].title, "A & B");
        assert_eq!(
            timestamp("20261229190000 +0800", 0).unwrap(),
            timestamp("20261229110000 Z", 0).unwrap()
        );
        assert_eq!(g.channels["one"].icon, "https://a.test/logo.png");
    }
    #[test]
    fn exact_xmltv_name_resolves_quality_collision_but_never_a_duplicate() {
        let xml = r#"<tv>
          <channel id="hd"><display-name>城市卫视</display-name><display-name>同名</display-name></channel>
          <channel id="uhd"><display-name>城市卫视4K</display-name><display-name>城市卫视超高清</display-name><display-name>同名</display-name></channel>
          <programme channel="hd" start="20261229190000 +0800" stop="20261229200000 +0800"><title>晚间新闻</title></programme>
        </tv>"#;
        let guide = parse_xmltv(xml.as_bytes(), 0).unwrap();
        let mut c = crate::parse_playlist("城市卫视,rtsp://test.invalid/PLTV/1", "", "test")
            .unwrap()
            .remove(0);
        assert_eq!(guide.rows_for(&c)[0].title, "晚间新闻");
        c.name = "城市卫视超高清".into();
        assert_eq!(guide.key_for(&c).as_deref(), Some("uhd"));
        c.name = "同名".into();
        assert!(guide.key_for(&c).is_none());
        c.epg_id = "hd".into();
        assert_eq!(guide.key_for(&c).as_deref(), Some("hd"));
    }
    #[test]
    fn replay_window_and_query() {
        let r = Route {
            id: String::new(),
            url: "https://a.test/live?token=keep".into(),
            headers: Default::default(),
            catchup: "?s=${utc}&e={utcend}&d={duration}".into(),
            catchup_mode: "append".into(),
            catchup_days: 2,
        };
        let p = Programme {
            start: 1000,
            end: 1100,
            title: "p".into(),
            description: String::new(),
        };
        assert_eq!(
            replay_url(&r, &p, 1200, 0, 480).unwrap(),
            "https://a.test/live?token=keep&s=1000&e=1100&d=100"
        );
        assert!(replay_url(&r, &p, 1050, 0, 480).is_err());
        assert!(replay_url(&r, &p, 200000, 0, 480).is_err());
    }
    #[test]
    fn cached_pltv_seven_day_window_and_tvod_variant() {
        let r = Route {
            url: "https://test.invalid/PLTV/88888888/224/1/1.m3u8?auth=a%2Bb&playseek=old#keep"
                .into(),
            ..Default::default()
        };
        let start = timestamp("20261231235900 +0800", 0).unwrap();
        let p = Programme {
            start,
            end: start + 3600,
            title: String::new(),
            description: String::new(),
        };
        let now = start + 7 * 86400;
        let rule = r.replay_rule(7).unwrap();
        assert!(rule.automatic && rule.can_use_tvod);
        assert_eq!(rule.url(&p, now, 0, 480, false).unwrap(), "https://test.invalid/PLTV/88888888/224/1/1.m3u8?auth=a%2Bb&playseek=20261231235900-20270101005900#keep");
        assert_eq!(rule.url(&p, now, 1, 480, true).unwrap(), "https://test.invalid/TVOD/88888888/224/1/1.m3u8?auth=a%2Bb&playseek=20270101000000-20270101010000#keep");
        assert!(r.url.contains("/PLTV/") && r.url.contains("playseek=old"));
        assert!(rule.url(&p, now + 1, 0, 480, false).is_err());
        assert!(rule.url(&p, p.end - 1, 0, 480, false).is_err());
        assert!(r
            .replay_rule(3)
            .unwrap()
            .url(&p, now, 0, 480, false)
            .is_err());
        assert!(r.replay_rule(0).is_none());
    }
    #[test]
    fn rtsp_replay_keeps_the_live_route_and_its_encoded_query() {
        let live = "rtsp://tv.invalid/PLTV/1/2/3/4_1.smil?zoneoffset=8&key=a%2Bb%3D";
        let rows = crate::parse_playlist(&format!("#EXTM3U\n#EXTINF:-1,Test\n{live}"), "", "test")
            .unwrap();
        let route = &rows[0].routes[0];
        let rule = route.replay_rule(7).unwrap();
        let p = Programme {
            start: 0,
            end: 600,
            title: String::new(),
            description: String::new(),
        };
        let expected = format!("{live}&playseek=19700101080000-19700101081000");
        assert_eq!(rule.url(&p, 600, 0, 480, false).unwrap(), expected);
        assert_eq!(
            rule.url(&p, 600, 0, 480, true).unwrap(),
            expected.replace("/PLTV/", "/TVOD/")
        );
        assert_eq!(route.url, live);
        assert!(route.replay_rule(0).is_none());
        let explicit = Route {
            catchup: "?start={utc}&length={duration}".into(),
            catchup_days: 1,
            ..route.clone()
        };
        assert_eq!(
            replay_url(&explicit, &p, 600, 0, 480).unwrap(),
            format!("{live}&start=0&length=600")
        );
    }
    #[test]
    fn automatic_rule_is_limited_to_the_expected_paths_and_respects_opt_out() {
        for address in [
            "https://pltv.test/live?type=/PLTV/",
            "https://x.test/NotPLTV/live",
            "rtsp://x.test/live?type=/PLTV/",
            "udp://x.test/PLTV/live",
        ] {
            assert!(Route {
                url: address.into(),
                ..Default::default()
            }
            .replay_rule(7)
            .is_none());
        }
        for meta in ["catchup=none", "catchup-days='0'", "catchup=\"off\""] {
            let body = format!("#EXTM3U\n#EXTINF:-1 {meta},Test\nhttps://x.test/PLTV/1");
            let rows = crate::parse_playlist(&body, "", "test").unwrap();
            assert!(rows[0].routes[0].replay_rule(7).is_none());
        }
        let r = Route {
            url: "https://x.test/tvod/1".into(),
            catchup_days: 2,
            ..Default::default()
        };
        assert_eq!(r.replay_rule(7).unwrap().days, 2);
        assert!(!r.replay_rule(7).unwrap().can_use_tvod);
    }
    #[test]
    fn provider_rule_wins_and_formats_local_utc_and_epoch() {
        let body = r#"#EXTM3U catchup="append" catchup-days=3
#EXTINF:-1 catchup-source='?b=${(b)yyyyMMddHHmmss}&e=${(e)yyyyMMddHHmmss}&u=${(b)yyyyMMddHHmmss:utc}&v={utcend:YmdHMS}&t=${(b)timestamp}',A
https://x.test/PLTV/live"#;
        let rows = crate::parse_playlist(body, "", "test").unwrap();
        let rule = rows[0].routes[0].replay_rule(7).unwrap();
        assert!(!rule.automatic);
        assert_eq!(rule.days, 3);
        let p = Programme {
            start: 0,
            end: 65,
            title: String::new(),
            description: String::new(),
        };
        assert_eq!(rule.url(&p,65,0,480,true).unwrap(),"https://x.test/PLTV/live?b=19700101080000&e=19700101080105&u=19700101000000&v=19700101000105&t=0");
    }
    #[test]
    fn reject_dtd_and_bad_dates() {
        assert!(parse_xmltv(b"<!DOCTYPE tv><tv/>", 0).is_err());
        assert!(parse_xmltv(b"<!DOCTYPE tv [<!ENTITY x 'test'>]><tv/>", 0).is_err());
        assert!(timestamp("20260230120000 +0800", 0).is_err());
    }
}
