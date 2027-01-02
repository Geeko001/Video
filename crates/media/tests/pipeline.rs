use opencut_core::error::ErrorCode;
use opencut_core::time::TICKS_PER_SECOND;
use opencut_media::backend::{AudioRequest, ExportSpec, FrameRequest, MediaBackend, WaveformRequest};
use opencut_media::cache::{CacheEntryKind, CacheManager};
use opencut_media::fake::FakeMediaBackend;
use opencut_media::proxy::{ProxyManager, ProxyState};
use opencut_media::waveform::compute_waveform;
use opencut_media::{PcmAudio, ResolvedClip};
use std::fs;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("opencut-media-{tag}-{nanos}-{:?}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn fake_probe_is_deterministic() {
    let b = FakeMediaBackend::new();
    let a = b.probe("C:\\media\\clip.mp4").unwrap();
    let c = b.probe("C:\\media\\clip.mp4").unwrap();
    assert_eq!(a, c);
    assert!(a.has_video && a.has_audio);
    assert!(a.duration > 0);
    assert_eq!(a.color.primaries, 9);
}

#[test]
fn fake_decode_frame_is_deterministic_and_sized() {
    let b = FakeMediaBackend::new();
    let f1 = b.decode_frame("a.mp4", FrameRequest { time: 0, out_w: 32, out_h: 18 }).unwrap();
    let f2 = b.decode_frame("a.mp4", FrameRequest { time: 0, out_w: 32, out_h: 18 }).unwrap();
    let f3 = b.decode_frame("a.mp4", FrameRequest { time: TICKS_PER_SECOND, out_w: 32, out_h: 18 }).unwrap();
    assert_eq!(f1, f2);
    assert_ne!(f1, f3);
    assert_eq!(f1.data.len(), 32 * 18 * 4);
}

#[test]
fn fake_decode_frame_rejects_invalid_size() {
    let b = FakeMediaBackend::new();
    assert_eq!(
        b.decode_frame("a.mp4", FrameRequest { time: 0, out_w: 0, out_h: 10 })
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        b.decode_frame("a.mp4", FrameRequest { time: 0, out_w: 9999, out_h: 9999 })
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn fake_decode_audio_respects_range() {
    let b = FakeMediaBackend::new();
    let audio = b.decode_audio("a.mp4", AudioRequest {
        from: 0,
        to: TICKS_PER_SECOND,
        sample_rate: 48000,
        channels: 2,
    }).unwrap();
    assert_eq!(audio.frame_count(), 48000);
    assert_eq!(audio.samples.len(), 96000);
    assert!(audio.samples.iter().any(|&s| s != 0));
}

#[test]
fn fake_decode_audio_rejects_bad_range() {
    let b = FakeMediaBackend::new();
    for (from, to, sr, ch) in [(5, 5, 48000, 2), (10, 5, 48000, 2), (0, 1, 0, 2), (0, 1, 48000, 0)] {
        assert!(b.decode_audio("a.mp4", AudioRequest { from, to, sample_rate: sr, channels: ch }).is_err());
    }
}

#[test]
fn fake_thumbnail_and_filmstrip() {
    let b = FakeMediaBackend::new();
    let t = b.make_thumbnail("a.mp4", 128).unwrap();
    assert_eq!((t.width, t.height), (128, 128));
    let strip = b.make_filmstrip("a.mp4", 8, 80, 45).unwrap();
    assert_eq!(strip.len(), 8);
    assert!(strip.iter().all(|f| f.data.len() == 80 * 45 * 4));
    assert_ne!(strip[0], strip[7]);
}

#[test]
fn fake_filmstrip_rejects_zero_count() {
    let b = FakeMediaBackend::new();
    assert!(b.make_filmstrip("a.mp4", 0, 80, 45).is_err());
    assert!(b.make_filmstrip("a.mp4", 600, 80, 45).is_err());
}

#[test]
fn waveform_reduces_silence_to_zero() {
    let audio = PcmAudio { sample_rate: 48000, channels: 2, samples: vec![0; 4000] };
    let w = compute_waveform(&audio, 10).unwrap();
    assert_eq!(w.buckets.len(), 10);
    assert!(w.buckets.iter().all(|b| *b == (0.0, 0.0)));
}

#[test]
fn waveform_detects_peak_and_bounds() {
    let mut samples = vec![0i16; 4000];
    samples[100] = 16384;
    samples[101] = -16384;
    let audio = PcmAudio { sample_rate: 48000, channels: 2, samples };
    let w = compute_waveform(&audio, 8).unwrap();
    assert_eq!(w.buckets.len(), 8);
    assert!(w.buckets.iter().any(|b| b.1 > 0.4));
    assert!(w.buckets.iter().any(|b| b.0 < -0.4));
    assert!(compute_waveform(&audio, 0).is_err());
    assert!(compute_waveform(&audio, 70000).is_err());
}

#[test]
fn fake_waveform_matches_helper() {
    let b = FakeMediaBackend::new();
    let w = b.make_waveform("a.mp4", WaveformRequest { from: 0, to: 2 * TICKS_PER_SECOND, buckets: 16 }).unwrap();
    assert_eq!(w.buckets.len(), 16);
    assert!(w.buckets.iter().all(|(lo, hi)| lo <= hi));
}

#[test]
fn cache_put_get_roundtrip() {
    let dir = temp_dir("cache");
    let c = CacheManager::new(dir.clone(), 1024 * 1024).unwrap();
    c.ensure_dirs().unwrap();
    let key = CacheManager::key("src.mp4", "fp", "thumb:128");
    c.put(CacheEntryKind::Thumbnail, &key, "rgba", &[1, 2, 3, 4]).unwrap();
    assert_eq!(c.get(CacheEntryKind::Thumbnail, &key, "rgba"), Some(vec![1, 2, 3, 4]));
    assert_eq!(c.total_bytes(), 4);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cache_heals_empty_corrupt_entry() {
    let dir = temp_dir("heal");
    let c = CacheManager::new(dir.clone(), 1024 * 1024).unwrap();
    let key = CacheManager::key("src.mp4", "fp", "wave:64");
    let path = c.path_for(CacheEntryKind::Waveform, &key, "bin");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"").unwrap();
    assert_eq!(c.get(CacheEntryKind::Waveform, &key, "bin"), None);
    assert!(!path.exists());
    fs::write(&path, b"corrupt").unwrap();
    let repaired = c.heal().unwrap();
    assert_eq!(repaired, 0);
    assert_eq!(c.get(CacheEntryKind::Waveform, &key, "bin"), Some(b"corrupt".to_vec()));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cache_evicts_oldest_when_over_budget() {
    let dir = temp_dir("evict");
    let c = CacheManager::new(dir.clone(), 100).unwrap();
    let k1 = CacheManager::key("a", "1", "p");
    let k2 = CacheManager::key("b", "2", "p");
    let k3 = CacheManager::key("c", "3", "p");
    c.put(CacheEntryKind::Proxy, &k1, "bin", &vec![1u8; 60]).unwrap();
    c.put(CacheEntryKind::Proxy, &k2, "bin", &vec![2u8; 60]).unwrap();
    assert!(c.total_bytes() <= 100);
    assert_eq!(c.get(CacheEntryKind::Proxy, &k1, "bin"), None);
    assert_eq!(c.get(CacheEntryKind::Proxy, &k2, "bin"), Some(vec![2u8; 60]));
    c.put(CacheEntryKind::Proxy, &k3, "bin", &[3u8; 4]).unwrap();
    assert!(c.total_bytes() <= 100);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cache_clear_and_invalidate() {
    let dir = temp_dir("clear");
    let c = CacheManager::new(dir.clone(), 4096).unwrap();
    let k = CacheManager::key("a", "1", "p");
    c.put(CacheEntryKind::Thumbnail, &k, "bin", &[1, 2]).unwrap();
    c.invalidate(CacheEntryKind::Thumbnail, &k, "bin");
    assert_eq!(c.get(CacheEntryKind::Thumbnail, &k, "bin"), None);
    c.put(CacheEntryKind::Thumbnail, &k, "bin", &[3, 4]).unwrap();
    c.clear().unwrap();
    assert_eq!(c.total_bytes(), 0);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn proxy_generation_and_cancel_resume() {
    let dir = temp_dir("proxy");
    let cache = Arc::new(CacheManager::new(dir.clone(), 10_000_000).unwrap());
    let backend: Arc<dyn MediaBackend> = Arc::new(FakeMediaBackend::new());
    let dst = dir.join("p.ocproxy");
    let cancel = AtomicBool::new(false);
    backend.make_proxy("src.mp4", dst.to_str().unwrap(), &cancel, &|_| {}).unwrap();
    assert!(dst.exists());

    let mgr = ProxyManager::start(backend, cache, 0);
    let key = CacheManager::key("src.mp4", "fp", "proxy");
    assert!(mgr.enqueue(key.clone(), "src.mp4".into(), "fp".into(), dst.to_str().unwrap().into(), 0));
    assert!(!mgr.enqueue(key.clone(), "src.mp4".into(), "fp".into(), dst.to_str().unwrap().into(), 0));
    mgr.cancel(&key);
    assert_eq!(mgr.state(&key).unwrap().state, ProxyState::Cancelled);
    assert!(mgr.enqueue(key.clone(), "src.mp4".into(), "fp".into(), dst.to_str().unwrap().into(), 0));
    for _ in 0..100 {
        if mgr.state(&key).map(|j| j.state) == Some(ProxyState::Done) { break; }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(mgr.state(&key).unwrap().state, ProxyState::Done);
    assert_eq!(mgr.state(&key).unwrap().progress, 100);
    mgr.shutdown();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn fake_export_and_verify_success() {
    let dir = temp_dir("export");
    let b = FakeMediaBackend::new();
    let out = dir.join("out.mp4");
    let spec = ExportSpec {
        sequence: opencut_core::model::Sequence::default(),
        clips: vec![ResolvedClip {
            clip_id: 1,
            source_path: "a.mp4".into(),
            is_proxy: false,
            start: 0,
            in_point: 0,
            out_point: TICKS_PER_SECOND,
            speed_num: 1,
            speed_den: 1,
            muted: false,
        }],
        output_path: out.to_str().unwrap().into(),
        width: 1920,
        height: 1080,
        fps_num: 30,
        fps_den: 1,
        sample_rate: 48000,
        channels: 2,
        video_codec: "libopenh264".into(),
        audio_codec: "aac".into(),
    };
    let cancel = AtomicBool::new(false);
    b.export(&spec, &cancel, &|_| {}).unwrap();
    let v = b.verify_export(out.to_str().unwrap()).unwrap();
    assert_eq!(v.decoded_frames, 1);
    assert_eq!(v.video_streams, 1);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn fake_export_rejects_empty_clips_and_verify_detects_corruption() {
    let dir = temp_dir("export2");
    let b = FakeMediaBackend::new();
    let out = dir.join("out.mp4");
    let spec = ExportSpec {
        sequence: opencut_core::model::Sequence::default(),
        clips: vec![],
        output_path: out.to_str().unwrap().into(),
        width: 1920,
        height: 1080,
        fps_num: 30,
        fps_den: 1,
        sample_rate: 48000,
        channels: 2,
        video_codec: "libopenh264".into(),
        audio_codec: "aac".into(),
    };
    let cancel = AtomicBool::new(false);
    assert_eq!(b.export(&spec, &cancel, &|_| {}).unwrap_err().code, ErrorCode::InvalidInput);
    fs::write(&out, b"not an export").unwrap();
    assert_eq!(b.verify_export(out.to_str().unwrap()).unwrap_err().code, ErrorCode::ExportVerify);
    let _ = fs::remove_dir_all(dir);
}
