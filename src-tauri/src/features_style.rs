// Standalone playback example: only style fields used by player.rs.
#[derive(Default)]
pub struct Settings {
    pub subtitle_height: u32,
    pub subtitle_width: u32,
    pub subtitle_size: u32,
    pub subtitle_original_size: Option<u32>,
    pub subtitle_font: String,
    pub subtitle_original_font: String,
    pub subtitle_margin: u32,
    pub subtitle_align: String,
    pub subtitle_position: String,
    pub subtitle_original_color: String,
    pub subtitle_color: String,
    pub subtitle_order: String,
}
