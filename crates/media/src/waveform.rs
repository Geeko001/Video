//! Pure integer-derived waveform bucket reduction.

use crate::backend::{PcmAudio, WaveformData};
use opencut_core::error::CoreError;

/// Reduces interleaved i16 PCM into `buckets` (min, max) pairs normalised to -1..1.
/// Uses integer comparison over samples and only converts the final bucket extrema.
pub fn compute_waveform(audio: &PcmAudio, buckets: u32) -> Result<WaveformData, CoreError> {
    if buckets == 0 || buckets > 65_536 {
        return Err(CoreError::invalid_input(
            "Waveform bucket count must be between 1 and 65536.",
            "Choose a bucket count matching the pixel width of the audio clip.",
        ));
    }
    let channels = audio.channels as usize;
    if channels == 0 {
        return Ok(WaveformData {
            buckets: vec![(0.0, 0.0); buckets as usize],
        });
    }
    let frames = audio.samples.len() / channels;
    if frames == 0 {
        return Ok(WaveformData {
            buckets: vec![(0.0, 0.0); buckets as usize],
        });
    }

    let n = buckets as usize;
    let mut mins = vec![i16::MAX; n];
    let mut maxs = vec![i16::MIN; n];
    let mut counts = vec![0usize; n];

    for frame in 0..frames {
        let b = ((frame as u64 * n as u64) / frames as u64) as usize;
        let b = b.min(n - 1);
        let mut peak_min = i16::MAX;
        let mut peak_max = i16::MIN;
        for ch in 0..channels {
            let s = audio.samples[frame * channels + ch];
            if s < peak_min {
                peak_min = s;
            }
            if s > peak_max {
                peak_max = s;
            }
        }
        if peak_min < mins[b] {
            mins[b] = peak_min;
        }
        if peak_max > maxs[b] {
            maxs[b] = peak_max;
        }
        counts[b] += 1;
    }

    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if counts[i] == 0 {
            out.push((0.0, 0.0));
        } else {
            out.push((
                f32::from(mins[i]) / 32768.0,
                f32::from(maxs[i]) / 32768.0,
            ));
        }
    }
    Ok(WaveformData { buckets: out })
}
