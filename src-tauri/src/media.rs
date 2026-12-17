//! What is inside a media file, whether this machine can play it, and
//! converting it when it can't. (Filled in by the formats batch.)

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::state::Clip;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfo {
    #[serde(default)]
    pub judged: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertJob {
    pub clip: String,
}

pub fn apply_decode(_clip: &mut Clip, _w: u32, _h: u32, _has_audio: Option<bool>) {}
pub fn probe_pending(_app: AppHandle) {}
pub fn convert(_app: AppHandle, _id: String, _mode: String) {}
pub fn cancel_convert(_app: &AppHandle) {}
