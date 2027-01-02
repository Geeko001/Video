//! Deterministic project format migration chain (v0 -> v1).
//!
//! Version 0 projects were plain JSON documents that could omit header fields,
//! use lowercase setting names, or number IDs per entity type instead of from a
//! single project-wide allocator. Migration normalizes them into a version-1
//! [`opencut_core::model::Project`] and validates the result. Future versions
//! are always rejected with an actionable message.

use crate::errors::invalid;
use crate::validate::validate;
use opencut_core::config::{APP_NAME, FORMAT_VERSION, MIN_FORMAT_VERSION};
use opencut_core::error::{CoreError, ErrorCode};
use opencut_core::model::Project;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// Supported migration steps, in order. The last entry is [`FORMAT_VERSION`].
pub const MIGRATION_CHAIN: &[u32] = &[0, 1];

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    if a == 0 { 1 } else { a }
}

fn reduce(num: u32, den: u32) -> (u32, u32) {
    if den == 0 {
        return (30, 1);
    }
    let g = gcd_u32(num, den);
    (num / g, den / g)
}

/// Migrates any recognized project JSON value to a valid version-1 [`Project`].
pub fn migrate(value: Value) -> Result<Project, CoreError> {
    let obj = value.as_object().ok_or_else(|| {
        invalid("A project file must contain a JSON object at its root.")
    })?;

    let version = match obj.get("format_version").or_else(|| obj.get("version")) {
        None => MIN_FORMAT_VERSION,
        Some(v) => v.as_u64().ok_or_else(|| {
            invalid("The project format version is not a non-negative whole number.")
        })? as u32,
    };

    if version > FORMAT_VERSION {
        return Err(CoreError::new(
            ErrorCode::FormatVersion,
            format!(
                "This project uses format version {}, which is newer than the version {} supported by this build of OpenCut.",
                version, FORMAT_VERSION
            ),
            "Update OpenCut to the latest version before opening this file. Your project file has not been modified.",
        ));
    }
    if !MIGRATION_CHAIN.contains(&version) {
        return Err(CoreError::new(
            ErrorCode::FormatVersion,
            format!("Project format version {} is not supported by this build.", version),
            "Update OpenCut or export the project from the application that created it.",
        ));
    }

    let mut current = value;
    // Explicit version chain: apply every step from `version` up to FORMAT_VERSION.
    for from in version..FORMAT_VERSION {
        current = match from {
            0 => v0_to_v1(current)?,
            _ => {
                return Err(CoreError::new(
                    ErrorCode::FormatVersion,
                    format!("No migration step exists from format version {} to {}.", from, from + 1),
                    "Update OpenCut to a version that supports this project file.",
                ));
            }
        };
    }

    current
        .as_object_mut()
        .ok_or_else(|| invalid("The migrated project is not a JSON object."))?
        .insert("format_version".to_string(), json!(FORMAT_VERSION));

    let project: Project = serde_json::from_value(current).map_err(|e| {
        CoreError::with_detail(
            ErrorCode::InvalidInput,
            "The project data does not match the expected v1 project structure.",
            "Restore a backup (.bak1, .bak2 or .bak3), or repair the damaged fields and try again.",
            e.to_string(),
        )
    })?;
    validate(&project)?;
    Ok(project)
}

fn get_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str)
}

fn get_u64(obj: &Map<String, Value>, key: &str) -> Option<u64> {
    obj.get(key).and_then(Value::as_u64)
}

fn str_or(obj: &Map<String, Value>, key: &str, default: &str) -> String {
    get_str(obj, key).unwrap_or(default).to_string()
}

fn u64_or(obj: &Map<String, Value>, key: &str, default: u64) -> u64 {
    get_u64(obj, key).unwrap_or(default)
}

fn bool_or(obj: &Map<String, Value>, key: &str, default: bool) -> bool {
    obj.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn u32_or(obj: &Map<String, Value>, key: &str, default: u32) -> u32 {
    get_u64(obj, key)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(default)
}

fn obj_field<'a>(
    obj: &'a mut Map<String, Value>,
    key: &str,
) -> Result<&'a mut Map<String, Value>, CoreError> {
    let entry = obj
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    entry
        .as_object_mut()
        .ok_or_else(|| invalid("A legacy project field is not a JSON object."))
}

fn array_field<'a>(
    obj: &'a mut Map<String, Value>,
    key: &str,
) -> Result<&'a mut Vec<Value>, CoreError> {
    let entry = obj
        .entry(key.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    if !entry.is_array() {
        *entry = Value::Array(Vec::new());
    }
    entry
        .as_array_mut()
        .ok_or_else(|| invalid("A legacy project field is not a JSON array."))
}

/// Converts a v0 frame-rate representation (integer, decimal, "num/den", or
/// `{num, den}`) into a reduced v1 rational object. Integer-only denominators
/// are used for decimals so the model stays free of floats.
fn fps_from_value(v: Option<&Value>) -> Value {
    let pair = match v {
        Some(Value::Object(o)) => {
            let num = o
                .get("num")
                .or_else(|| o.get("numerator"))
                .and_then(Value::as_u64)
                .unwrap_or(30);
            let den = o
                .get("den")
                .or_else(|| o.get("denominator"))
                .and_then(Value::as_u64)
                .unwrap_or(1);
            (u32::try_from(num).unwrap_or(30), u32::try_from(den).unwrap_or(1))
        }
        Some(Value::String(s)) => {
            if let Some((n, d)) = s.split_once('/') {
                (
                    n.trim().parse::<u32>().unwrap_or(30),
                    d.trim().parse::<u32>().unwrap_or(1),
                )
            } else {
                (s.trim().parse::<u32>().unwrap_or(30), 1)
            }
        }
        Some(Value::Number(n)) => {
            if let Some(int) = n.as_u64() {
                (u32::try_from(int).unwrap_or(30), 1)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f > 0.0 && f <= 1_000_000.0 {
                    let scaled = (f * 1000.0).round() as u64;
                    (u32::try_from(scaled).unwrap_or(30_000), 1000)
                } else {
                    (30, 1)
                }
            } else {
                (30, 1)
            }
        }
        _ => (30, 1),
    };
    let (num, den) = reduce(pair.0.max(1), pair.1.max(1));
    json!({ "num": num, "den": den })
}

fn normalize_renderer(value: Option<&str>) -> &'static str {
    match value.unwrap_or("auto").to_ascii_lowercase().as_str() {
        "gpu" | "hardware" => "Gpu",
        "cpu" | "software" => "Cpu",
        _ => "Auto",
    }
}

fn normalize_dropped_frame_policy(value: Option<&str>) -> &'static str {
    match value.unwrap_or("drop").to_ascii_lowercase().as_str() {
        "wait" | "waitforframe" | "wait_for_frame" => "WaitForFrame",
        _ => "DropFrames",
    }
}

fn normalize_ui_mode(value: Option<&str>) -> &'static str {
    match value.unwrap_or("premiere").to_ascii_lowercase().as_str() {
        "filmstrip" => "Filmstrip",
        _ => "Premiere",
    }
}

/// Tracks globally unique ID allocation during a v0 -> v1 conversion.
struct IdAllocator {
    used: HashSet<u64>,
    next: u64,
    remap: bool,
}

impl IdAllocator {
    fn new(remap: bool) -> Self {
        Self {
            used: HashSet::new(),
            next: 1,
            remap,
        }
    }

    fn alloc(&mut self) -> u64 {
        while self.used.contains(&self.next) {
            self.next = self.next.saturating_add(1);
        }
        let id = self.next;
        self.used.insert(id);
        self.next = self.next.saturating_add(1);
        id
    }

    fn take(&mut self, explicit: Option<u64>) -> u64 {
        if self.remap {
            return self.alloc();
        }
        match explicit {
            Some(id) if id > 0 && id < (1u64 << 40) && self.used.insert(id) => {
                if id >= self.next {
                    self.next = id.saturating_add(1);
                }
                id
            }
            _ => self.alloc(),
        }
    }

    fn next_id(&self) -> u64 {
        self.next
    }
}

fn explicit_id(obj: &Map<String, Value>) -> Option<u64> {
    obj.get("id").and_then(Value::as_u64)
}

/// Collects all explicit numeric IDs in a legacy v0 document.
fn collect_explicit_ids(value: &Value) -> Vec<u64> {
    let mut ids = Vec::new();
    if let Some(obj) = value.as_object() {
        for key in ["id", "next_id"] {
            if let Some(id) = obj.get(key).and_then(Value::as_u64) {
                ids.push(id);
            }
        }
        let mut walk = |node: &Value| match node {
            Value::Object(o) => {
                if let Some(id) = o.get("id").and_then(Value::as_u64) {
                    ids.push(id);
                }
            }
            _ => {}
        };
        if let Some(media) = obj.get("media").and_then(Value::as_array) {
            for item in media {
                walk(item);
            }
        }
        if let Some(seqs) = obj.get("sequences").and_then(Value::as_array) {
            for seq in seqs {
                walk(seq);
                if let Some(tracks) = seq.get("tracks").and_then(Value::as_array) {
                    for track in tracks {
                        walk(track);
                        if let Some(clips) = track.get("clips").and_then(Value::as_array) {
                            for clip in clips {
                                walk(clip);
                                for group in ["keyframes", "nodes"] {
                                    if let Some(arr) =
                                        clip.get(group).and_then(Value::as_array)
                                    {
                                        for item in arr {
                                            walk(item);
                                        }
                                    }
                                }
                                if let Some(nodes) = clip
                                    .get("effects")
                                    .and_then(|e| e.get("nodes"))
                                    .and_then(Value::as_array)
                                {
                                    for node in nodes {
                                        walk(node);
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(markers) = seq.get("markers").and_then(Value::as_array) {
                    for marker in markers {
                        walk(marker);
                    }
                }
            }
        }
    }
    ids
}

fn has_duplicate_ids(value: &Value) -> bool {
    let ids = collect_explicit_ids(value);
    let mut seen = HashSet::new();
    ids.into_iter().any(|id| !seen.insert(id))
}

/// Deterministic v0 -> v1 normalization step.
fn v0_to_v1(value: Value) -> Result<Value, CoreError> {
    let mut doc = value
        .as_object()
        .ok_or_else(|| invalid("A v0 project must be a JSON object."))?
        .clone();

    let name = str_or(&doc, "name", "Untitled");
    let legacy_project_id = str_or(&doc, "id", "");
    let project_id = if legacy_project_id.is_empty() {
        let digest = blake3::hash(format!("opencut-v0-project\0{name}").as_bytes());
        let hex = digest.to_hex().to_string();
        format!("legacy-{}", &hex[..16])
    } else {
        legacy_project_id.clone()
    };

    let top_fps = doc.get("fps").cloned();
    let top_w = u32_or(&doc, "width", 1920);
    let top_h = u32_or(&doc, "height", 1080);
    let top_sr = u32_or(&doc, "sample_rate", 48_000);

    let settings_obj = obj_field(&mut doc, "settings")?;
    let settings = json!({
        "renderer": normalize_renderer(get_str(settings_obj, "renderer")),
        "dropped_frame_policy": normalize_dropped_frame_policy(get_str(settings_obj, "dropped_frame_policy")),
        "autosave_seconds": u32_or(settings_obj, "autosave_seconds", 30).clamp(0, 86_400),
        "ui_mode": normalize_ui_mode(get_str(settings_obj, "ui_mode")),
    });

    // Ensure there is a sequences array even for very old single-track files.
    let has_sequences = doc
        .get("sequences")
        .and_then(Value::as_array)
        .is_some_and(|s| !s.is_empty());
    if !has_sequences {
        let legacy_tracks = doc
            .get("tracks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let legacy_clips = doc
            .get("clips")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let tracks = if legacy_tracks.is_empty() && !legacy_clips.is_empty() {
            vec![json!({
                "name": "Video 1",
                "kind": "Video",
                "clips": legacy_clips,
            })]
        } else {
            legacy_tracks
        };
        doc.insert(
            "sequences".to_string(),
            json!([{
                "name": "Sequence 1",
                "fps": top_fps.clone().map(|f| fps_from_value(Some(&f))).unwrap_or_else(|| fps_from_value(None)),
                "width": top_w,
                "height": top_h,
                "sample_rate": top_sr,
                "tracks": tracks,
                "markers": doc.get("markers").cloned().unwrap_or_else(|| json!([])),
            }]),
        );
    }

    let remap = has_duplicate_ids(&Value::Object(doc.clone()));
    let mut ids = IdAllocator::new(remap);

    // Reserve the project's own ID so entity IDs never collide with it.
    if let Some(pid) = legacy_project_id.parse::<u64>().ok() {
        ids.used.insert(pid);
        if pid >= ids.next {
            ids.next = pid.saturating_add(1);
        }
    }

    let mut media_id_map: HashMap<u64, u64> = HashMap::new();
    {
        let media = array_field(&mut doc, "media")?;
        for item in media.iter_mut() {
            let Some(obj) = item.as_object_mut() else {
                return Err(invalid("A legacy media entry is not a JSON object."));
            };
            let path = get_str(obj, "path")
                .ok_or_else(|| invalid("A legacy media entry is missing its \"path\" field."))?
                .to_string();
            let old_id = explicit_id(obj);
            let new_id = ids.take(old_id);
            if let Some(old) = old_id {
                media_id_map.insert(old, new_id);
            }
            let fps = fps_from_value(obj.get("fps").or(top_fps.as_ref()));
            let w = u32_or(obj, "width", 0);
            let h = u32_or(obj, "height", 0);
            let sr = u32_or(obj, "sample_rate", 48_000);
            let color = obj.get("color").cloned().unwrap_or_else(|| {
                json!({
                    "primaries": -1, "transfer": -1, "matrix": -1,
                    "range": -1, "space": -1, "chroma_location": -1
                })
            });
            let normalized = json!({
                "id": new_id,
                "path": path,
                "fingerprint": str_or(obj, "fingerprint", ""),
                "size_bytes": u64_or(obj, "size_bytes", 0),
                "duration": get_u64(obj, "duration").unwrap_or(0) as i64,
                "fps": fps,
                "width": w,
                "height": h,
                "sample_rate": sr,
                "channels": u32_or(obj, "channels", 2) as u16,
                "color": color,
                "has_video": bool_or(obj, "has_video", w > 0 && h > 0),
                "has_audio": bool_or(obj, "has_audio", sr > 0),
            });
            *obj = normalized
                .as_object()
                .cloned()
                .ok_or_else(|| invalid("A legacy media entry could not be normalized."))?;
        }
    }

    // (legacy id, new global id, sequence index) in deterministic clip order.
    let mut clip_id_occurrences: Vec<(Option<u64>, u64, usize)> = Vec::new();
    let mut edge_maps: Vec<(usize, usize, HashMap<u64, u64>)> = Vec::new();

    let sequences = array_field(&mut doc, "sequences")?.clone();
    for (seq_idx, seq_val) in sequences.iter().enumerate() {
        let mut seq = seq_val
            .as_object()
            .ok_or_else(|| invalid("A legacy sequence is not a JSON object."))?
            .clone();
        let old_seq_id = explicit_id(&seq);
        seq.insert("id".to_string(), json!(ids.take(old_seq_id)));
        seq.insert("name".to_string(), json!(str_or(&seq, "name", "Sequence 1")));
        seq.insert(
            "fps".to_string(),
            fps_from_value(seq.get("fps").or(top_fps.as_ref())),
        );
        seq.insert("width".to_string(), json!(u32_or(&seq, "width", top_w)));
        seq.insert("height".to_string(), json!(u32_or(&seq, "height", top_h)));
        seq.insert(
            "sample_rate".to_string(),
            json!(u32_or(&seq, "sample_rate", top_sr)),
        );

        let markers = array_field(&mut seq, "markers")?;
        for marker in markers.iter_mut() {
            let obj = marker.as_object_mut().ok_or_else(|| {
                invalid("A legacy marker is not a JSON object.")
            })?;
            let old = explicit_id(obj);
            obj.insert("id".to_string(), json!(ids.take(old)));
            obj.insert("time".to_string(), json!(get_u64(obj, "time").unwrap_or(0) as i64));
            obj.insert("label".to_string(), json!(str_or(obj, "label", "")));
        }

        let tracks = array_field(&mut seq, "tracks")?.clone();
        let mut norm_tracks = Vec::new();
        for (track_idx, track_val) in tracks.iter().enumerate() {
            let mut track = track_val
                .as_object()
                .ok_or_else(|| invalid("A legacy track is not a JSON object."))?
                .clone();
            let old_track_id = explicit_id(&track);
            track.insert("id".to_string(), json!(ids.take(old_track_id)));
            track.insert("name".to_string(), json!(str_or(&track, "name", "Track")));
            let kind = match get_str(&track, "kind").unwrap_or("Video").to_ascii_lowercase().as_str() {
                "audio" => "Audio",
                "fx" | "effects" => "Fx",
                _ => "Video",
            };
            track.insert("kind".to_string(), json!(kind));
            track.insert("muted".to_string(), json!(bool_or(&track, "muted", false)));
            track.insert("locked".to_string(), json!(bool_or(&track, "locked", false)));
            track.insert("solo".to_string(), json!(bool_or(&track, "solo", false)));
            track.insert("height_px".to_string(), json!(u32_or(&track, "height_px", 64)));

            let clips = array_field(&mut track, "clips")?.clone();
            let mut norm_clips = Vec::new();
            for clip_val in clips.iter() {
                let mut clip = clip_val
                    .as_object()
                    .ok_or_else(|| invalid("A legacy clip is not a JSON object."))?
                    .clone();
                let old_clip_id = explicit_id(&clip);
                let new_clip_id = ids.take(old_clip_id);
                clip_id_occurrences.push((old_clip_id, new_clip_id, seq_idx));
                clip.insert("id".to_string(), json!(new_clip_id));
                clip.insert("name".to_string(), json!(str_or(&clip, "name", "Clip")));
                clip.insert("start".to_string(), json!(get_u64(&clip, "start").unwrap_or(0) as i64));
                let in_point = get_u64(&clip, "in_point").unwrap_or(0) as i64;
                let out_point = get_u64(&clip, "out_point")
                    .or_else(|| get_u64(&clip, "duration").map(|d| in_point.max(0) as u64 + d))
                    .unwrap_or(in_point.max(0) as u64 + 1) as i64;
                clip.insert("in_point".to_string(), json!(in_point));
                clip.insert("out_point".to_string(), json!(out_point));
                let speed = clip
                    .get("speed")
                    .map(|v| fps_from_value(Some(v)))
                    .unwrap_or_else(|| json!({ "num": 1, "den": 1 }));
                clip.insert("speed".to_string(), speed);
                clip.insert("enabled".to_string(), json!(bool_or(&clip, "enabled", true)));
                clip.insert("color_label".to_string(), json!(u32_or(&clip, "color_label", 0) as u8));

                let keyframes = array_field(&mut clip, "keyframes")?;
                for kf in keyframes.iter_mut() {
                    let obj = kf.as_object_mut().ok_or_else(|| {
                        invalid("A legacy keyframe is not a JSON object.")
                    })?;
                    let old = explicit_id(obj);
                    obj.insert("id".to_string(), json!(ids.take(old)));
                    obj.insert("property".to_string(), json!(str_or(obj, "property", "opacity")));
                    obj.insert("time".to_string(), json!(get_u64(obj, "time").unwrap_or(0) as i64));
                    if !obj.contains_key("value") {
                        obj.insert("value".to_string(), json!({"Integer": 0}));
                    }
                    if !obj.contains_key("interpolation") {
                        obj.insert("interpolation".to_string(), json!("Linear"));
                    }
                }

                // v0 may store effect nodes directly under "nodes" or under "effects".
                let legacy_nodes = clip
                    .get("effects")
                    .and_then(|e| e.get("nodes"))
                    .or_else(|| clip.get("nodes"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let legacy_edges = clip
                    .get("effects")
                    .and_then(|e| e.get("edges"))
                    .or_else(|| clip.get("edges"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut node_id_map = HashMap::new();
                let mut norm_nodes = Vec::new();
                for node_val in legacy_nodes {
                    let mut node = node_val.as_object().cloned().ok_or_else(|| {
                        invalid("A legacy effect node is not a JSON object.")
                    })?;
                    let old_node_id = explicit_id(&node);
                    let new_node_id = ids.take(old_node_id);
                    if let Some(old) = old_node_id {
                        node_id_map.insert(old, new_node_id);
                    }
                    node.insert("id".to_string(), json!(new_node_id));
                    node.insert("kind".to_string(), json!(str_or(&node, "kind", "gain")));
                    node.insert("enabled".to_string(), json!(bool_or(&node, "enabled", true)));
                    let params = array_field(&mut node, "params")?;
                    for param in params.iter_mut() {
                        let obj = param.as_object_mut().ok_or_else(|| {
                            invalid("A legacy effect parameter is not a JSON object.")
                        })?;
                        obj.insert("name".to_string(), json!(str_or(obj, "name", "value")));
                        obj.insert("value".to_string(), json!(get_u64(obj, "value").unwrap_or(0) as i64));
                    }
                    norm_nodes.push(Value::Object(node));
                }
                let mut norm_edges = Vec::new();
                for edge_val in legacy_edges {
                    let edge = edge_val.as_object().ok_or_else(|| {
                        invalid("A legacy effect edge is not a JSON object.")
                    })?;
                    let from = get_u64(edge, "from").unwrap_or(0);
                    let to = get_u64(edge, "to").unwrap_or(0);
                    norm_edges.push(json!({
                        "from": from,
                        "to": to,
                        "from_port": str_or(edge, "from_port", "out"),
                        "to_port": str_or(edge, "to_port", "in"),
                    }));
                }
                clip.insert(
                    "effects".to_string(),
                    json!({ "nodes": norm_nodes, "edges": norm_edges }),
                );
                clip.remove("nodes");
                clip.remove("edges");
                edge_maps.push((seq_idx, track_idx, node_id_map));
                norm_clips.push(Value::Object(clip));
            }
            track.insert("clips".to_string(), Value::Array(norm_clips));
            norm_tracks.push(Value::Object(track));
        }
        seq.insert("tracks".to_string(), Value::Array(norm_tracks));
        // Preserve exact sequence order.
        let seq_array = array_field(&mut doc, "sequences")?;
        while seq_array.len() <= seq_idx {
            seq_array.push(Value::Null);
        }
        seq_array[seq_idx] = Value::Object(seq);
    }

    // Rewrite references after all IDs have been assigned.
    let mut cursor = 0usize;
    let sequences = array_field(&mut doc, "sequences")?.clone();
    for (seq_idx, seq_val) in sequences.iter().enumerate() {
        let mut seq = seq_val.as_object().cloned().ok_or_else(|| {
            invalid("A legacy sequence is not a JSON object.")
        })?;
        for track_val in seq
            .get_mut("tracks")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| invalid("A legacy sequence has no tracks array."))?
        {
            let track = track_val.as_object_mut().ok_or_else(|| {
                invalid("A legacy track is not a JSON object.")
            })?;
            for clip_val in track
                .get_mut("clips")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| invalid("A legacy track has no clips array."))?
            {
                let clip = clip_val.as_object_mut().ok_or_else(|| {
                    invalid("A legacy clip is not a JSON object.")
                })?;
                if let Some(old_media) = get_u64(clip, "media_id") {
                    let new_media = media_id_map.get(&old_media).copied().unwrap_or(old_media);
                    clip.insert("media_id".to_string(), json!(new_media));
                }
                if let Some(old_link) = get_u64(clip, "linked_clip") {
                    let current_ordinal = cursor;
                    let target = clip_id_occurrences
                        .iter()
                        .enumerate()
                        .filter(|(idx, (old, _, _))| {
                            *idx != current_ordinal && *old == Some(old_link)
                        })
                        .min_by_key(|(idx, (_, _, s))| (usize::from(*s != seq_idx), *idx))
                        .map(|(_, (_, new, _))| *new)
                        .unwrap_or(old_link);
                    clip.insert("linked_clip".to_string(), json!(target));
                }
                let (_, _, node_map) = edge_maps.get(cursor).ok_or_else(|| {
                    invalid("The legacy effect map is inconsistent with the clips.")
                })?;
                cursor += 1;
                if let Some(edges) = clip
                    .get_mut("effects")
                    .and_then(|e| e.get_mut("edges"))
                    .and_then(Value::as_array_mut)
                {
                    for edge in edges {
                        if let Some(obj) = edge.as_object_mut() {
                            if let Some(from) = get_u64(obj, "from") {
                                obj.insert(
                                    "from".to_string(),
                                    json!(node_map.get(&from).copied().unwrap_or(from)),
                                );
                            }
                            if let Some(to) = get_u64(obj, "to") {
                                obj.insert(
                                    "to".to_string(),
                                    json!(node_map.get(&to).copied().unwrap_or(to)),
                                );
                            }
                        }
                    }
                }
            }
        }
        let seq_array = array_field(&mut doc, "sequences")?;
        while seq_array.len() <= seq_idx {
            seq_array.push(Value::Null);
        }
        seq_array[seq_idx] = Value::Object(seq);
    }

    doc.insert("format_version".to_string(), json!(1));
    doc.insert("app_name".to_string(), json!(str_or(&doc, "app_name", APP_NAME)));
    doc.insert("id".to_string(), json!(project_id));
    doc.insert("name".to_string(), json!(name));
    doc.insert("settings".to_string(), settings);
    doc.insert("next_id".to_string(), json!(ids.next_id()));
    Ok(Value::Object(doc))
}
