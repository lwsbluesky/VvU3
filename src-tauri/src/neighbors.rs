//! Opt-in live neighbours. Standbys are private to the current catalogue and
//! session; they never participate in multi-view, captions, guide or history.
use crate::{
    multi::{self, Pane},
    player::{Playback, Player},
    AppState, Model, Shared, Station,
};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use tauri::State;
use vvu3_core::SessionKey;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Off,
    Direction,
    Both,
}
impl Mode {
    fn targets(self, current: &str, ids: Vec<String>) -> Vec<String> {
        let limit = match self {
            Self::Off => 0,
            Self::Direction => 1,
            Self::Both => 2,
        };
        let mut result = Vec::new();
        for id in ids.into_iter().take(2) {
            if !id.is_empty() && id != current && !result.contains(&id) && result.len() < limit {
                result.push(id);
            }
        }
        result
    }
}

struct Slot {
    pane: Pane,
    started: Instant,
}
impl Slot {
    fn id(&self) -> &str {
        self.pane.station.as_ref().map_or("", |s| &s.channel.id)
    }
    fn retire(mut self) {
        // Stop fetching before spending the budget on another channel. libmpv
        // teardown can wait for a driver; do not make a tune wait for that.
        let _ = self.pane.player.control("stop", 0.0);
        tauri::async_runtime::spawn_blocking(move || {
            let video = self.pane.video;
            drop(self);
            multi::close_window(video);
        });
    }
}

#[derive(Serialize)]
pub struct View {
    mode: Mode,
    planned: Vec<String>,
    ready: Vec<String>,
    loading: usize,
    hit: bool,
}
#[derive(Default)]
pub struct Cache {
    mode: Mode,
    revision: u64,
    slots: Vec<Slot>,
    // Includes failed opens. Never loop on an unavailable or connection-limited
    // station on every UI poll. A new selection or filter may try it again.
    attempted: Vec<String>,
    hit: Option<SessionKey>,
    retry_after: Option<Instant>,
}
fn stable(p: &Playback) -> bool {
    p.phase == "playing" && !p.paused && !p.buffering && !p.ended && p.error.is_none()
}
impl Cache {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            ..Self::default()
        }
    }
    pub fn configure(&mut self, mode: Mode) {
        self.clear();
        self.mode = mode;
        self.retry_after = None;
    }
    pub fn clear(&mut self) {
        self.revision += 1;
        self.attempted.clear();
        for slot in self.slots.drain(..) {
            slot.retire();
        }
    }
    pub fn observe(&mut self, main: &Playback, session: SessionKey) -> View {
        let mut ready = Vec::new();
        if !stable(main) && !self.attempted.is_empty() {
            if main.buffering {
                self.retry_after = Some(Instant::now() + Duration::from_secs(10));
            }
            self.clear();
        }
        for i in (0..self.slots.len()).rev() {
            let slot = &mut self.slots[i];
            let status = slot.pane.player.status();
            if status.muted && stable(&status) {
                ready.push(slot.id().to_owned());
            } else if !status.muted
                || status.ended
                || status.error.is_some()
                || !slot.pane.player.has_media()
                || slot.started.elapsed() > Duration::from_secs(15)
            {
                self.slots.swap_remove(i).retire();
            }
        }
        View {
            mode: self.mode,
            planned: self.attempted.clone(),
            loading: self.slots.len() - ready.len(),
            ready,
            hit: self.hit == Some(session),
        }
    }
    fn plan(&mut self, current: &str, ids: Vec<String>) -> Vec<String> {
        let targets = self.mode.targets(current, ids);
        if targets == self.attempted {
            return Vec::new();
        }
        self.revision += 1;
        for i in (0..self.slots.len()).rev() {
            if !targets.iter().any(|id| id == self.slots[i].id()) {
                self.slots.swap_remove(i).retire();
            }
        }
        self.attempted = targets;
        self.attempted
            .iter()
            .filter(|id| !self.slots.iter().any(|s| s.id() == **id))
            .cloned()
            .collect()
    }
}

fn live(m: &Model) -> bool {
    !m.audio_only
        && !m.source.is_empty()
        && m.neighbors.mode != Mode::Off
        && m.playing.as_ref().is_some_and(|s| {
            s.source == m.source
                && s.archive.is_none()
                && m.catalog.current.as_ref() == Some(&s.channel.id)
        })
}
fn eligible(state: &AppState, m: &mut Model, session: SessionKey) -> bool {
    m.key == session
        && live(m)
        && !m.neighbors.retry_after.is_some_and(|t| t > Instant::now())
        && state.multi.0.lock().is_ok_and(|panes| panes.is_empty())
        && m.player.as_mut().is_some_and(|p| stable(&p.status()))
}

// The UI knows the filtered order. Only the native catalogue supplies URLs,
// headers, source identity and the hard limit on extra connections.
#[tauri::command]
pub async fn sync_neighbors(
    state: State<'_, Shared>,
    window: tauri::Window,
    session: SessionKey,
    source_id: String,
    current: String,
    ids: Vec<String>,
) -> Result<(), String> {
    let (revision, dll, stations) = {
        let mut m = state.model.lock().map_err(|_| "播放不可用")?;
        if m.source != source_id
            || m.catalog.current.as_ref() != Some(&current)
            || !eligible(&state, &mut m, session)
        {
            return Ok(());
        }
        let ids = m.neighbors.plan(&current, ids);
        if ids.is_empty() {
            return Ok(());
        }
        let stations = ids
            .iter()
            .filter_map(|id| {
                let c = m.catalog.channels.iter().find(|c| &c.id == id)?;
                // A Portal link is an interactive authorization, not a direct stream.
                vvu3_core::valid_url(&c.routes.first()?.url).then(|| m.station(c))
            })
            .collect::<Vec<_>>();
        (m.neighbors.revision, m.player_path.clone(), stations)
    };
    for station in stations {
        // Never wait for the main thread or initialize a decoder while holding
        // the model. Re-check the plan before opening *any* network connection.
        let video =
            crate::desktop::on_main(window.clone(), |w| crate::desktop::create_video(&w)).await?;
        let shared = state.inner().clone();
        let path = dll.clone();
        let loaded = tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
            let mut player = Player::new(&path, video)?;
            player.set_property("mute", "yes")?;
            let mut m = shared.model.lock().map_err(|_| "播放不可用")?;
            if m.neighbors.revision != revision || !eligible(&shared, &mut m, session) {
                return Err("预缓存计划已变更".into());
            }
            player.load(&station.channel.routes[0])?;
            m.neighbors.slots.push(Slot {
                pane: Pane {
                    player,
                    video,
                    station: Some(station),
                },
                started: Instant::now(),
            });
            Ok(())
        })
        .await;
        if !matches!(loaded, Ok(Ok(()))) {
            multi::close_window(video);
        }
    }
    Ok(())
}

// A click, shortcut and next/previous button all pass through tune. A miss
// must take exactly the ordinary path, including route/portal resolution.
pub fn promote(state: &AppState, m: &mut Model, target: &Station) -> bool {
    if target.route != 0 || target.source != m.source || !live(m) {
        return false;
    }
    let Some(i) = m
        .neighbors
        .slots
        .iter()
        .position(|s| s.id() == target.channel.id)
    else {
        return false;
    };
    if !eligible(state, m, m.key) {
        return false;
    }
    let mut slot = m.neighbors.slots.swap_remove(i);
    // The previous main may have been playing across a metadata refresh.
    // Always take subtitle consent and the full route list from today's catalogue.
    slot.pane.station = Some(target.clone());
    let previous_was_live = m.key.epoch == 0;
    let pb = slot.pane.player.status();
    if !pb.muted || !stable(&pb) || multi::handover(state, m, &mut slot.pane).is_err() {
        slot.retire();
        return false;
    }
    // The former main is no longer part of normal layout. Hide it even if
    // the WebView has not yet requested the new main window's placement.
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindowAsync, SW_HIDE};
        ShowWindowAsync(slot.pane.video as _, SW_HIDE);
    }
    m.neighbors.hit = Some(m.key);
    m.neighbors.revision += 1;
    // Reuse the previous live station for immediate reversal, but never a
    // non-default route or a station whose playlist changed underneath it.
    let keep = previous_was_live
        && m.neighbors.mode == Mode::Both
        && slot.pane.station.as_ref().is_some_and(|old| {
            old.route == 0
                && old.channel.routes.first().is_some_and(|r| {
                    vvu3_core::valid_url(&r.url)
                        && m.catalog
                            .channels
                            .iter()
                            .find(|c| c.id == old.channel.id)
                            .and_then(|c| c.routes.first())
                            .is_some_and(|next| r.url == next.url && r.headers == next.headers)
                })
        });
    if keep {
        slot.started = Instant::now();
        m.neighbors.slots.push(slot);
    } else {
        slot.retire();
    }
    m.neighbors.attempted = m
        .neighbors
        .slots
        .iter()
        .map(|s| s.id().to_owned())
        .collect();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_profiles_default_off_and_unbounded_modes_are_rejected() {
        let old: crate::sources::Profile = serde_json::from_str("{}").unwrap();
        assert_eq!(old.neighbor_mode, Mode::Off);
        assert!(serde_json::from_str::<Mode>(r#""unlimited""#).is_err());
        assert_eq!(serde_json::to_string(&Mode::Both).unwrap(), r#""both""#);
    }
    #[test]
    fn policy_limits_and_deduplicates_browser_hints() {
        let hints = || vec!["c".into(), "a".into(), "d".into()];
        assert!(Mode::Off.targets("b", hints()).is_empty());
        assert_eq!(Mode::Direction.targets("b", hints()), ["c"]);
        assert_eq!(Mode::Both.targets("b", hints()), ["c", "a"]);
        assert_eq!(Mode::Both.targets("b", vec!["a".into(), "a".into()]), ["a"]);
        assert!(Mode::Both.targets("b", vec!["b".into()]).is_empty());
    }
    #[test]
    fn failed_opens_do_not_loop_and_disabling_invalidates_pending_work() {
        let mut cache = Cache::new(Mode::Both);
        let hints = || vec!["c".into(), "a".into()];
        assert_eq!(cache.plan("b", hints()), ["c", "a"]);
        let revision = cache.revision;
        assert!(cache.plan("b", hints()).is_empty());
        cache.configure(Mode::Off);
        assert_ne!(revision, cache.revision);
        assert!(cache.plan("b", hints()).is_empty());
    }
    #[test]
    fn a_stalled_primary_suspends_background_connections() {
        let mut cache = Cache::new(Mode::Both);
        cache.plan("b", vec!["a".into()]);
        let mut pb = Playback {
            phase: "playing".into(),
            ..Default::default()
        };
        assert!(stable(&pb));
        pb.buffering = true;
        cache.observe(&pb, SessionKey::default());
        assert!(cache.attempted.is_empty() && cache.retry_after.is_some());
        pb.buffering = false;
        pb.paused = true;
        assert!(!stable(&pb));
    }
}
