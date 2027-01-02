//! Strict validation of untrusted project data.
//!
//! Every rejection is a [`CoreError`] with a plain-language message and an
//! actionable `next_step`. All arithmetic is checked; there are no panics on
//! malformed input.

use crate::errors::err;
use opencut_core::config::APP_NAME;
use opencut_core::error::{CoreError, ErrorCode};
use opencut_core::model::{
    Clip, EffectGraph, Id, MAX_CLIPS_PER_TRACK, MAX_DIMENSION, MAX_EFFECT_EDGES, MAX_EFFECT_NODES,
    MAX_EFFECT_PARAMS, MAX_KEYFRAMES_PER_CLIP, MAX_MARKERS, MAX_MEDIA_ASSETS, MAX_NAME_LEN,
    MAX_PATH_LEN, MAX_PROPERTY_LEN, MAX_SAMPLE_RATE, MAX_SEQUENCES, MAX_TRACKS, Project, Rational,
    TrackKind,
};
use opencut_core::time::{FrameRate, MAX_SAFE_TICK, TICKS_PER_SECOND, Tick};
use std::collections::{HashMap, HashSet, VecDeque};

/// Largest timeline or source tick allowed in a project file (checked, never wraps).
pub const MAX_TICK: Tick = MAX_SAFE_TICK;
/// Largest numerator or denominator accepted for a frame rate.
pub const MAX_FPS_COMPONENT: u32 = 1_000_000;
/// Largest numerator or denominator accepted for a playback speed.
pub const MAX_SPEED_COMPONENT: u32 = 1_000_000;
/// Largest `next_id` allocator value accepted.
pub const MAX_NEXT_ID: u64 = 1 << 40;
/// Largest accepted autosave interval in seconds.
pub const MAX_AUTOSAVE_SECONDS: u32 = 86_400;
/// Largest accepted track height in pixels (matches the core model).
pub const MAX_TRACK_HEIGHT_PX: u32 = 512;
/// Largest accepted audio channel count.
pub const MAX_CHANNELS: u16 = 64;
/// Largest accepted fingerprint string length.
pub const MAX_FINGERPRINT_LEN: usize = 256;

const FIXED_NEXT_STEP: &str =
    "Open the most recent backup (.bak1, .bak2 or .bak3), or repair the project file and try again.";

fn invalid(message: impl Into<String>) -> CoreError {
    err(ErrorCode::InvalidInput, message, FIXED_NEXT_STEP)
}

fn out_of_range(message: impl Into<String>) -> CoreError {
    err(ErrorCode::OutOfRange, message, FIXED_NEXT_STEP)
}

fn invalid_time(message: impl Into<String>) -> CoreError {
    err(ErrorCode::InvalidTime, message, FIXED_NEXT_STEP)
}

/// Validates every invariant of a project document.
pub fn validate(project: &Project) -> Result<(), CoreError> {
    if project.format_version != crate::format::FORMAT_VERSION {
        return Err(err(
            ErrorCode::FormatVersion,
            format!(
                "The project uses format version {}, but version {} is required. Migrate older projects before validating them.",
                project.format_version,
                crate::format::FORMAT_VERSION
            ),
            "Migrate the project with opencut_project::migrate, or update OpenCut to open newer files.",
        ));
    }
    if !project.app_name.is_empty() && project.app_name != APP_NAME {
        return Err(invalid(format!(
            "The project was written by \"{}\", not by {}.",
            project.app_name, APP_NAME
        )));
    }
    check_text(&project.id, "project ID", MAX_NAME_LEN, false)?;
    check_text(&project.name, "project name", MAX_NAME_LEN, false)?;

    if project.next_id > MAX_NEXT_ID {
        return Err(out_of_range(format!(
            "The project ID allocator ({}) is out of range.",
            project.next_id
        )));
    }
    if project.settings.autosave_seconds > MAX_AUTOSAVE_SECONDS {
        return Err(out_of_range(format!(
            "The autosave interval of {} seconds is too large (maximum {} seconds).",
            project.settings.autosave_seconds, MAX_AUTOSAVE_SECONDS
        )));
    }

    if project.sequences.len() > MAX_SEQUENCES {
        return Err(err(
            ErrorCode::LimitExceeded,
            format!(
                "The project has {} sequences, more than the limit of {}.",
                project.sequences.len(),
                MAX_SEQUENCES
            ),
            "Remove unused sequences or split the project into two files.",
        ));
    }
    if project.media.len() > MAX_MEDIA_ASSETS {
        return Err(err(
            ErrorCode::LimitExceeded,
            format!(
                "The project has {} media assets, more than the limit of {}.",
                project.media.len(),
                MAX_MEDIA_ASSETS
            ),
            "Remove unused media assets and try again.",
        ));
    }

    // IDs are allocated from one counter in Project, so they must be globally unique.
    let mut used_ids: HashSet<Id> = HashSet::new();
    let mut all_clips: HashMap<Id, (usize, &Clip)> = HashMap::new();

    for media in &project.media {
        check_id(media.id, project.next_id, &mut used_ids, "media asset")?;
        check_path(&media.path, "media path")?;
        check_fingerprint(&media.fingerprint)?;
        check_tick(media.duration, "media duration")?;
        check_fps(media.fps, "media frame rate")?;
        check_dimensions(media.width, media.height, "media dimensions", true)?;
        check_sample_rate(media.sample_rate, "media sample rate", true)?;
        if media.channels > MAX_CHANNELS {
            return Err(out_of_range(format!(
                "Media asset {} declares {} channels (maximum {}).",
                media.id, media.channels, MAX_CHANNELS
            )));
        }
    }

    for (seq_idx, seq) in project.sequences.iter().enumerate() {
        check_id(seq.id, project.next_id, &mut used_ids, "sequence")?;
        check_text(&seq.name, "sequence name", MAX_NAME_LEN, false)?;
        check_fps(seq.fps, "sequence frame rate")?;
        check_dimensions(seq.width, seq.height, "sequence dimensions", false)?;
        check_sample_rate(seq.sample_rate, "sequence sample rate", false)?;
        if seq.tracks.len() > MAX_TRACKS {
            return Err(err(
                ErrorCode::LimitExceeded,
                format!(
                    "Sequence \"{}\" has {} tracks, more than the limit of {}.",
                    seq.name,
                    seq.tracks.len(),
                    MAX_TRACKS
                ),
                "Remove unused tracks and try again.",
            ));
        }
        if seq.markers.len() > MAX_MARKERS {
            return Err(err(
                ErrorCode::LimitExceeded,
                format!(
                    "Sequence \"{}\" has {} markers, more than the limit of {}.",
                    seq.name,
                    seq.markers.len(),
                    MAX_MARKERS
                ),
                "Remove unused markers and try again.",
            ));
        }

        let mut solo_by_kind: HashMap<TrackKind, usize> = HashMap::new();
        let mut last_marker_time: Tick = 0;
        for marker in &seq.markers {
            check_id(marker.id, project.next_id, &mut used_ids, "marker")?;
            check_tick(marker.time, "marker time")?;
            check_text(&marker.label, "marker label", MAX_NAME_LEN, false)?;
            if marker.time < last_marker_time {
                return Err(invalid(format!(
                    "Markers in sequence \"{}\" are not in chronological order.",
                    seq.name
                )));
            }
            last_marker_time = marker.time;
        }

        for track in &seq.tracks {
            check_id(track.id, project.next_id, &mut used_ids, "track")?;
            check_text(&track.name, "track name", MAX_NAME_LEN, false)?;
            if track.height_px == 0 || track.height_px > MAX_TRACK_HEIGHT_PX {
                return Err(out_of_range(format!(
                    "Track \"{}\" has a height of {} px (must be 1..={}).",
                    track.name, track.height_px, MAX_TRACK_HEIGHT_PX
                )));
            }
            if track.solo {
                let count = solo_by_kind.entry(track.kind).or_insert(0);
                *count += 1;
                if *count > 1 {
                    return Err(invalid(format!(
                        "Sequence \"{}\" has more than one solo {} track.",
                        seq.name,
                        track.kind.label()
                    )));
                }
            }
            if track.clips.len() > MAX_CLIPS_PER_TRACK {
                return Err(err(
                    ErrorCode::LimitExceeded,
                    format!(
                        "Track \"{}\" has {} clips, more than the limit of {}.",
                        track.name,
                        track.clips.len(),
                        MAX_CLIPS_PER_TRACK
                    ),
                    "Split the sequence or remove unused clips and try again.",
                ));
            }

            let mut spans: Vec<(Tick, Tick, Id)> = Vec::with_capacity(track.clips.len());
            let mut prev_start: Option<Tick> = None;
            for clip in &track.clips {
                check_id(clip.id, project.next_id, &mut used_ids, "clip")?;
                check_text(&clip.name, "clip name", MAX_NAME_LEN, false)?;
                if let Some(ps) = prev_start {
                    if clip.start < ps {
                        return Err(invalid(format!(
                            "Clips on track \"{}\" are not sorted by start time.",
                            track.name
                        )));
                    }
                }
                prev_start = Some(clip.start);
                check_tick(clip.start, "clip start")?;
                check_tick(clip.in_point, "clip in point")?;
                check_tick(clip.out_point, "clip out point")?;
                check_rational(clip.speed, "clip speed")?;

                if clip.in_point >= clip.out_point {
                    return Err(invalid_time(format!(
                        "Clip {} has an in point ({}) that is not before its out point ({}).",
                        clip.id, clip.in_point, clip.out_point
                    )));
                }
                let end = clip_timeline_end(clip)?;
                let duration = end - clip.start;
                spans.push((clip.start, end, clip.id));

                if let Some(media_id) = clip.media_id {
                    if !project.media.iter().any(|m| m.id == media_id) {
                        return Err(err(
                            ErrorCode::MediaMissing,
                            format!(
                                "Clip {} refers to media asset {}, which is not in the project.",
                                clip.id, media_id
                            ),
                            "Relink or re-import the missing media, then try again.",
                        ));
                    }
                }

                if clip.keyframes.len() > MAX_KEYFRAMES_PER_CLIP {
                    return Err(err(
                        ErrorCode::LimitExceeded,
                        format!(
                            "Clip {} has {} keyframes, more than the limit of {}.",
                            clip.id,
                            clip.keyframes.len(),
                            MAX_KEYFRAMES_PER_CLIP
                        ),
                        "Remove unused keyframes and try again.",
                    ));
                }
                for kf in &clip.keyframes {
                    check_id(kf.id, project.next_id, &mut used_ids, "keyframe")?;
                    check_text(&kf.property, "keyframe property", MAX_PROPERTY_LEN, false)?;
                    check_tick(kf.time, "keyframe time")?;
                    if kf.time > duration {
                        return Err(out_of_range(format!(
                            "Keyframe {} on clip {} lies after the clip's duration ({} > {} ticks).",
                            kf.id, clip.id, kf.time, duration
                        )));
                    }
                }

                validate_effect_graph(
                    &clip.effects,
                    project.next_id,
                    &mut used_ids,
                    clip.id,
                )?;
                if all_clips
                    .insert(clip.id, (seq_idx, clip))
                    .is_some()
                {
                    return Err(invalid(format!(
                        "Clip ID {} appears more than once in the project.",
                        clip.id
                    )));
                }
            }

            spans.sort_unstable_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
            for pair in spans.windows(2) {
                if pair[1].0 < pair[0].1 {
                    return Err(err(
                        ErrorCode::Overlap,
                        format!(
                            "Clips {} (ending at {}) and {} (starting at {}) overlap on track \"{}\".",
                            pair[0].2, pair[0].1, pair[1].2, pair[1].0, track.name
                        ),
                        "Trim, move, or ripple-edit the clips so they do not overlap, then try again.",
                    ));
                }
            }
        }
    }

    // Linked clips must refer to one another symmetrically and stay aligned.
    for (&clip_id, &(seq_idx, clip)) in &all_clips {
        if let Some(other_id) = clip.linked_clip {
            if other_id == clip_id {
                return Err(invalid(format!(
                    "Clip {} is linked to itself.",
                    clip_id
                )));
            }
            match all_clips.get(&other_id) {
                Some(&(partner_seq_idx, other)) if other.linked_clip == Some(clip_id) => {
                    if partner_seq_idx != seq_idx {
                        return Err(invalid(format!(
                            "Linked clips {} and {} belong to different sequences.",
                            clip_id, other_id
                        )));
                    }
                    if clip.start != other.start
                        || clip_timeline_end(clip)? != clip_timeline_end(other)?
                    {
                        return Err(invalid(format!(
                            "Linked clips {} and {} do not share the same start and duration.",
                            clip_id, other_id
                        )));
                    }
                }
                Some(_) => {
                    return Err(invalid(format!(
                        "Clip {} links to clip {}, but clip {} does not link back.",
                        clip_id, other_id, other_id
                    )));
                }
                None => {
                    return Err(invalid(format!(
                        "Clip {} links to clip {}, which does not exist.",
                        clip_id, other_id
                    )));
                }
            }
        }
    }

    Ok(())
}

/// Computes the exclusive timeline end tick of a clip with checked arithmetic.
fn clip_timeline_end(clip: &opencut_core::model::Clip) -> Result<Tick, CoreError> {
    let source_len = clip
        .out_point
        .checked_sub(clip.in_point)
        .ok_or_else(|| invalid_time("Clip source range underflowed."))?;
    // Duration on the timeline = source_len / speed, rounded to the nearest tick.
    let numerator = (source_len as i128)
        .checked_mul(clip.speed.den as i128)
        .ok_or_else(|| out_of_range("Clip duration calculation overflowed."))?;
    let divisor = clip.speed.num as i128;
    let rounded = numerator
        .checked_add(divisor / 2)
        .ok_or_else(|| out_of_range("Clip duration calculation overflowed."))?
        / divisor;
    let duration = Tick::try_from(rounded)
        .map_err(|_| out_of_range("Clip duration exceeds the supported tick range."))?;
    let end = clip
        .start
        .checked_add(duration)
        .ok_or_else(|| out_of_range("Clip timeline end overflowed."))?;
    if end > MAX_TICK {
        return Err(out_of_range(format!(
            "Clip {} ends at tick {}, beyond the supported maximum of {}.",
            clip.id, end, MAX_TICK
        )));
    }
    Ok(end)
}

fn check_id(id: Id, next_id: u64, used: &mut HashSet<Id>, what: &str) -> Result<(), CoreError> {
    if next_id == 0 {
        return Err(out_of_range(
            "The project ID allocator is zero, but the project contains entities.",
        ));
    }
    if id == 0 {
        return Err(invalid(format!("{} ID cannot be zero.", what)));
    }
    if id >= next_id {
        return Err(out_of_range(format!(
            "{} ID {} is not below the project's next_id ({}).",
            what, id, next_id
        )));
    }
    if !used.insert(id) {
        return Err(invalid(format!(
            "{} ID {} is used more than once; IDs must be stable and unique.",
            what, id
        )));
    }
    Ok(())
}

fn check_tick(t: Tick, field: &str) -> Result<(), CoreError> {
    if t < 0 {
        return Err(invalid_time(format!("{} cannot be negative (got {}).", field, t)));
    }
    if t > MAX_TICK {
        return Err(out_of_range(format!(
            "{} ({}) exceeds the supported range ({} ticks).",
            field, t, MAX_TICK
        )));
    }
    Ok(())
}

fn check_fps(fps: FrameRate, field: &str) -> Result<(), CoreError> {
    let r = fps.0;
    if r.num == 0 || r.den == 0 {
        return Err(invalid(format!(
            "{} has an invalid ratio {}/{}; both numerator and denominator must be positive.",
            field, r.num, r.den
        )));
    }
    if r.num > MAX_FPS_COMPONENT || r.den > MAX_FPS_COMPONENT {
        return Err(out_of_range(format!(
            "{} {}/{} exceeds the supported component limit of {}.",
            field, r.num, r.den, MAX_FPS_COMPONENT
        )));
    }
    match fps.checked_frame_ticks() {
        Some(t) if t > 0 && t <= TICKS_PER_SECOND => Ok(()),
        _ => Err(invalid(format!(
            "{} {}/{} does not produce a usable frame duration.",
            field, r.num, r.den
        ))),
    }
}

fn check_rational(r: Rational, field: &str) -> Result<(), CoreError> {
    if r.num == 0 || r.den == 0 {
        return Err(invalid(format!(
            "{} has an invalid ratio {}/{}; both numerator and denominator must be positive.",
            field, r.num, r.den
        )));
    }
    if r.num > MAX_SPEED_COMPONENT || r.den > MAX_SPEED_COMPONENT {
        return Err(out_of_range(format!(
            "{} {}/{} exceeds the supported component limit of {}.",
            field, r.num, r.den, MAX_SPEED_COMPONENT
        )));
    }
    Ok(())
}

fn check_dimensions(w: u32, h: u32, field: &str, allow_zero: bool) -> Result<(), CoreError> {
    if w > MAX_DIMENSION || h > MAX_DIMENSION {
        return Err(out_of_range(format!(
            "{} {}x{} exceeds the maximum dimension of {} pixels.",
            field, w, h, MAX_DIMENSION
        )));
    }
    if !allow_zero && (w == 0 || h == 0) {
        return Err(invalid(format!(
            "{} must be positive (got {}x{}).",
            field, w, h
        )));
    }
    if allow_zero && (w == 0) != (h == 0) {
        return Err(invalid(format!(
            "{} has only one zero dimension ({}x{}).",
            field, w, h
        )));
    }
    Ok(())
}

fn check_sample_rate(rate: u32, field: &str, allow_zero: bool) -> Result<(), CoreError> {
    if (rate == 0 && !allow_zero) || (rate != 0 && !(8_000..=MAX_SAMPLE_RATE).contains(&rate)) {
        return Err(out_of_range(format!(
            "{} {} Hz is outside the supported range (8000..={} Hz{}).",
            field,
            rate,
            MAX_SAMPLE_RATE,
            if allow_zero { ", or 0 when unused" } else { "" }
        )));
    }
    Ok(())
}

fn check_fingerprint(fp: &str) -> Result<(), CoreError> {
    if fp.len() > MAX_FINGERPRINT_LEN {
        return Err(invalid(format!(
            "A media fingerprint is {} bytes long (maximum {}).",
            fp.len(),
            MAX_FINGERPRINT_LEN
        )));
    }
    if !fp
        .bytes()
        .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'-' || b == b'_')
    {
        return Err(invalid(
            "A media fingerprint contains characters other than hexadecimal digits.",
        ));
    }
    Ok(())
}

fn check_text(
    s: &str,
    field: &str,
    max_len: usize,
    allow_empty: bool,
) -> Result<(), CoreError> {
    if s.len() > max_len {
        return Err(out_of_range(format!(
            "{} is {} bytes long (maximum {}).",
            field,
            s.len(),
            max_len
        )));
    }
    if !allow_empty && s.is_empty() {
        return Err(invalid(format!("{} cannot be empty.", field)));
    }
    if s.chars().any(|c| c.is_control()) {
        return Err(invalid(format!(
            "{} contains control characters, which are not allowed in project files.",
            field
        )));
    }
    Ok(())
}

fn check_path(s: &str, field: &str) -> Result<(), CoreError> {
    if s.len() > MAX_PATH_LEN {
        return Err(out_of_range(format!(
            "{} is {} bytes long (maximum {}).",
            field,
            s.len(),
            MAX_PATH_LEN
        )));
    }
    if s.is_empty() {
        return Err(invalid(format!("{} cannot be empty.", field)));
    }
    let bytes = s.as_bytes();
    if bytes.contains(&0) || s.chars().any(|c| c.is_control()) {
        return Err(invalid(format!(
            "{} contains NUL or control characters, which are not allowed.",
            field
        )));
    }
    // Windows reserved filename characters (colon allowed only as a drive separator).
    for (idx, ch) in s.char_indices() {
        match ch {
            '<' | '>' | '"' | '|' | '?' | '*' => {
                return Err(invalid(format!(
                    "{} contains the reserved character '{}'.",
                    field, ch
                )));
            }
            ':' => {
                let drive_letter = idx == 1 && bytes[0].is_ascii_alphabetic();
                if !drive_letter {
                    return Err(invalid(format!(
                        "{} contains ':' outside of a drive letter.",
                        field
                    )));
                }
            }
            _ => {}
        }
    }
    if s.split(['\\', '/']).any(|part| part == "..") {
        return Err(invalid(format!(
            "{} contains a '..' parent-directory segment, which is not allowed.",
            field
        )));
    }
    Ok(())
}

fn validate_effect_graph(
    graph: &EffectGraph,
    next_id: u64,
    used_ids: &mut HashSet<Id>,
    clip_id: Id,
) -> Result<(), CoreError> {
    if graph.nodes.len() > MAX_EFFECT_NODES {
        return Err(err(
            ErrorCode::LimitExceeded,
            format!(
                "Clip {} has {} effect nodes, more than the limit of {}.",
                clip_id,
                graph.nodes.len(),
                MAX_EFFECT_NODES
            ),
            "Remove unused effect nodes and try again.",
        ));
    }
    if graph.edges.len() > MAX_EFFECT_EDGES {
        return Err(err(
            ErrorCode::LimitExceeded,
            format!(
                "Clip {} has {} effect edges, more than the limit of {}.",
                clip_id,
                graph.edges.len(),
                MAX_EFFECT_EDGES
            ),
            "Remove unused effect connections and try again.",
        ));
    }

    let mut node_index: HashMap<Id, usize> = HashMap::with_capacity(graph.nodes.len());
    for (i, node) in graph.nodes.iter().enumerate() {
        check_id(node.id, next_id, used_ids, "effect node")?;
        check_text(&node.kind, "effect kind", MAX_PROPERTY_LEN, false)?;
        if node.params.len() > MAX_EFFECT_PARAMS {
            return Err(err(
                ErrorCode::LimitExceeded,
                format!(
                    "Effect node {} has {} parameters, more than the limit of {}.",
                    node.id,
                    node.params.len(),
                    MAX_EFFECT_PARAMS
                ),
                "Remove unused effect parameters and try again.",
            ));
        }
        let mut param_names = HashSet::new();
        for param in &node.params {
            check_text(&param.name, "effect parameter name", MAX_PROPERTY_LEN, false)?;
            if !param_names.insert(param.name.as_str()) {
                return Err(invalid(format!(
                    "Effect node {} has duplicate parameter names.",
                    node.id
                )));
            }
        }
        if node_index.insert(node.id, i).is_some() {
            return Err(invalid(format!(
                "Effect node ID {} appears more than once.",
                node.id
            )));
        }
    }

    let mut adjacency: Vec<Vec<usize>> = vec![Vec::new(); graph.nodes.len()];
    let mut indegree: Vec<usize> = vec![0; graph.nodes.len()];
    let mut seen_edges: HashSet<(Id, Id, &str, &str)> = HashSet::new();
    for edge in &graph.edges {
        let from = *node_index.get(&edge.from).ok_or_else(|| {
            err(
                ErrorCode::InvalidInput,
                format!(
                    "An effect edge on clip {} starts at unknown node {}.",
                    clip_id, edge.from
                ),
                FIXED_NEXT_STEP,
            )
        })?;
        let to = *node_index.get(&edge.to).ok_or_else(|| {
            err(
                ErrorCode::InvalidInput,
                format!(
                    "An effect edge on clip {} ends at unknown node {}.",
                    clip_id, edge.to
                ),
                FIXED_NEXT_STEP,
            )
        })?;
        check_text(&edge.from_port, "effect source port", MAX_PROPERTY_LEN, false)?;
        check_text(&edge.to_port, "effect destination port", MAX_PROPERTY_LEN, false)?;
        if !seen_edges.insert((edge.from, edge.to, &edge.from_port, &edge.to_port)) {
            return Err(invalid(format!(
                "The effect graph on clip {} has a duplicate connection.",
                clip_id
            )));
        }
        adjacency[from].push(to);
        indegree[to] += 1;
    }

    // Kahn's algorithm: deterministic cycle detection in O(V + E).
    let mut queue: VecDeque<usize> = VecDeque::new();
    for (i, &deg) in indegree.iter().enumerate() {
        if deg == 0 {
            queue.push_back(i);
        }
    }
    let mut visited = 0usize;
    while let Some(u) = queue.pop_front() {
        visited += 1;
        for &v in &adjacency[u] {
            indegree[v] -= 1;
            if indegree[v] == 0 {
                queue.push_back(v);
            }
        }
    }
    if visited != graph.nodes.len() {
        return Err(err(
            ErrorCode::GraphCycle,
            format!(
                "The effect graph on clip {} contains a cycle, so effects have no valid order.",
                clip_id
            ),
            "Remove the circular effect connection in the effect graph and try again.",
        ));
    }
    Ok(())
}
