use std::env;
use std::fs;
use std::path::Path;

use ocp_voice::{pcm16_energy, VadConfig, VadTransition, VoiceActivityDetector};

const FRAME_MS: usize = 20;
const ONSET_RMS_THRESHOLD: f32 = 0.006;
const CANDIDATE_MS: [usize; 4] = [80, 160, 300, 500];

#[derive(Debug)]
struct WavPcm16 {
    sample_rate: u32,
    channels: u16,
    samples: Vec<i16>,
}

fn read_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}
fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn read_pcm16_wav(path: &Path) -> Result<WavPcm16, String> {
    let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".to_owned());
    }
    let mut offset = 12usize;
    let mut format: Option<(u16, u32, u16)> = None;
    let mut data: Option<&[u8]> = None;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = read_u32(&bytes[offset + 4..offset + 8]) as usize;
        let start = offset + 8;
        let end = start.saturating_add(size);
        if end > bytes.len() {
            return Err("truncated WAV chunk".to_owned());
        }
        if id == b"fmt " && size >= 16 {
            let audio_format = read_u16(&bytes[start..start + 2]);
            let channels = read_u16(&bytes[start + 2..start + 4]);
            let sample_rate = read_u32(&bytes[start + 4..start + 8]);
            let bits = read_u16(&bytes[start + 14..start + 16]);
            if audio_format != 1 || bits != 16 || channels == 0 {
                return Err(format!(
                    "expected PCM16 WAV; format={audio_format} bits={bits} channels={channels}"
                ));
            }
            format = Some((channels, sample_rate, bits));
        } else if id == b"data" {
            data = Some(&bytes[start..end]);
        }
        offset = end + (size & 1);
    }
    let (channels, sample_rate, _) = format.ok_or_else(|| "missing fmt chunk".to_owned())?;
    let raw = data.ok_or_else(|| "missing data chunk".to_owned())?;
    let mut samples = Vec::with_capacity(raw.len() / 2 / channels as usize);
    for frame in raw.chunks_exact(2 * channels as usize) {
        let mut sum = 0i32;
        for ch in 0..channels as usize {
            let i = ch * 2;
            sum += i16::from_le_bytes([frame[i], frame[i + 1]]) as i32;
        }
        samples.push((sum / channels as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16);
    }
    Ok(WavPcm16 {
        sample_rate,
        channels,
        samples,
    })
}

fn analyze(path: &Path) -> Result<(), String> {
    let wav = read_pcm16_wav(path)?;
    let frame_samples = ((wav.sample_rate as usize * FRAME_MS) / 1000).max(1);
    let frames: Vec<&[i16]> = wav.samples.chunks(frame_samples).collect();
    let onset_frame = frames
        .iter()
        .position(|frame| pcm16_energy(frame).0 >= ONSET_RMS_THRESHOLD)
        .ok_or_else(|| "no speech-like onset found".to_owned())?;
    let mut vad = VoiceActivityDetector::new(VadConfig::default());
    let mut detected_frame = None;
    for (index, frame) in frames.iter().enumerate() {
        if vad.process_pcm16(frame).transition == Some(VadTransition::SpeechStarted) {
            detected_frame = Some(index);
            break;
        }
    }
    let detected_frame = detected_frame.ok_or_else(|| "VAD did not detect speech".to_owned())?;
    let detection_latency_ms = detected_frame.saturating_sub(onset_frame) * FRAME_MS;
    println!("file={},sample_rate={},channels={},onset_ms={},vad_start_ms={},vad_detection_latency_ms={}",
        path.display(), wav.sample_rate, wav.channels, onset_frame * FRAME_MS, detected_frame * FRAME_MS, detection_latency_ms);
    println!("candidate_ms,pre_roll_frames,capture_start_ms,onset_lead_ms,onset_clipped_ms,vad_detection_latency_ms");
    for candidate_ms in CANDIDATE_MS {
        let pre_roll_frames = (candidate_ms + FRAME_MS - 1) / FRAME_MS;
        let capture_start = detected_frame.saturating_sub(pre_roll_frames);
        let onset_lead_ms = onset_frame.saturating_sub(capture_start) * FRAME_MS;
        let clipped_ms = capture_start.saturating_sub(onset_frame) * FRAME_MS;
        println!("{candidate_ms},{pre_roll_frames},{},{onset_lead_ms},{clipped_ms},{detection_latency_ms}", capture_start * FRAME_MS);
    }
    Ok(())
}

fn main() {
    let files: Vec<_> = env::args_os().skip(1).collect();
    if files.is_empty() {
        eprintln!("usage: cargo run -p ocp-voice --example pre_roll_benchmark -- <thai.wav> <english.wav> [...]");
        std::process::exit(2);
    }
    let mut failed = false;
    for file in files {
        let path = Path::new(&file);
        if let Err(error) = analyze(path) {
            failed = true;
            eprintln!("{}: {error}", path.display());
        }
    }
    if failed {
        std::process::exit(1);
    }
}
