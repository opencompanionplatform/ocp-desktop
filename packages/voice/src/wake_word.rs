//! Optional offline wake-word detection for Voice V2.1.
//!
//! The production backend uses the official `sherpa-onnx` safe Rust API and
//! never sends microphone audio to a network service. The feature is opt-in at
//! compile time and the Runtime setting remains opt-in at run time. If the
//! model bundle is unavailable, callers receive an explicit unavailable error
//! and should keep push-to-talk/live-mic behavior unchanged.

use std::path::{Path, PathBuf};

pub const WAKE_WORD_SAMPLE_RATE: u32 = 16_000;

#[derive(Debug, Clone, PartialEq)]
pub struct WakeWordConfig {
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub joiner: PathBuf,
    pub tokens: PathBuf,
    pub keywords_file: PathBuf,
    pub keyword_score: f32,
    pub keyword_threshold: f32,
    pub num_threads: i32,
}

impl WakeWordConfig {
    #[must_use]
    pub fn from_model_dir(model_dir: impl AsRef<Path>) -> Self {
        let root = model_dir.as_ref();
        Self {
            encoder: root.join("encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx"),
            decoder: root.join("decoder-epoch-12-avg-2-chunk-16-left-64.onnx"),
            joiner: root.join("joiner-epoch-12-avg-2-chunk-16-left-64.int8.onnx"),
            tokens: root.join("tokens.txt"),
            keywords_file: root.join("keywords.txt"),
            keyword_score: 3.0,
            keyword_threshold: 0.10,
            num_threads: 1,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        for (label, path) in [
            ("encoder", &self.encoder),
            ("decoder", &self.decoder),
            ("joiner", &self.joiner),
            ("tokens", &self.tokens),
            ("keywords", &self.keywords_file),
        ] {
            if !path.is_file() {
                return Err(format!(
                    "wake-word {label} file is missing: {}",
                    path.display()
                ));
            }
        }
        if !(0.0..=1.0).contains(&self.keyword_threshold) {
            return Err("wake-word threshold must be within 0..=1".to_owned());
        }
        if self.keyword_score <= 0.0 {
            return Err("wake-word score must be positive".to_owned());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WakeWordHit {
    pub keyword: String,
    pub start_time_seconds: f32,
}

#[cfg(feature = "wake-word-sherpa")]
mod backend {
    use super::*;
    use sherpa_onnx::{KeywordSpotter, KeywordSpotterConfig, OnlineStream};

    pub struct WakeWordDetector {
        spotter: KeywordSpotter,
        stream: OnlineStream,
        samples: Vec<f32>,
    }

    impl std::fmt::Debug for WakeWordDetector {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("WakeWordDetector")
                .field("backend", &"sherpa-onnx")
                .finish_non_exhaustive()
        }
    }

    impl WakeWordDetector {
        pub fn create(config: &WakeWordConfig) -> Result<Self, String> {
            config.validate()?;
            let mut sherpa = KeywordSpotterConfig::default();
            sherpa.model_config.transducer.encoder = Some(config.encoder.display().to_string());
            sherpa.model_config.transducer.decoder = Some(config.decoder.display().to_string());
            sherpa.model_config.transducer.joiner = Some(config.joiner.display().to_string());
            sherpa.model_config.tokens = Some(config.tokens.display().to_string());
            sherpa.model_config.provider = Some("cpu".to_owned());
            sherpa.model_config.num_threads = config.num_threads.clamp(1, 4);
            sherpa.keywords_file = Some(config.keywords_file.display().to_string());
            sherpa.max_active_paths = 4;
            sherpa.num_trailing_blanks = 1;
            sherpa.keywords_score = config.keyword_score;
            sherpa.keywords_threshold = config.keyword_threshold;
            let spotter = KeywordSpotter::create(&sherpa)
                .ok_or_else(|| "failed to create offline sherpa-onnx keyword spotter".to_owned())?;
            let stream = spotter.create_stream();
            Ok(Self {
                spotter,
                stream,
                samples: Vec::with_capacity(640),
            })
        }

        pub fn reset(&mut self) {
            self.spotter.reset(&self.stream);
            self.samples.clear();
        }

        pub fn process_pcm16_le(&mut self, pcm: &[u8]) -> Result<Option<WakeWordHit>, String> {
            if pcm.is_empty() || pcm.len() % 2 != 0 || pcm.len() > 64 * 1024 {
                return Err("invalid wake-word PCM frame".to_owned());
            }
            self.samples.clear();
            self.samples.extend(
                pcm.chunks_exact(2)
                    .map(|bytes| f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32768.0),
            );
            self.stream
                .accept_waveform(WAKE_WORD_SAMPLE_RATE as i32, &self.samples);
            while self.spotter.is_ready(&self.stream) {
                self.spotter.decode(&self.stream);
                if let Some(result) = self.spotter.get_result(&self.stream) {
                    if !result.keyword.trim().is_empty() {
                        let hit = WakeWordHit {
                            keyword: result.keyword.trim().to_owned(),
                            start_time_seconds: result.start_time,
                        };
                        self.spotter.reset(&self.stream);
                        return Ok(Some(hit));
                    }
                }
            }
            Ok(None)
        }
    }

    pub use self::WakeWordDetector as Detector;
}

#[cfg(not(feature = "wake-word-sherpa"))]
mod backend {
    use super::*;

    #[derive(Debug, Default)]
    pub struct WakeWordDetector;

    impl WakeWordDetector {
        pub fn create(_config: &WakeWordConfig) -> Result<Self, String> {
            Err("offline wake-word backend was not compiled into this build".to_owned())
        }

        pub fn reset(&mut self) {}

        pub fn process_pcm16_le(&mut self, _pcm: &[u8]) -> Result<Option<WakeWordHit>, String> {
            Err("offline wake-word backend was not compiled into this build".to_owned())
        }
    }

    pub use self::WakeWordDetector as Detector;
}

pub use backend::Detector as WakeWordDetector;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_config_has_deterministic_ocp_paths_and_privacy_safe_defaults() {
        let config = WakeWordConfig::from_model_dir("wake-model");
        assert!(config
            .encoder
            .ends_with("encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx"));
        assert!(config
            .decoder
            .ends_with("decoder-epoch-12-avg-2-chunk-16-left-64.onnx"));
        assert!(config
            .joiner
            .ends_with("joiner-epoch-12-avg-2-chunk-16-left-64.int8.onnx"));
        assert!(config.tokens.ends_with("tokens.txt"));
        assert!(config.keywords_file.ends_with("keywords.txt"));
        assert_eq!(config.num_threads, 1);
        assert!((config.keyword_threshold - 0.10).abs() < f32::EPSILON);
    }

    #[cfg(not(feature = "wake-word-sherpa"))]
    #[test]
    fn unavailable_backend_fails_visible_instead_of_using_cloud() {
        let config = WakeWordConfig::from_model_dir("missing");
        let error = WakeWordDetector::create(&config).expect_err("feature-off backend must fail");
        assert!(error.contains("not compiled"));
    }
}
