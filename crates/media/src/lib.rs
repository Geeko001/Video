//! Backend-agnostic media pipeline: traits, deterministic fake backend,
//! disposable cache, thumbnail/filmstrip/waveform generation and proxy queue.
//! No FFmpeg types exist in this crate.

pub mod backend;
pub mod cache;
pub mod fake;
pub mod proxy;
pub mod waveform;

pub use backend::{
    AudioRequest, ExportSpec, ExportVerification, FrameRequest, MediaBackend, MediaInfo,
    PcmAudio, ResolvedClip, RgbaFrame, WaveformData, WaveformRequest,
};
pub use cache::{CacheEntryKind, CacheManager, CachePaths};
pub use fake::FakeMediaBackend;
pub use proxy::{ProxyJob, ProxyManager, ProxyState};
pub use waveform::compute_waveform;
