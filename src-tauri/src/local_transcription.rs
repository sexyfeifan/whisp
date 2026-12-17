use anyhow::{Context, Result};
use serde::Serialize;
use std::path::Path;

use crate::recorder::RecordedAudio;
use crate::settings::AppSettings;
use crate::whisper::{ModelInfo, WhisperConfig, WhisperEngine, WhisperResult};

fn stored_config(config_json: &str) -> WhisperConfig {
    serde_json::from_str(config_json).unwrap_or_default()
}

fn preferred_model(installed: &[ModelInfo]) -> Option<&ModelInfo> {
    // Prefer a lightweight multilingual model for a first offline session.
    installed
        .iter()
        .filter(|model| model.size_bytes > 0 && Path::new(&model.path).is_file())
        .min_by_key(|model| (model.name.ends_with(".en"), model.size_bytes))
}

fn usable_model(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

pub fn transcription_prompt(settings: &AppSettings) -> String {
    let base = settings.whisper_prompt.trim();
    if !settings.vocabulary_enabled || settings.vocabulary.is_empty() {
        return base.to_string();
    }

    let terms = settings.vocabulary.join(", ");
    if base.is_empty() {
        format!("Vocabulary: {terms}")
    } else {
        format!("{base}\nVocabulary: {terms}")
    }
}

pub fn selected_config(settings: &AppSettings) -> Result<WhisperConfig> {
    if !cfg!(feature = "offline-whisper") {
        anyhow::bail!("This build does not include offline Whisper.");
    }

    let mut config = stored_config(&settings.whisper_config_json);
    if !usable_model(&config.model_path) {
        let models = WhisperEngine::list_models()?;
        config.model_path = preferred_model(&models)
            .context("Download a local Whisper model in Recording settings first.")?
            .path
            .clone();
    }

    if !settings.language.is_empty() && settings.language != "auto" {
        config.language.clone_from(&settings.language);
    }
    let prompt = transcription_prompt(settings);
    if !prompt.is_empty() {
        config.prompt = if config.prompt.trim().is_empty() {
            prompt
        } else {
            format!("{}\n{}", config.prompt.trim(), prompt)
        };
    }
    config.prompt.retain(|character| character != '\0');
    Ok(config)
}

pub fn model_name(config: &WhisperConfig) -> String {
    Path::new(&config.model_path)
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("Whisper")
        .to_string()
}

pub async fn transcribe_audio(audio: RecordedAudio, config: WhisperConfig) -> Result<WhisperResult> {
    tokio::task::spawn_blocking(move || {
        let engine = WhisperEngine::new();
        engine.set_config(config);
        engine.transcribe(&audio.samples, audio.sample_rate)
    })
    .await
    .context("Local Whisper worker stopped")?
}

pub async fn transcribe_wav(wav: impl Into<std::sync::Arc<Vec<u8>>>, config: WhisperConfig) -> Result<WhisperResult> {
    let wav = wav.into();
    tokio::task::spawn_blocking(move || {
        let audio = decode_wav(&wav)?;
        let engine = WhisperEngine::new();
        engine.set_config(config);
        let result = engine.transcribe(&audio.samples, audio.sample_rate)?;
        anyhow::ensure!(
            !result.text.trim().is_empty(),
            "No speech was recognized in the audio file"
        );
        Ok(result)
    })
    .await
    .context("Local Whisper worker stopped")?
}

fn decode_wav(wav: &[u8]) -> Result<RecordedAudio> {
    let reader = hound::WavReader::new(std::io::Cursor::new(wav))
        .context("On-device file transcription requires a PCM WAV file")?;
    let spec = reader.spec();
    let channels = usize::from(spec.channels);
    anyhow::ensure!(channels > 0 && spec.sample_rate > 0, "Invalid WAV audio format");
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader.into_samples::<f32>().collect::<Result<Vec<_>, _>>()?,
        hound::SampleFormat::Int => {
            anyhow::ensure!((1..=32).contains(&spec.bits_per_sample), "Unsupported WAV bit depth");
            let scale = 2_f32.powi(i32::from(spec.bits_per_sample) - 1);
            reader
                .into_samples::<i32>()
                .map(|sample| sample.map(|value| value as f32 / scale))
                .collect::<Result<Vec<_>, _>>()?
        }
    };

    let samples = if channels == 1 {
        samples
    } else {
        samples
            .chunks(channels)
            .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
            .collect()
    };
    Ok(RecordedAudio {
        samples,
        sample_rate: spec.sample_rate,
    })
}

#[derive(Serialize)]
pub struct LocalTranscriptionStatus {
    supported: bool,
    selected_model_path: Option<String>,
    installed: Vec<ModelInfo>,
}

#[tauri::command]
pub fn local_transcription_status(config_json: String) -> Result<LocalTranscriptionStatus, String> {
    if !cfg!(feature = "offline-whisper") {
        return Ok(LocalTranscriptionStatus {
            supported: false,
            selected_model_path: None,
            installed: Vec::new(),
        });
    }

    let config = stored_config(&config_json);
    let mut installed = WhisperEngine::list_models().map_err(|error| error.to_string())?;
    installed.retain(|model| model.size_bytes > 0 && Path::new(&model.path).is_file());
    let selected_model_path = if usable_model(&config.model_path) {
        if !installed.iter().any(|model| model.path == config.model_path) {
            let size_bytes = std::fs::metadata(&config.model_path)
                .map(|metadata| metadata.len())
                .unwrap_or_default();
            installed.push(ModelInfo {
                name: model_name(&config),
                path: config.model_path.clone(),
                size_bytes,
            });
        }
        Some(config.model_path)
    } else {
        preferred_model(&installed).map(|model| model.path.clone())
    };

    Ok(LocalTranscriptionStatus {
        supported: true,
        selected_model_path,
        installed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vocabulary_prompt_uses_custom_terms_only_when_enabled() {
        let mut settings = AppSettings {
            whisper_prompt: "简体中文".to_string(),
            vocabulary: vec!["蓝岛影业".to_string(), "Whisp".to_string()],
            ..AppSettings::default()
        };
        assert_eq!(transcription_prompt(&settings), "简体中文");
        settings.vocabulary_enabled = true;
        assert_eq!(transcription_prompt(&settings), "简体中文\nVocabulary: 蓝岛影业, Whisp");
    }

    #[test]
    fn wav_import_downmixes_stereo_audio() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mut writer = hound::WavWriter::new(
            &mut bytes,
            hound::WavSpec {
                channels: 2,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for sample in [8192_i16, 24576, 16384, -16384] {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        let decoded = decode_wav(bytes.get_ref()).unwrap();
        assert_eq!(decoded.sample_rate, 44_100);
        assert_eq!(decoded.samples, [0.5, 0.0]);
    }

    #[test]
    fn installed_model_prefers_lightweight_multilingual_model() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_string_lossy().into_owned();
        let installed = [
            ModelInfo {
                name: "ggml-tiny.en".into(),
                path: path.clone(),
                size_bytes: 1,
            },
            ModelInfo {
                name: "ggml-small".into(),
                path: path.clone(),
                size_bytes: 4,
            },
            ModelInfo {
                name: "ggml-base".into(),
                path,
                size_bytes: 2,
            },
        ];
        assert_eq!(preferred_model(&installed).unwrap().name, "ggml-base");
    }
}
