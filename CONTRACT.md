# Phase 1 Inter-Crate Contract (locked for parallel lanes)

All crates are pure Rust except `opencut-media-ffmpeg` (isolated C ABI to FFmpeg)
and `opencut-ffi` (C ABI exports). Core, project, media logic, engine logic and
CLI compile and test with **no FFmpeg present** (`--no-default-features`).

## Naming constant

`opencut_core::config::APP_NAME: &str = "OpenCut";` is the single working-title
constant. Nothing publishes under it. All other crates and UIs read it from core
(or `oc_engine_app_name()` in the C ABI).

## Time model (`opencut_core::time`)

- `pub type Tick = i64;` — 1 tick = 1 nanosecond; `TICKS_PER_SECOND: i64 = 1_000_000_000`.
- No float seconds in the model, project file, or FFI data structures.
- `pub struct Rational { pub num: u32, pub den: u32 }` with checked gcd reduction,
  `checked_mul`, `checked_div`, and overflow checks.
- `pub struct FrameRate(pub Rational);` with `frame_ticks() -> Tick`,
  `tick_to_frame(Tick) -> i64`, `frame_to_tick(i64) -> Tick`,
  `timecode(Tick) -> String` (`HH:MM:SS:FF`, drop-frame aware for 29.97/59.94).
- `pub struct SampleTime(pub i64);` with `samples_to_ticks(samples: i64, sample_rate: u32) -> Tick`
  and `ticks_to_samples(Tick, u32) -> i64` using integer-only rational math.

## Model (`opencut_core::model`)

- `pub type Id = u64;` aliases: `SequenceId`, `TrackId`, `ClipId`, `MediaId`,
  `KeyframeId`, `NodeId`. IDs are never reused; allocator is `next_id: u64` in `Project`.
- `pub enum MediaKind { Video, Audio, Image }`
- `pub enum TrackKind { Video, Audio, Fx }` — plain labels "Video", "Audio", "FX".
- `pub struct ColorMetadata { primaries: i32, transfer: i32, matrix: i32, range: i32,
  space: i32, chroma_location: i32 }` (FFmpeg-independent integer enums; -1 = unknown).
- `pub struct MediaAsset { id: MediaId, path: String, fingerprint: String, size_bytes: u64,
  duration: Tick, fps: FrameRate, width: u32, height: u32, sample_rate: u32,
  channels: u16, color: ColorMetadata, has_video: bool, has_audio: bool }`
- `pub struct Project { format_version: u32, app_name: String, id: String, name: String,
  sequences: Vec<Sequence>, media: Vec<MediaAsset>, settings: Settings, next_id: u64 }`
- `pub struct Settings { renderer: RendererChoice, dropped_frame_policy: DroppedFramePolicy,
  autosave_seconds: u32, ui_mode: UiMode }`
  - `RendererChoice { Auto, Gpu, Cpu }` — exactly one selected, stored in Settings, never a player dropdown.
  - `DroppedFramePolicy { DropFrames, WaitForFrame }`
  - `UiMode { Filmstrip, Premiere }`
- `pub struct Sequence { id: SequenceId, name: String, fps: FrameRate, width: u32,
  height: u32, sample_rate: u32, tracks: Vec<Track>, markers: Vec<Marker> }`
- `pub struct Track { id: TrackId, name: String, kind: TrackKind, muted: bool,
  locked: bool, solo: bool, height_px: u32, clips: Vec<Clip> }` — one `solo` only.
- `pub struct Clip { id: ClipId, media_id: Option<MediaId>, name: String,
  start: Tick, in_point: Tick, out_point: Tick, speed: Rational,
  linked_clip: Option<ClipId>, enabled: bool, color_label: u8,
  keyframes: Vec<Keyframe>, effects: EffectGraph }`
  `start` = timeline start, `in_point`/`out_point` = source ticks (out exclusive).
- `pub struct Keyframe { id: KeyframeId, property: String, time: Tick,
  value: KeyframeValue, interpolation: Interpolation }`
  `KeyframeValue::Integer(i64) | Fixed(i64)` (24.8 fixed point, no float in model).
- `pub struct EffectGraph { nodes: Vec<EffectNode>, edges: Vec<EffectEdge> }`
  `EffectNode { id: NodeId, kind: String, enabled: bool, params: Vec<EffectParam> }`
  `EffectEdge { from: NodeId, to: NodeId, from_port: String, to_port: String }`
- `pub struct Marker { id: Id, time: Tick, label: String }`

## Errors (`opencut_core::error`)

`pub struct CoreError { pub code: ErrorCode, pub message: String,
  pub next_step: String, pub detail: Option<String> }` — plain language, never silent.
`ErrorCode` covers: InvalidInput, InvalidTime, OutOfRange, TrackLocked,
MediaMissing, MediaInvalid, Overlap, NotFound, GraphCycle, LimitExceeded,
FormatVersion, Io, Backend, Cancelled, CorruptCache, RendererFallback, ExportVerify.

## Editor API (`opencut_core::editor`)

`pub struct Editor` — deterministic, no clock/random/network/env reads.
- `Editor::new(project: Project) -> Self`
- `execute(&mut self, cmd: Command) -> Result<Vec<CoreEvent>, CoreError>`
- `execute_transaction(&mut self, label: &str, cmds: Vec<Command>) -> Result<Vec<CoreEvent>, CoreError>` (all-or-nothing)
- `undo(&mut self) -> Result<Vec<CoreEvent>, CoreError>`, `redo(...)`
- `can_undo(&self) -> bool`, `can_redo(&self) -> bool`, `undo_label(&self) -> Option<&str>`
- `project(&self) -> &Project`, `project_mut_for_load(&mut self, p: Project)` (clears history)
- `snapshot(&self) -> ProjectSnapshot` (plain owned data, JSON-serializable)
- `sequence_duration(&self, sequence: SequenceId) -> Tick`

`pub enum Command` (all variants serde-serializable for journaling):
`CreateSequence`, `DeleteSequence`, `RenameSequence`, `SetActiveSequence`,
`AddTrack`, `DeleteTrack`, `ReorderTrack`, `SetTrackFlags`, `RegisterMedia`,
`UpdateMediaPath`, `InsertClip`, `OverwriteClip`, `MoveClip`, `TrimClip`,
`SplitClip`, `RippleDelete`, `Lift`, `DuplicateClip`, `LinkClips`,
`UnlinkClip`, `DeleteClip`, `SetKeyframe`, `RemoveKeyframe`, `AddEffectNode`,
`RemoveEffectNode`, `SetEffectParam`, `AddEffectEdge`, `RemoveEffectEdge`.

`TrimEdge { In, Out }`. Ripple variants shift later clips on the same track
(and linked clips on linked tracks) by the exact delta; never leave overlaps
silently.

`pub enum CoreEvent` — `ProjectChanged`, `SequenceChanged`, `MediaRegistered`,
`MediaMissing { media_id, path }`, `ClipsChanged`, `UndoStateChanged`,
`Error { code, message, next_step }`, `AutoSaved`, `Recovered`,
`ProxyProgress`, `ThumbnailReady`, `WaveformReady`, `PlaybackState`,
`ExportProgress`, `ExportComplete`, `ExportFailed`.
Events are plain owned data; no callbacks, no function pointers.

## Project lane (`opencut-project`)

- `read_project(path) -> Result<Project, CoreError>` strict validation.
- `write_project_atomic(path, &Project) -> Result<(), CoreError>` (temp + fsync + rename).
- `migrate(value: serde_json::Value) -> Result<Project, CoreError>` version chain 0→1.
- `validate(&Project) -> Result<(), CoreError>` (IDs unique, ranges, denominators,
  graph DAG, path length, limits).
- `AutosaveManager` — rotating backups `.bak1`..`.bak3`, configurable period.
- `RecoveryJournal` — append-only JSONL of `Command`, fsync, replay via `Editor`.
- `MediaIndex` — `fingerprint(path) -> Result<String, CoreError>` (size + BLAKE3
  of head/mid/tail chunks), `relink(media_id, root_paths) -> Option<String>`.

## Media lane (`opencut-media` / `opencut-media-ffmpeg`)

`pub trait MediaBackend: Send + Sync`:
- `probe(&self, path: &str) -> Result<MediaInfo, CoreError>`
- `decode_frame(&self, path: &str, time: Tick, out_w: u32, out_h: u32) -> Result<RgbaFrame, CoreError>`
- `decode_audio(&self, path: &str, from: Tick, to: Tick, sample_rate: u32, channels: u16) -> Result<PcmAudio, CoreError>`
- `make_thumbnail(&self, path: &str, size: u32) -> Result<RgbaFrame, CoreError>`
- `make_filmstrip(&self, path: &str, count: u32, frame_w: u32, frame_h: u32) -> Result<Vec<RgbaFrame>, CoreError>`
- `make_waveform(&self, path: &str, buckets: u32) -> Result<WaveformData, CoreError>`
- `make_proxy(&self, src: &str, dst: &str, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), CoreError>`
- `export(&self, spec: &ExportSpec, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), CoreError>`
- `verify_export(&self, path: &str) -> Result<ExportVerification, CoreError>`

`RgbaFrame { width, height, data: Vec<u8> }`, `PcmAudio { sample_rate, channels, samples: Vec<i16> }`,
`WaveformData { buckets: Vec<(f32, f32)> }` (UI-side floats only),
`ExportSpec { output_path, sequence, clips resolved with absolute source paths, ... }`.
`FakeMediaBackend` implements the trait deterministically with no FFmpeg.
FFmpeg types exist **only** inside `crates/media-ffmpeg`.

`CacheManager` owns a disposable, self-healing cache under user-data/cache
(never beside source media): thumbnails, filmstrips, waveforms, proxies.
`ProxyManager`: background worker, priority by distance to playhead, cancel/resume.

## Engine / FFI / CLI lane

`opencut_engine::Engine` owns Editor + media backend + cache + proxy + preview +
export + event queue and worker threads. No callbacks; UI polls:
- `poll_events() -> Vec<CoreEvent>`
- `dispatch(Command) -> Result<Vec<CoreEvent>, CoreError>`
- `snapshot() -> ProjectSnapshot`
- `tick_frame()` for preview/audio scheduling (UI thread never blocks on decode).

`opencut-ffi` exports `extern "C"` with `catch_unwind` on every entry point:
`oc_abi_version() -> u32`, `oc_engine_create(config_json: *const u8, len: usize) -> *mut OcEngine`,
`oc_engine_destroy`, `oc_engine_dispatch(handle, json, len, out, cap) -> i32`,
`oc_engine_poll_events(handle, out, cap) -> i32`,
`oc_engine_snapshot(handle, out, cap) -> i32`,
`oc_engine_frame(handle, out, cap) -> i32` (returns RGBA preview frame + audio PCM),
`oc_engine_command_help(out, cap) -> i32`, `oc_engine_app_name(out, cap) -> i32`,
`oc_last_error(out, cap) -> i32`, `oc_free_string(ptr)`.
Positive return = bytes written; negative = error code; `-buffer_too_small` requires caller to grow buffer.
ABI version = 1.

`opencut-cli` headless commands over the same engine:
`new`, `open`, `info`, `import`, `edit <command-json>`, `undo`, `redo`,
`export`, `recover`, `relink`, `bench`.

## UI boundary (`ui/zig`, `ui/blood`)

Both UIs are presentation + input only, link the same C ABI (staticlib
`opencut_ffi`), call no timeline maths, own no project state, and render from
polled snapshots + events. Workspaces/layout saved in user-data/workspaces.json.
`ui/blood` is optional and never required to build the stable Zig app.
