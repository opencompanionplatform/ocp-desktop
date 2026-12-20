//! Lightweight reference-based acoustic echo cancellation for Voice V2.1.
//!
//! This is a bounded, safe-Rust NLMS adaptive canceller. It consumes the exact
//! PCM rendered by OCP as far-end reference, estimates a coarse acoustic delay,
//! and subtracts the learned echo path from 16 kHz microphone PCM before VAD.
//! It is intentionally independent of the Windows audio-driver AEC capability
//! so OCP has a deterministic fallback on endpoints that expose no system AEC.

use std::collections::VecDeque;

pub const AEC_SAMPLE_RATE: u32 = 16_000;
const FILTER_TAPS: usize = 256;
const MAX_DELAY_MS: usize = 350;
const DELAY_STEP_MS: usize = 10;
const HISTORY_SAMPLES: usize = (AEC_SAMPLE_RATE as usize * 500) / 1000;
const EPSILON: f32 = 1.0e-4;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AecMetrics {
    pub estimated_delay_ms: u32,
    pub reference_correlation: f32,
    pub mic_rms: f32,
    pub reference_rms: f32,
    pub output_rms: f32,
    pub erle_db: f32,
}

#[derive(Debug, Clone)]
pub struct AcousticEchoCanceller {
    weights: Vec<f32>,
    reference: VecDeque<f32>,
    estimated_delay_samples: usize,
    reference_correlation: f32,
    frame_counter: u32,
    reference_resample_phase: u32,
    last_metrics: AecMetrics,
}

impl Default for AcousticEchoCanceller {
    fn default() -> Self {
        Self::new()
    }
}

impl AcousticEchoCanceller {
    #[must_use]
    pub fn new() -> Self {
        Self {
            weights: vec![0.0; FILTER_TAPS],
            reference: VecDeque::with_capacity(HISTORY_SAMPLES),
            estimated_delay_samples: 0,
            reference_correlation: 0.0,
            frame_counter: 0,
            reference_resample_phase: 0,
            last_metrics: AecMetrics::default(),
        }
    }

    pub fn reset(&mut self) {
        self.weights.fill(0.0);
        self.reference.clear();
        self.estimated_delay_samples = 0;
        self.reference_correlation = 0.0;
        self.frame_counter = 0;
        self.reference_resample_phase = 0;
        self.last_metrics = AecMetrics::default();
    }

    #[must_use]
    pub fn metrics(&self) -> AecMetrics {
        self.last_metrics
    }

    /// Push little-endian mono PCM16 far-end audio at its source sample rate.
    /// A simple phase accumulator downsamples to the AEC 16 kHz domain without
    /// allocating an intermediate PCM buffer.
    pub fn push_reference_pcm16_le(&mut self, pcm: &[u8], sample_rate: u32) {
        if pcm.len() < 2 || sample_rate == 0 {
            return;
        }
        for bytes in pcm.as_chunks::<2>().0 {
            self.reference_resample_phase = self
                .reference_resample_phase
                .saturating_add(AEC_SAMPLE_RATE);
            if self.reference_resample_phase < sample_rate {
                continue;
            }
            self.reference_resample_phase -= sample_rate;
            let sample = i16::from_le_bytes([bytes[0], bytes[1]]);
            self.push_reference_sample(f32::from(sample) / 32768.0);
        }
    }

    fn push_reference_sample(&mut self, sample: f32) {
        if self.reference.len() >= HISTORY_SAMPLES {
            self.reference.pop_front();
        }
        self.reference.push_back(sample);
    }

    /// Cancel echo from one 16 kHz mono PCM16 microphone frame.
    #[must_use]
    pub fn process_mic_pcm16_le(&mut self, pcm: &[u8]) -> Vec<u8> {
        if pcm.len() < 2 || !pcm.len().is_multiple_of(2) {
            return pcm.to_vec();
        }
        let mic: Vec<f32> = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .map(|bytes| f32::from(i16::from_le_bytes(*bytes)) / 32768.0)
            .collect();
        self.frame_counter = self.frame_counter.wrapping_add(1);
        if self.frame_counter % 5 == 1 && self.reference.len() > mic.len() + FILTER_TAPS {
            let (delay_samples, correlation) = self.estimate_delay(&mic);
            self.estimated_delay_samples = delay_samples;
            self.reference_correlation = correlation;
        } else if self.reference.is_empty() {
            self.reference_correlation = 0.0;
        }

        let mic_energy = mean_square(&mic);
        let reference_rms = self.reference_window_rms(mic.len());
        let adapt = reference_rms >= 0.004 && mic_energy.sqrt() <= reference_rms * 4.0 + 0.02;
        let step = if adapt { 0.18 } else { 0.0 };
        let mut output = Vec::with_capacity(pcm.len());
        let mut output_energy = 0.0_f64;
        let end = self.reference.len();

        for (sample_index, &desired) in mic.iter().enumerate() {
            let ref_cursor = end
                .saturating_sub(mic.len().saturating_sub(sample_index))
                .saturating_sub(self.estimated_delay_samples);
            let mut estimate = 0.0_f32;
            let mut norm = EPSILON;
            for tap in 0..FILTER_TAPS {
                let x = ref_cursor
                    .checked_sub(tap)
                    .and_then(|index| self.reference.get(index).copied())
                    .unwrap_or(0.0);
                estimate += self.weights[tap] * x;
                norm += x * x;
            }
            let error = (desired - estimate).clamp(-1.0, 1.0);
            if step > 0.0 {
                let gain = step * error / norm;
                for tap in 0..FILTER_TAPS {
                    let x = ref_cursor
                        .checked_sub(tap)
                        .and_then(|index| self.reference.get(index).copied())
                        .unwrap_or(0.0);
                    self.weights[tap] = (self.weights[tap] + gain * x).clamp(-2.0, 2.0);
                }
            }
            output_energy += f64::from(error) * f64::from(error);
            let quantized = (error * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
            output.extend_from_slice(&quantized.to_le_bytes());
        }

        let output_rms = (output_energy / mic.len().max(1) as f64).sqrt() as f32;
        let mic_rms = mic_energy.sqrt();
        let erle_db = if mic_rms > 1.0e-6 && output_rms > 1.0e-6 {
            20.0 * (mic_rms / output_rms).log10()
        } else {
            0.0
        };
        let max_delay_samples = (AEC_SAMPLE_RATE as usize * MAX_DELAY_MS) / 1000;
        self.estimated_delay_samples = self.estimated_delay_samples.min(max_delay_samples);
        self.last_metrics = AecMetrics {
            estimated_delay_ms: ((self.estimated_delay_samples as u64 * 1000)
                / u64::from(AEC_SAMPLE_RATE)) as u32,
            reference_correlation: self.reference_correlation,
            mic_rms,
            reference_rms,
            output_rms,
            erle_db,
        };
        output
    }

    fn estimate_delay(&self, mic: &[f32]) -> (usize, f32) {
        let mut best_delay = self.estimated_delay_samples;
        let mut best_score = 0.0_f32;
        let max_delay_samples = (AEC_SAMPLE_RATE as usize * MAX_DELAY_MS) / 1000;
        let step_samples = (AEC_SAMPLE_RATE as usize * DELAY_STEP_MS) / 1000;
        let end = self.reference.len();
        for delay in (0..=max_delay_samples).step_by(step_samples.max(1)) {
            if end < mic.len() + delay {
                continue;
            }
            let start = end - mic.len() - delay;
            let mut dot = 0.0_f32;
            let mut mic_norm = EPSILON;
            let mut ref_norm = EPSILON;
            for (i, &m) in mic.iter().enumerate() {
                let r = self.reference.get(start + i).copied().unwrap_or(0.0);
                dot += m * r;
                mic_norm += m * m;
                ref_norm += r * r;
            }
            let score = dot.abs() / (mic_norm * ref_norm).sqrt();
            if score > best_score {
                best_score = score;
                best_delay = delay;
            }
        }
        (best_delay, best_score.clamp(0.0, 1.0))
    }

    fn reference_window_rms(&self, samples: usize) -> f32 {
        if self.reference.is_empty() || samples == 0 {
            return 0.0;
        }
        let start = self
            .reference
            .len()
            .saturating_sub(samples + self.estimated_delay_samples);
        let end = (start + samples).min(self.reference.len());
        let mut energy = 0.0_f64;
        let mut count = 0usize;
        for &value in self.reference.range(start..end) {
            energy += f64::from(value) * f64::from(value);
            count += 1;
        }
        if count == 0 {
            0.0
        } else {
            (energy / count as f64).sqrt() as f32
        }
    }
}

fn mean_square(values: &[f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let sum: f64 = values.iter().map(|v| f64::from(*v) * f64::from(*v)).sum();
    (sum / values.len() as f64) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_pcm(samples: &[f32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(samples.len() * 2);
        for sample in samples {
            let value = (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    }

    fn run_synthetic_echo(delay_ms: usize, frames: usize) -> AecMetrics {
        let mut aec = AcousticEchoCanceller::new();
        let delay = (AEC_SAMPLE_RATE as usize * delay_ms) / 1000;
        let total_samples = frames * 320 + delay + 320;
        let mut state = 0x1234_5678_u32;
        let mut reference = Vec::with_capacity(total_samples);
        for _ in 0..total_samples {
            // Deterministic broadband excitation avoids the ambiguous periodic
            // peaks a pure tone creates in coarse delay estimation.
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let normalized = ((state >> 8) as f32 / 16_777_215.0) * 2.0 - 1.0;
            reference.push(normalized * 0.35);
        }

        let mut final_metrics = AecMetrics::default();
        for frame_index in 0..frames {
            let start = frame_index * 320;
            let end = start + 320;
            let far_end = &reference[start..end];
            aec.push_reference_pcm16_le(&to_pcm(far_end), AEC_SAMPLE_RATE);
            let mic: Vec<f32> = (start..end)
                .map(|source| {
                    if source >= delay {
                        reference[source - delay] * 0.55
                    } else {
                        0.0
                    }
                })
                .collect();
            let _ = aec.process_mic_pcm16_le(&to_pcm(&mic));
            final_metrics = aec.metrics();
        }
        final_metrics
    }

    #[test]
    fn adaptive_echo_canceller_reduces_a_synthetic_delayed_echo() {
        let final_metrics = run_synthetic_echo(40, 60);
        assert!(
            final_metrics.erle_db > 6.0,
            "ERLE too low: {final_metrics:?}"
        );
        assert!(
            (30..=50).contains(&final_metrics.estimated_delay_ms),
            "unexpected delay estimate: {final_metrics:?}"
        );
        assert!(
            final_metrics.reference_correlation > 0.70,
            "echo correlation too low: {final_metrics:?}"
        );
    }

    #[test]
    fn delay_estimator_covers_zero_and_search_window_boundaries() {
        for delay_ms in [0usize, 10, 340, 350] {
            let metrics = run_synthetic_echo(delay_ms, 80);
            let error_ms = metrics.estimated_delay_ms.abs_diff(delay_ms as u32);
            assert!(
                error_ms <= DELAY_STEP_MS as u32,
                "delay boundary mismatch requested={delay_ms}ms metrics={metrics:?}"
            );
            assert!(
                metrics.erle_db > 3.0,
                "insufficient cancellation requested={delay_ms}ms metrics={metrics:?}"
            );
        }
    }

    #[test]
    fn no_reference_keeps_mic_pcm_nearly_unchanged() {
        let mut aec = AcousticEchoCanceller::new();
        let mic = vec![0.1_f32; 320];
        let input = to_pcm(&mic);
        let output = aec.process_mic_pcm16_le(&input);
        assert_eq!(input, output);
    }
}
