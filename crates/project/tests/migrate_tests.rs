mod common;

use common::{cleanup, temp_dir, valid_project};
use opencut_core::config::APP_NAME;
use opencut_core::error::ErrorCode;
use opencut_project::{migrate, read_project, validate, write_project_atomic};
use serde_json::json;
use std::fs;

#[test]
fn v1_project_migrates_unchanged() {
    let project = valid_project();
    let value = serde_json::to_value(&project).unwrap();
    let migrated = migrate(value).unwrap();
    assert_eq!(migrated, project);
    assert_eq!(validate(&migrated), Ok(()));
}

#[test]
fn legacy_v0_plain_json_gains_header_defaults_on_read() {
    let dir = temp_dir("v0_read");
    let path = dir.join("legacy.json");
    let legacy = json!({
        "name": "Old Cut",
        "fps": 30,
        "width": 1920,
        "height": 1080,
        "sample_rate": 48000,
        "tracks": [
            { "name": "Video 1", "clips": [ { "name": "Opening", "start": 0, "duration": 1_000_000_000 } ] }
        ]
    });
    fs::write(&path, legacy.to_string()).unwrap();
    let project = read_project(&path).unwrap();
    assert_eq!(project.format_version, 1);
    assert_eq!(project.app_name, APP_NAME);
    assert_eq!(project.name, "Old Cut");
    assert_eq!(project.sequences.len(), 1);
    assert_eq!(project.sequences[0].fps.0.num, 30);
    assert_eq!(project.sequences[0].tracks.len(), 1);
    assert_eq!(project.sequences[0].tracks[0].clips.len(), 1);
    assert_eq!(
        project.sequences[0].tracks[0].clips[0].out_point
            - project.sequences[0].tracks[0].clips[0].in_point,
        1_000_000_000
    );
    assert_eq!(validate(&project), Ok(()));
    // Saving and re-reading a migrated project is stable.
    let saved = dir.join("migrated.ocproj");
    write_project_atomic(&saved, &project).unwrap();
    assert_eq!(read_project(&saved).unwrap(), project);
    cleanup(&dir);
}

#[test]
fn v0_explicit_version_and_legacy_settings_are_normalized() {
    let legacy = json!({
        "format_version": 0,
        "name": "Settings",
        "settings": {
            "renderer": "gpu",
            "dropped_frame_policy": "wait",
            "ui_mode": "filmstrip",
            "autosave_seconds": 45
        },
        "sequences": [{
            "name": "S1",
            "fps": "30000/1001",
            "width": 1280,
            "height": 720,
            "sample_rate": 44100,
            "tracks": []
        }]
    });
    let project = migrate(legacy).unwrap();
    assert_eq!(project.format_version, 1);
    assert_eq!(project.settings.renderer, opencut_core::model::RendererChoice::Gpu);
    assert_eq!(
        project.settings.dropped_frame_policy,
        opencut_core::model::DroppedFramePolicy::WaitForFrame
    );
    assert_eq!(project.settings.ui_mode, opencut_core::model::UiMode::Filmstrip);
    assert_eq!(project.settings.autosave_seconds, 45);
    assert_eq!(project.sequences[0].fps.0, opencut_core::time::Rational { num: 30000, den: 1001 });
}

#[test]
fn v0_duplicate_per_track_ids_are_remapped_with_references() {
    let legacy = json!({
        "format_version": 0,
        "name": "Linked",
        "media": [{ "id": 1, "path": "C:\\media\\a.mp4" }],
        "sequences": [{
            "name": "S1",
            "tracks": [
                { "id": 1, "name": "V1", "clips": [
                    { "id": 0, "media_id": 1, "name": "A", "start": 0, "duration": 1000, "linked_clip": 0 }
                ]},
                { "id": 2, "name": "A1", "kind": "audio", "clips": [
                    { "id": 0, "name": "B", "start": 0, "duration": 1000, "linked_clip": 0 }
                ]}
            ]
        }]
    });
    let project = migrate(legacy).unwrap();
    let clips = &project.sequences[0].tracks;
    let a = &clips[0].clips[0];
    let b = &clips[1].clips[0];
    assert_ne!(a.id, b.id);
    assert_eq!(a.linked_clip, Some(b.id));
    assert_eq!(b.linked_clip, Some(a.id));
    assert_eq!(a.media_id, Some(project.media[0].id));
    assert_ne!(project.sequences[0].id, project.media[0].id);
    assert_eq!(validate(&project), Ok(()));
}

#[test]
fn v0_migration_is_deterministic() {
    let legacy = json!({
        "name": "Deterministic",
        "fps": { "num": 24000, "den": 1001 },
        "sequences": [{ "tracks": [] }]
    });
    let a = migrate(legacy.clone()).unwrap();
    let b = migrate(legacy).unwrap();
    assert_eq!(a, b);
}

#[test]
fn future_format_version_is_strictly_rejected() {
    let err = migrate(json!({ "format_version": 2, "name": "Future" })).unwrap_err();
    assert_eq!(err.code, ErrorCode::FormatVersion);
    assert!(err.message.contains("2"));
    assert!(err.next_step.contains("Update OpenCut"));
}

#[test]
fn non_numeric_format_version_is_rejected() {
    let err = migrate(json!({ "format_version": "one" })).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("version"));
}

#[test]
fn root_non_object_is_rejected() {
    let err = migrate(json!([1, 2, 3])).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}
