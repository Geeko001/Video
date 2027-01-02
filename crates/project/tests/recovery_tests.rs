mod common;

use common::{cleanup, temp_dir, valid_project};
use opencut_core::command::Command;
use opencut_core::editor::Editor;
use opencut_core::error::ErrorCode;
use opencut_core::model::TrackKind;
use opencut_core::time::FrameRate;
use opencut_project::{RecoveryJournal, write_project_atomic};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::thread;
use std::time::Duration;

fn commands() -> Vec<Command> {
    vec![
        Command::RenameSequence { sequence_id: 1, name: "Recovered Cut".to_string() },
        Command::CreateSequence {
            name: "Second".to_string(),
            fps: FrameRate::FPS_24,
            width: 1280,
            height: 720,
            sample_rate: 48_000,
        },
        Command::AddTrack {
            sequence_id: 1,
            name: "Audio 1".to_string(),
            kind: TrackKind::Audio,
        },
        Command::InsertClip {
            sequence_id: 1,
            track_id: 101,
            media_id: Some(5),
            name: "Sound".to_string(),
            start: 0,
            in_point: 0,
            out_point: 500_000_000,
            speed: None,
            ripple: false,
        },
    ]
}

#[test]
fn journal_replay_reaches_exact_editor_state() {
    let dir = temp_dir("journal_exact");
    let project_path = dir.join("movie.ocproj");
    let journal = RecoveryJournal::new(dir.join("recovery.jsonl"), &project_path);
    let project = valid_project();
    let cmds = commands();
    for cmd in &cmds {
        journal.append(cmd).unwrap();
    }

    let mut baseline = Editor::new(project.clone());
    for cmd in &cmds {
        baseline.execute(cmd.clone()).unwrap();
    }
    let recovered = journal.replay(&project).unwrap();
    assert_eq!(recovered.project(), baseline.project());
    assert_eq!(journal.entries().unwrap().len(), cmds.len());
    assert!(journal.exists());
    cleanup(&dir);
}

#[test]
fn clear_and_discard_remove_journal() {
    let dir = temp_dir("journal_clear");
    let path = dir.join("movie.ocproj");
    let journal = RecoveryJournal::new(dir.join("recovery.jsonl"), &path);
    assert!(!journal.exists());
    journal.append(&commands()[0]).unwrap();
    assert!(journal.exists());
    journal.clear().unwrap();
    assert!(!journal.exists());
    assert!(journal.entries().unwrap().is_empty());
    journal.append(&commands()[0]).unwrap();
    journal.discard().unwrap();
    assert!(!journal.exists());
    cleanup(&dir);
}

#[test]
fn corrupt_json_reports_exact_line_number_and_next_step() {
    let dir = temp_dir("journal_corrupt");
    let path = dir.join("movie.ocproj");
    let journal = RecoveryJournal::new(dir.join("recovery.jsonl"), &path);
    journal.append(&commands()[0]).unwrap();
    journal.append(&commands()[1]).unwrap();
    {
        let mut f = OpenOptions::new().append(true).open(journal.journal_path()).unwrap();
        f.write_all(b"{\"project_path\":\"broken\"\n").unwrap();
    }
    let err = journal.entries().unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("line 3"), "{}", err.message);
    assert!(!err.next_step.is_empty());
    cleanup(&dir);
}

#[test]
fn empty_line_reports_exact_line_number() {
    let dir = temp_dir("journal_empty_line");
    let path = dir.join("movie.ocproj");
    let journal = RecoveryJournal::new(dir.join("recovery.jsonl"), &path);
    journal.append(&commands()[0]).unwrap();
    {
        let mut f = OpenOptions::new().append(true).open(journal.journal_path()).unwrap();
        f.write_all(b"\n").unwrap();
    }
    journal.append(&commands()[1]).unwrap();
    let err = journal.replay(&valid_project()).err().unwrap();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("line 2"), "{}", err.message);
    cleanup(&dir);
}

#[test]
fn entry_for_different_project_reports_line_number() {
    let dir = temp_dir("journal_mismatch");
    let path = dir.join("movie.ocproj");
    let journal = RecoveryJournal::new(dir.join("recovery.jsonl"), &path);
    journal.append(&commands()[0]).unwrap();
    let line = fs::read_to_string(journal.journal_path()).unwrap();
    let wrong = line.replace("movie.ocproj", "other.ocproj");
    fs::write(journal.journal_path(), format!("{line}{wrong}")).unwrap();
    let err = journal.entries().unwrap_err();
    assert!(err.message.contains("line 2"), "{}", err.message);
    cleanup(&dir);
}

#[test]
fn failed_command_reports_line_number() {
    let dir = temp_dir("journal_fail_cmd");
    let path = dir.join("movie.ocproj");
    let journal = RecoveryJournal::new(dir.join("recovery.jsonl"), &path);
    journal.append(&commands()[0]).unwrap();
    journal.append(&Command::DeleteSequence { sequence_id: 9999 }).unwrap();
    let err = journal.replay(&valid_project()).err().unwrap();
    assert!(err.message.contains("line 2"), "{}", err.message);
    assert!(!err.next_step.is_empty());
    cleanup(&dir);
}

#[test]
fn oversized_command_is_rejected_by_journal_bound() {
    let dir = temp_dir("journal_bound");
    let path = dir.join("movie.ocproj");
    let journal = RecoveryJournal::new(dir.join("recovery.jsonl"), &path);
    let huge = Command::RenameSequence {
        sequence_id: 1,
        name: "x".repeat(2 * 1024 * 1024),
    };
    let err = journal.append(&huge).unwrap_err();
    assert_eq!(err.code, ErrorCode::LimitExceeded);
    assert!(!journal.exists());
    cleanup(&dir);
}

#[test]
fn recover_replays_when_journal_newer_than_project() {
    let dir = temp_dir("journal_recover");
    let path = dir.join("movie.ocproj");
    let project = valid_project();
    write_project_atomic(&path, &project).unwrap();
    let journal = RecoveryJournal::new(dir.join("recovery.jsonl"), &path);
    journal.append(&commands()[0]).unwrap();
    let recovered = journal.recover(&path).unwrap().expect("pending recovery");
    assert_eq!(recovered.project().sequences[0].name, "Recovered Cut");
    journal.clear().unwrap();
    assert!(journal.recover(&path).unwrap().is_none());
    cleanup(&dir);
}

#[test]
fn recover_is_skipped_when_project_is_newer_than_journal() {
    let dir = temp_dir("journal_older");
    let path = dir.join("movie.ocproj");
    let project = valid_project();
    let journal = RecoveryJournal::new(dir.join("recovery.jsonl"), &path);
    journal.append(&commands()[0]).unwrap();
    thread::sleep(Duration::from_millis(25));
    write_project_atomic(&path, &project).unwrap();
    assert!(journal.recover(&path).unwrap().is_none());
    cleanup(&dir);
}
