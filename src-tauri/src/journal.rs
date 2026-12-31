use crate::{storage, Shared};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::State;
static LOCK: Mutex<()> = Mutex::new(());
#[derive(Clone, Serialize, Deserialize)]
pub struct Row {
    pub timestamp: i64,
    pub channel: String,
    pub position: f64,
    pub original: String,
    pub translation: String,
}
pub fn append(state: &Shared, row: Row) {
    let Ok(_guard) = LOCK.lock() else {
        return;
    };
    let dir = state.features.dir.join("journal");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    };
    let name = format!("day-{}.json", row.timestamp / 86400);
    let Ok(mut rows) = storage::load_value::<Vec<Row>>(&dir, &name) else {
        return;
    };
    rows.push(row);
    if rows.len() > 2000 {
        rows.drain(..rows.len() - 2000);
    }
    let _ = storage::save_value(&dir, &name, &rows);
}
fn read(state: &Shared) -> Result<Vec<Row>, String> {
    let _guard = LOCK.lock().map_err(|_| "记录忙")?;
    let dir = state.features.dir.join("journal");
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths = std::fs::read_dir(&dir)
        .map_err(|_| "记录目录无法读取")?
        .filter_map(Result::ok)
        .map(|p| p.path())
        .filter(|p| p.extension().is_some_and(|s| s == "json"))
        .collect::<Vec<_>>();
    paths.sort();
    paths.reverse();
    let mut rows = Vec::new();
    for p in paths.into_iter().take(30) {
        let name = p.file_name().unwrap().to_string_lossy();
        let mut day = storage::load_value::<Vec<Row>>(&dir, &name)?;
        day.reverse();
        rows.extend(day);
        if rows.len() >= 5000 {
            rows.truncate(5000);
            break;
        }
    }
    Ok(rows)
}
#[tauri::command]
pub fn get_journal(state: State<'_, Shared>) -> Result<Vec<Row>, String> {
    read(&state)
}
#[tauri::command]
pub async fn export_journal(state: State<'_, Shared>) -> Result<Option<String>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let rows = read(&state)?;
        let Some(path) = rfd::FileDialog::new()
            .set_file_name("VVU3-双语记录.txt")
            .save_file()
        else {
            return Ok(None);
        };
        let text = rows
            .iter()
            .rev()
            .map(|r| {
                format!(
                    "[{}] {} ({:.1}s)\n{}\n{}\n",
                    r.timestamp, r.channel, r.position, r.original, r.translation
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, text).map_err(|_| "导出失败")?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|_| "导出失败")?
}
