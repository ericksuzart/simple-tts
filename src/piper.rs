//! Piper VITS ONNX voice loader and streaming synthesizer backed by `ort` (load-dynamic).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;
use serde::Deserialize;
use unicode_normalization::UnicodeNormalization;

use crate::espeak;

const BOS: &str = "^";
const EOS: &str = "$";
const PAD: &str = "_";
const MAX_WAV_VALUE: f32 = 32767.0;

static ORT_ENV: OnceLock<Result<Environment, String>> = OnceLock::new();

#[derive(Debug, Deserialize)]
struct RawConfig {
    audio: AudioCfg,
    #[serde(default)]
    espeak: EspeakCfg,
    #[serde(default = "default_phoneme_type")]
    phoneme_type: String,
    #[serde(default = "default_one")]
    num_speakers: u64,
    #[serde(default)]
    default_speaker_id: i64,
    #[serde(default)]
    inference: InferenceCfg,
    phoneme_id_map: HashMap<String, Vec<i64>>,
    #[serde(default)]
    vowel_clusters: Vec<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct AudioCfg {
    sample_rate: u32,
}

#[derive(Debug, Default, Deserialize)]
struct EspeakCfg {
    #[serde(default)]
    voice: String,
}

#[derive(Debug, Deserialize)]
struct InferenceCfg {
    #[serde(default = "default_noise_scale")]
    noise_scale: f32,
    #[serde(default = "default_length_scale")]
    length_scale: f32,
    #[serde(default = "default_noise_w")]
    noise_w: f32,
}

impl Default for InferenceCfg {
    fn default() -> Self {
        Self {
            noise_scale: default_noise_scale(),
            length_scale: default_length_scale(),
            noise_w: default_noise_w(),
        }
    }
}

fn default_phoneme_type() -> String {
    "espeak".to_string()
}
fn default_one() -> u64 {
    1
}
fn default_noise_scale() -> f32 {
    0.667
}
fn default_length_scale() -> f32 {
    1.0
}
fn default_noise_w() -> f32 {
    0.8
}

pub struct PiperVoice {
    session: Session,
    script_dir: PathBuf,
    sample_rate: u32,
    espeak_voice: String,
    phoneme_type: String,
    num_speakers: u64,
    default_speaker_id: i64,
    scales: [f32; 3],
    phoneme_id_map: HashMap<String, Vec<i64>>,
    vowel_clusters: HashSet<Vec<String>>,
}

pub fn detect_physical_cores() -> usize {
    let available = std::thread::available_parallelism().map_or(4, usize::from);
    let max_threads = available.clamp(1, 64);

    if let Ok(raw) = std::env::var("SIMPLE_TTS_THREADS") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            if let Ok(v) = trimmed.parse::<usize>() {
                if v > 0 {
                    return v.min(max_threads);
                }
            }
            eprintln!("[tts] SIMPLE_TTS_THREADS inválido ({trimmed:?}); detectando núcleos físicos.");
        }
    }

    let mut cores = HashSet::new();
    if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if let Some(rest) = s.strip_prefix("cpu") {
                if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                    let topo = entry.path().join("topology");
                    if let (Ok(pkg), Ok(core)) = (
                        fs::read_to_string(topo.join("physical_package_id")),
                        fs::read_to_string(topo.join("core_id")),
                    ) {
                        cores.insert((pkg.trim().to_string(), core.trim().to_string()));
                    }
                }
            }
        }
    }

    let phys = if !cores.is_empty() {
        cores.len()
    } else {
        (available / 2).max(1)
    };
    phys.min(available).clamp(1, 8)
}

fn ensure_ort_env(script_dir: &Path) -> Result<&'static Environment, String> {
    let res = ORT_ENV.get_or_init(|| {
        let candidates = [
            std::env::var("ORT_DYLIB_PATH").ok().map(PathBuf::from),
            Some(script_dir.join(".libonnxruntime-simple-tts.so")),
            Some(script_dir.join("libonnxruntime.so")),
            Some(PathBuf::from("libonnxruntime.so")),
        ];
        let mut last_err = String::new();
        for cand in candidates.into_iter().flatten() {
            if cand.components().count() > 1 && !cand.is_file() {
                continue;
            }
            match ort::init_from(&cand) {
                Ok(builder) => match builder.with_name("simple-tts").build() {
                    Ok(env) => return Ok(env),
                    Err(e) => return Err(format!("ort env build: {e}")),
                },
                Err(e) => last_err = format!("{}: {e}", cand.display()),
            }
        }
        Err(format!("falha ao carregar libonnxruntime.so ({last_err})"))
    });
    res.as_ref().map_err(Clone::clone)
}

impl PiperVoice {
    pub fn load(model_path: &Path, script_dir: &Path) -> Result<Self, String> {
        let env = ensure_ort_env(script_dir)?;

        let cfg_path = PathBuf::from(format!("{}.json", model_path.display()));
        let cfg_str = fs::read_to_string(&cfg_path)
            .map_err(|e| format!("falha ao ler {}: {e}", cfg_path.display()))?;
        let cfg: RawConfig = serde_json::from_str(&cfg_str)
            .map_err(|e| format!("JSON inválido em {}: {e}", cfg_path.display()))?;

        if cfg.audio.sample_rate == 0 || cfg.audio.sample_rate > 192_000 {
            return Err(format!("sample_rate inválido em {}: {}", cfg_path.display(), cfg.audio.sample_rate));
        }

        let threads = detect_physical_cores();
        let session = Session::builder(env)
            .map_err(|e| format!("ort Session::builder: {e}"))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| format!("ort optimization level: {e}"))?
            .with_intra_threads(threads)
            .map_err(|e| format!("ort intra_threads: {e}"))?
            .with_inter_threads(1)
            .map_err(|e| format!("ort inter_threads: {e}"))?
            .commit_from_file(model_path)
            .map_err(|e| format!("falha ao carregar {}: {e}", model_path.display()))?;

        let vowel_clusters: HashSet<Vec<String>> = cfg.vowel_clusters.into_iter().collect();

        Ok(Self {
            session,
            script_dir: script_dir.to_path_buf(),
            sample_rate: cfg.audio.sample_rate,
            espeak_voice: cfg.espeak.voice,
            phoneme_type: cfg.phoneme_type,
            num_speakers: cfg.num_speakers,
            default_speaker_id: cfg.default_speaker_id,
            scales: [
                cfg.inference.noise_scale,
                cfg.inference.length_scale,
                cfg.inference.noise_w,
            ],
            phoneme_id_map: cfg.phoneme_id_map,
            vowel_clusters,
        })
    }

    pub fn phonemize(&self, text: &str) -> Result<Vec<Vec<String>>, String> {
        if self.phoneme_type == "text" {
            let tokens: Vec<String> = text.nfd().map(|c| c.to_string()).collect();
            return Ok(if tokens.is_empty() { Vec::new() } else { vec![tokens] });
        }
        espeak::phonemize(&self.script_dir, &self.espeak_voice, text, &self.vowel_clusters)
    }

    pub fn phonemes_to_ids(&self, phonemes: &[String]) -> Vec<i64> {
        let mut ids = Vec::with_capacity(phonemes.len() * 2 + 3);
        if let Some(v) = self.phoneme_id_map.get(BOS) {
            ids.extend_from_slice(v);
        }
        if let Some(v) = self.phoneme_id_map.get(PAD) {
            ids.extend_from_slice(v);
        }
        for p in phonemes {
            if let Some(v) = self.phoneme_id_map.get(p) {
                ids.extend_from_slice(v);
                if let Some(pad) = self.phoneme_id_map.get(PAD) {
                    ids.extend_from_slice(pad);
                }
            }
        }
        if let Some(v) = self.phoneme_id_map.get(EOS) {
            ids.extend_from_slice(v);
        }
        ids
    }

    fn infer_pcm(&mut self, ids: &[i64]) -> Result<Vec<u8>, String> {
        let n = ids.len();
        let lengths = [n as i64];

        let input_t = TensorRef::from_array_view(([1usize, n], ids))
            .map_err(|e| format!("tensor input: {e}"))?;
        let lengths_t = TensorRef::from_array_view(([1usize], lengths.as_slice()))
            .map_err(|e| format!("tensor input_lengths: {e}"))?;
        let scales_t = TensorRef::from_array_view(([3usize], self.scales.as_slice()))
            .map_err(|e| format!("tensor scales: {e}"))?;

        let outputs = if self.num_speakers > 1 {
            let sid = [self.default_speaker_id];
            let sid_t = TensorRef::from_array_view(([1usize], sid.as_slice()))
                .map_err(|e| format!("tensor sid: {e}"))?;
            self.session
                .run(ort::inputs![
                    "input" => input_t,
                    "input_lengths" => lengths_t,
                    "scales" => scales_t,
                    "sid" => sid_t,
                ])
                .map_err(|e| format!("ort run: {e}"))?
        } else {
            self.session
                .run(ort::inputs![
                    "input" => input_t,
                    "input_lengths" => lengths_t,
                    "scales" => scales_t,
                ])
                .map_err(|e| format!("ort run: {e}"))?
        };

        if outputs.len() == 0 {
            return Err("modelo ONNX retornou 0 saídas".to_string());
        }
        let (shape, samples) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("extract output tensor: {e}"))?;
        if shape.iter().any(|&d| d <= 0) {
            return Ok(Vec::new());
        }

        Ok(float_to_pcm16_normalized(samples))
    }

    /// Synthesize text sentence by sentence, invoking `on_chunk(rate, channels, pcm_bytes)` immediately.
    pub fn synthesize_stream<F, C>(&mut self, text: &str, mut cancelled: C, mut on_chunk: F) -> Result<(), String>
    where
        C: FnMut() -> bool,
        F: FnMut(u32, u16, Vec<u8>) -> bool,
    {
        let sentences = self.phonemize(text)?;
        let rate = self.sample_rate;
        for phonemes in sentences {
            if cancelled() {
                return Ok(());
            }
            if phonemes.is_empty() {
                continue;
            }
            let ids = self.phonemes_to_ids(&phonemes);
            if ids.is_empty() {
                continue;
            }
            let pcm = self.infer_pcm(&ids)?;
            if cancelled() {
                return Ok(());
            }
            if !pcm.is_empty() && !on_chunk(rate, 1, pcm) {
                return Ok(());
            }
        }
        Ok(())
    }
}

fn float_to_pcm16_normalized(samples: &[f32]) -> Vec<u8> {
    if samples.is_empty() {
        return Vec::new();
    }
    let mut max_abs = 0.0f32;
    for &s in samples {
        if s.is_finite() {
            let a = s.abs();
            if a > max_abs {
                max_abs = a;
            }
        }
    }
    let mut pcm = Vec::with_capacity(samples.len() * 2);
    if max_abs < 1e-8 {
        pcm.resize(samples.len() * 2, 0);
        return pcm;
    }
    let scale = MAX_WAV_VALUE / max_abs;
    for &s in samples {
        let clean = if s.is_finite() { s } else { 0.0 };
        let v = (clean * scale).clamp(-MAX_WAV_VALUE, MAX_WAV_VALUE) as i16;
        pcm.extend_from_slice(&v.to_le_bytes());
    }
    pcm
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm16_normalizes_and_sanitizes_non_finite() {
        let samples = [0.0f32, 0.5, -0.25, f32::NAN, f32::INFINITY];
        let pcm = float_to_pcm16_normalized(&samples);
        assert_eq!(pcm.len(), samples.len() * 2);
        let vals: Vec<i16> = pcm
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(vals[0], 0);
        assert_eq!(vals[1], 32767);
        assert_eq!(vals[2], -16383);
        assert_eq!(vals[3], 0);
        assert_eq!(vals[4], 0);
    }

    #[test]
    fn pcm16_silence_does_not_divide_by_zero() {
        let pcm = float_to_pcm16_normalized(&[0.0, 1e-12, -1e-12]);
        assert_eq!(pcm, vec![0u8; 6]);
    }
}
