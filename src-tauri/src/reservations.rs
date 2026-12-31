use crate::{features::now, storage, Shared};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::State;

const FILE: &str = "reservations.json";
static FILE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Deserialize)]
pub struct Change {
    source: String,
    id: String,
    start: i64,
    cancel: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Reservation {
    source: String,
    id: String,
    start: i64,
    end: i64,
    channel: String,
    title: String,
}

fn lookup(state: &Shared, change: &Change, clock: i64) -> Result<Reservation, String> {
    let model = state.model.lock().map_err(|_| "频道不可用")?;
    let guide = state.features.guide.lock().map_err(|_| "节目单不可用")?;
    if change.source != guide.source_id {
        return Err("直播源已更换，请重新选择节目".into());
    }
    let channel = model
        .catalog
        .channels
        .iter()
        .find(|c| c.id == change.id)
        .ok_or("频道已移除")?;
    let p = guide
        .rows_for(channel)
        .iter()
        .find(|p| p.start == change.start)
        .ok_or("节目单已变更，请重新选择节目")?;
    if p.start <= clock {
        return Err("节目已开始，请直接观看直播".into());
    }
    Ok(Reservation {
        source: change.source.clone(),
        id: channel.id.clone(),
        channel: channel.name.clone(),
        start: p.start,
        end: p.end,
        title: p.title.clone(),
    })
}

// Only store guide metadata. Resolve the actual route from the selected source on click.
#[tauri::command(async)]
pub fn programme_reservations(
    state: State<'_, Shared>,
    change: Option<Change>,
) -> Result<Vec<Reservation>, String> {
    let _guard = FILE_LOCK.lock().map_err(|_| "节目预约不可用")?;
    let dir = &state.features.dir;
    let mut items: Vec<Reservation> = storage::load_value(dir, FILE)?;
    let before = items.len();
    let clock = now();
    items.retain(|r| r.end > clock && r.start > clock - 60);
    if let Some(change) = &change {
        items.retain(|r| {
            !(r.source == change.source && r.id == change.id && r.start == change.start)
        });
        if !change.cancel {
            items.push(lookup(&state, change, clock)?);
            items.sort_by_key(|r| r.start);
        }
    }
    if change.is_some() || before != items.len() {
        storage::save_value(dir, FILE, &items)?;
    }
    Ok(items)
}
