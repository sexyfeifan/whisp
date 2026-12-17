use anyhow::{Context, Result};
use base64::Engine;
use reqwest::multipart;
use reqwest::{StatusCode, Url};
use std::borrow::Cow;
use std::path::Path;
use std::time::Duration;

/// Pre-warm HTTP connection by making a lightweight HEAD request.
/// Establishes TCP+TLS handshake so the connection is ready when transcription begins.
/// Returns a reqwest Client with connection pooling enabled.
pub async fn prewarm_connection(api_base_url: &str) -> reqwest::Client {
    let client = reqwest::Client::builder()
        .pool_max_idle_per_host(2)
        .timeout(Duration::from_secs(10))
        .build()
        .expect("Failed to build prewarm HTTP client");

    // Extract base URL for HEAD request (strip path components)
    let base_url = if let Ok(url) = Url::parse(api_base_url) {
        format!("{}://{}", url.scheme(), url.host_str().unwrap_or(""))
    } else {
        api_base_url.trim().trim_end_matches('/').to_string()
    };

    // Fire-and-forget HEAD request to establish connection
    match client.head(&base_url).send().await {
        Ok(resp) => {
            log::info!("Connection pre-warmed to {} (status: {})", base_url, resp.status());
        }
        Err(e) => {
            log::warn!("Connection pre-warm failed (non-fatal): {}", e);
        }
    }

    client
}

fn transcription_endpoint(api_base_url: &str) -> Result<Url> {
    let raw = api_base_url.trim();
    if raw.is_empty() {
        anyhow::bail!("API base URL is empty");
    }

    if raw.ends_with("/audio/transcriptions") {
        return Url::parse(raw).context("Invalid API base URL");
    }

    let base = raw.trim_end_matches('/');
    let with_version = if base.ends_with("/v1") {
        base.to_string()
    } else {
        format!("{}/v1", base)
    };

    let endpoint = format!("{}/audio/transcriptions", with_version.trim_end_matches('/'));
    Url::parse(&endpoint).context("Invalid API base URL")
}

pub fn provider_name(api_base_url: &str) -> String {
    let raw = api_base_url.trim().to_ascii_lowercase();
    if raw.contains("openai.com") {
        "OpenAI".to_string()
    } else if raw.contains("groq.com") {
        "Groq".to_string()
    } else if raw.contains("fireworks.ai") {
        "Fireworks".to_string()
    } else if raw.contains("deepgram.com") {
        "Deepgram".to_string()
    } else if raw.contains("googleapis.com") || raw.contains("vertexai") {
        "Google Cloud".to_string()
    } else if raw.contains("xiaomimimo.com") {
        "MiMo".to_string()
    } else {
        "Custom".to_string()
    }
}

fn is_mimo_asr(model: &str) -> bool {
    model.trim().eq_ignore_ascii_case("mimo-v2.5-asr")
}

fn mimo_endpoint(api_base_url: &str) -> Result<Url> {
    let raw = api_base_url.trim();
    if raw.is_empty() {
        anyhow::bail!("API base URL is empty");
    }
    let endpoint = if raw.ends_with("/chat/completions") {
        raw.to_string()
    } else {
        format!("{}/chat/completions", raw.trim_end_matches('/'))
    };
    Url::parse(&endpoint).context("Invalid API base URL")
}

#[derive(Clone, Copy)]
pub struct AudioInput<'a> {
    data: &'a [u8],
    file_name: &'a str,
    mime: &'static str,
}

impl<'a> AudioInput<'a> {
    fn wav(data: &'a [u8]) -> Self {
        Self {
            data,
            file_name: "audio.wav",
            mime: "audio/wav",
        }
    }

    pub fn from_file(data: &'a [u8], name: &'a str) -> Result<Self> {
        let path = Path::new(name);
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("Invalid audio filename")?;
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mime = match extension.as_str() {
            "wav" => "audio/wav",
            "mp3" | "mpga" | "mpeg" => "audio/mpeg",
            "m4a" | "mp4" => "audio/mp4",
            "ogg" | "opus" => "audio/ogg",
            "flac" => "audio/flac",
            "webm" => "audio/webm",
            "aac" => "audio/aac",
            "wma" => "audio/x-ms-wma",
            _ if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WAVE") => return Ok(Self::wav(data)),
            _ => anyhow::bail!("Unsupported audio format: {file_name}"),
        };
        Ok(Self { data, file_name, mime })
    }

    fn wav_duration_secs(self) -> Option<f64> {
        if self.mime != "audio/wav" {
            return None;
        }
        let reader = hound::WavReader::new(self.data).ok()?;
        let rate = reader.spec().sample_rate;
        // hound counts frames, so a stereo recording has the same duration as mono.
        (rate > 0).then(|| f64::from(reader.duration()) / f64::from(rate))
    }

    fn request_timeout(self, configured_secs: u64) -> Duration {
        // Compressed imports have no fixed byte rate. Keep the configured timeout
        // (and the existing 15 s floor) whenever the duration is unknown.
        let duration = self.wav_duration_secs();
        let dynamic_secs = (duration.unwrap_or_default() * 1.5) as u64;
        let timeout_secs = configured_secs.max(15).max(dynamic_secs);
        log::info!("Transcribe: audio_secs={duration:?}, timeout={timeout_secs}s, user_timeout={configured_secs}s");
        Duration::from_secs(timeout_secs)
    }
}

fn mimo_chunks(audio: AudioInput<'_>) -> Result<Vec<Cow<'_, [u8]>>> {
    const MAX_AUDIO_BYTES: usize = 6_000_000;
    match audio.mime {
        "audio/wav" if audio.data.len() > MAX_AUDIO_BYTES => split_wav_into_chunks(audio.data, MAX_AUDIO_BYTES),
        "audio/mpeg" if audio.data.len() > 7_500_000 => {
            anyhow::bail!("MiMo MP3 exceeds its upload size limit. Import a shorter MP3 or use PCM WAV.")
        }
        "audio/mpeg" | "audio/wav" => Ok(vec![Cow::Borrowed(audio.data)]),
        _ => anyhow::bail!("MiMo speech recognition accepts WAV and MP3 files."),
    }
}

fn build_mimo_json(audio: AudioInput<'_>, model: &str, language: Option<&str>) -> serde_json::Value {
    use base64::engine::general_purpose::STANDARD;
    let encoded = STANDARD.encode(audio.data);
    let format = if audio.mime == "audio/mpeg" { "mp3" } else { "wav" };
    let data_url = format!("data:audio/{format};base64,{encoded}");

    let lang = match language {
        Some(l) if l != "auto" => l.to_string(),
        _ => "auto".to_string(),
    };

    serde_json::json!({
        "model": model,
        "messages": [
            {
                "role": "user",
                "content": [
                    {
                        "type": "input_audio",
                        "input_audio": {
                            "data": data_url
                        }
                    }
                ]
            }
        ],
        "asr_options": {
            "language": lang
        }
    })
}

fn extract_mimo_text(json: &serde_json::Value) -> Result<String> {
    if let Some(err) = json.get("error") {
        let msg = err
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown error");
        anyhow::bail!("MiMo API error: {}", msg);
    }
    json.pointer("/choices/0/message/content")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| anyhow::anyhow!("Missing transcription text in MiMo response"))
}

fn build_form(
    audio: AudioInput<'_>,
    model: &str,
    language: Option<&str>,
    prompt: Option<&str>,
) -> Result<multipart::Form> {
    let file_part = multipart::Part::bytes(audio.data.to_vec())
        .file_name(audio.file_name.to_owned())
        .mime_str(audio.mime)?;

    let mut form = multipart::Form::new()
        .part("file", file_part)
        .text("model", model.to_string());

    if let Some(lang) = language {
        if lang != "auto" {
            form = form.text("language", lang.to_string());
        }
    }

    if let Some(p) = prompt {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            form = form.text("prompt", trimmed.to_string());
        }
    }

    Ok(form)
}

fn extract_text(json: &serde_json::Value) -> Option<String> {
    let candidates = [
        json.get("text").and_then(serde_json::Value::as_str),
        json.get("transcript").and_then(serde_json::Value::as_str),
        json.pointer("/results/channels/0/alternatives/0/transcript")
            .and_then(serde_json::Value::as_str),
        json.pointer("/results/alternatives/0/transcript")
            .and_then(serde_json::Value::as_str),
        json.pointer("/choices/0/message/content")
            .and_then(serde_json::Value::as_str),
    ];

    candidates
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

#[allow(dead_code)]
fn should_retry_status(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

fn backoff_duration(attempt: u8) -> Duration {
    Duration::from_millis(400 * 2u64.saturating_pow(attempt as u32))
}

fn shorten_error_body(body: String) -> String {
    let trimmed = body.trim();
    if trimmed.len() <= 500 {
        trimmed.to_string()
    } else {
        let end = trimmed.floor_char_boundary(500);
        format!("{}…", &trimmed[..end])
    }
}

/// Validate API key by sending a tiny silent WAV to the transcription endpoint.
pub async fn validate_api_key(client: &reqwest::Client, api_key: &str, api_base_url: &str, model: &str) -> Result<()> {
    let wav = generate_silent_wav();
    let model = if model.trim().is_empty() { "whisper-1" } else { model };

    let resp = if is_mimo_asr(model) {
        let endpoint = mimo_endpoint(api_base_url)?;
        let json_body = build_mimo_json(AudioInput::wav(&wav), model, None);
        client
            .post(endpoint)
            .header("api-key", api_key)
            .timeout(Duration::from_secs(15))
            .json(&json_body)
            .send()
            .await
            .context("Network error")?
    } else {
        let form = build_form(AudioInput::wav(&wav), model, None, None)?;
        let endpoint = transcription_endpoint(api_base_url)?;
        client
            .post(endpoint)
            .bearer_auth(api_key)
            .timeout(Duration::from_secs(15))
            .multipart(form)
            .send()
            .await
            .context("Network error")?
    };

    let status = resp.status();
    if status == StatusCode::UNAUTHORIZED {
        anyhow::bail!("Invalid API key");
    }
    if status == StatusCode::FORBIDDEN {
        anyhow::bail!("The server rejected this API key");
    }

    let body_text = if status.is_success() {
        String::new()
    } else {
        resp.text().await.unwrap_or_default()
    };
    let body = shorten_error_body(body_text);

    // 404 = endpoint not found (real error)
    if status == StatusCode::NOT_FOUND {
        anyhow::bail!(
            "Endpoint not found (HTTP 404). Check your API Base URL.\nDetails: {}",
            body
        );
    }
    // 405/415 = method or media type not supported (real error)
    if matches!(
        status,
        StatusCode::METHOD_NOT_ALLOWED | StatusCode::UNSUPPORTED_MEDIA_TYPE
    ) {
        anyhow::bail!(
            "The server rejected the request format (HTTP {}). Your API URL may be incorrect.\nDetails: {}",
            status.as_u16(),
            body
        );
    }
    // 400/422 = server recognized the request but rejected the probe audio (likely config is OK)
    if matches!(status, StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY) {
        anyhow::bail!(
            "Connection successful but probe was rejected (HTTP {}). Your configuration is likely correct — save and try a real recording.\nDetails: {}",
            status.as_u16(),
            body
        );
    }
    if matches!(status, StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE) {
        anyhow::bail!(
            "The upstream service is temporarily overloaded (HTTP {}). Your configuration is likely correct. Save your settings and try a real recording.\nDetails: {}",
            status.as_u16(),
            body
        );
    }
    if !status.is_success() {
        anyhow::bail!("{}", body);
    }
    Ok(())
}

/// Generate a minimal valid WAV file (0.5s silence, 16kHz mono 16-bit).
fn generate_silent_wav() -> Vec<u8> {
    let sample_rate: u32 = 16000;
    let num_samples: u32 = sample_rate / 2;
    let data_size = num_samples * 2;
    let file_size = 36 + data_size;

    let mut buf = Vec::with_capacity(file_size as usize + 8);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&file_size.to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_size.to_le_bytes());
    buf.resize(buf.len() + data_size as usize, 0);
    buf
}

struct WavData<'a> {
    header: &'a [u8],
    samples: &'a [u8],
    block_alignment: usize,
}

/// Find the PCM data and retain the actual frame size for multi-channel WAVs.
fn parse_wav_data_chunk(wav: &[u8]) -> Option<WavData<'_>> {
    if !wav.starts_with(b"RIFF") || wav.get(8..12) != Some(b"WAVE") {
        return None;
    }
    let mut position: usize = 12;
    let mut block_alignment = None;
    while let Some(header) = wav.get(position..position.checked_add(8)?) {
        let size = u32::from_le_bytes(header[4..8].try_into().ok()?) as usize;
        let start = position + 8;
        let end = start.checked_add(size)?;
        let payload = wav.get(start..end)?;
        match &header[..4] {
            b"fmt " => {
                let alignment = u16::from_le_bytes(payload.get(12..14)?.try_into().ok()?) as usize;
                block_alignment = (alignment > 0).then_some(alignment);
            }
            b"data" => {
                let block_alignment = block_alignment?;
                if payload.is_empty() || !payload.len().is_multiple_of(block_alignment) {
                    return None;
                }
                return Some(WavData {
                    header: &wav[..start],
                    samples: payload,
                    block_alignment,
                });
            }
            _ => {}
        }
        position = end.checked_add(size % 2)?;
    }
    None
}

fn split_wav_into_chunks(wav: &[u8], limit: usize) -> Result<Vec<Cow<'_, [u8]>>> {
    let wav = parse_wav_data_chunk(wav).context("Cannot split this WAV file. Export it as PCM WAV and try again.")?;
    let room = limit.saturating_sub(wav.header.len() + 1);
    let chunk_size = room - room % wav.block_alignment;
    anyhow::ensure!(chunk_size > 0, "The WAV header is too large to split");

    let mut chunks = Vec::new();
    for samples in wav.samples.chunks(chunk_size) {
        let pad = samples.len() % 2;
        let mut chunk = Vec::with_capacity(wav.header.len() + samples.len() + pad);
        chunk.extend_from_slice(wav.header);
        let riff_size = (wav.header.len() + samples.len() + pad - 8) as u32;
        chunk[4..8].copy_from_slice(&riff_size.to_le_bytes());
        let size_field = wav.header.len() - 4;
        chunk[size_field..].copy_from_slice(&(samples.len() as u32).to_le_bytes());
        chunk.extend_from_slice(samples);
        if pad > 0 {
            chunk.push(0);
        }
        chunks.push(Cow::Owned(chunk));
    }
    Ok(chunks)
}

pub async fn transcribe_audio(
    client: &reqwest::Client,
    api_key: &str,
    api_base_url: &str,
    model: &str,
    wav_data: &[u8],
    language: Option<&str>,
    prompt: Option<&str>,
    timeout_secs: u64,
    retry_count: u8,
) -> Result<String> {
    transcribe_input(
        client,
        api_key,
        api_base_url,
        model,
        AudioInput::wav(wav_data),
        language,
        prompt,
        timeout_secs,
        retry_count,
    )
    .await
}

pub async fn transcribe_input(
    client: &reqwest::Client,
    api_key: &str,
    api_base_url: &str,
    model: &str,
    audio: AudioInput<'_>,
    language: Option<&str>,
    prompt: Option<&str>,
    timeout_secs: u64,
    retry_count: u8,
) -> Result<String> {
    let attempts = retry_count.saturating_add(1);

    if is_mimo_asr(model) {
        let endpoint = mimo_endpoint(api_base_url)?;
        let chunks = mimo_chunks(audio)?;
        let is_chunked = chunks.len() > 1;

        let mut all_texts = Vec::new();

        for chunk_data in &chunks {
            let chunk = AudioInput {
                data: chunk_data,
                ..audio
            };
            let timeout = chunk.request_timeout(timeout_secs);
            for attempt in 0..attempts {
                let json_body = build_mimo_json(chunk, model, language);
                let response = client
                    .post(endpoint.clone())
                    .header("api-key", api_key)
                    .timeout(timeout)
                    .json(&json_body)
                    .send()
                    .await;

                match response {
                    Ok(resp) if resp.status().is_success() => {
                        let json: serde_json::Value = resp.json().await.context("Failed to parse MiMo API response")?;
                        let text = extract_mimo_text(&json)?;
                        all_texts.push(text);
                        break;
                    }
                    Ok(resp) => {
                        let status = resp.status();
                        let body = shorten_error_body(resp.text().await.unwrap_or_default());
                        if attempt + 1 < attempts && should_retry_status(status) {
                            tokio::time::sleep(backoff_duration(attempt)).await;
                            continue;
                        }
                        anyhow::bail!("MiMo API error {}: {}", status, body);
                    }
                    Err(error) => {
                        if attempt + 1 < attempts {
                            tokio::time::sleep(backoff_duration(attempt)).await;
                            continue;
                        }
                        anyhow::bail!("Failed to send MiMo transcription request: {}", error);
                    }
                }
            }
        }

        if is_chunked {
            return Ok(all_texts.join(" "));
        } else {
            return all_texts
                .into_iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("Transcription returned empty result"));
        }
    } else {
        let endpoint = transcription_endpoint(api_base_url)?;
        let timeout = audio.request_timeout(timeout_secs);
        for attempt in 0..attempts {
            let form = build_form(audio, model, language, prompt)?;
            let response = client
                .post(endpoint.clone())
                .bearer_auth(api_key)
                .timeout(timeout)
                .multipart(form)
                .send()
                .await;

            match response {
                Ok(resp) if resp.status().is_success() => {
                    let json: serde_json::Value = resp.json().await.context("Failed to parse API response")?;
                    if let Some(text) = extract_text(&json) {
                        return Ok(text);
                    }
                    anyhow::bail!("Missing transcription text in response");
                }
                Ok(resp) => {
                    let status = resp.status();
                    let body = shorten_error_body(resp.text().await.unwrap_or_default());
                    if attempt + 1 < attempts && should_retry_status(status) {
                        tokio::time::sleep(backoff_duration(attempt)).await;
                        continue;
                    }
                    anyhow::bail!("API error {}: {}", status, body);
                }
                Err(error) => {
                    if attempt + 1 < attempts {
                        tokio::time::sleep(backoff_duration(attempt)).await;
                        continue;
                    }
                    anyhow::bail!("Failed to send transcription request: {}", error);
                }
            }
        }
    }

    anyhow::bail!("Transcription failed after retries")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn silent_pcm(sample_rate: u32, channels: u16, seconds: u32) -> Vec<u8> {
        let spec = hound::WavSpec {
            channels,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut buffer = std::io::Cursor::new(Vec::new());
        let mut writer = hound::WavWriter::new(&mut buffer, spec).unwrap();
        for _ in 0..sample_rate * seconds * u32::from(channels) {
            writer.write_sample(0_i16).unwrap();
        }
        writer.finalize().unwrap();
        buffer.into_inner()
    }

    #[test]
    fn timeout_scales_with_wav_duration_across_sample_rates_and_channels() {
        for (sample_rate, channels) in [(16_000, 1), (44_100, 1), (48_000, 1), (48_000, 2)] {
            let wav = silent_pcm(sample_rate, channels, 60);
            let audio = AudioInput::wav(&wav);
            assert_eq!(audio.request_timeout(30), Duration::from_secs(90));
            assert_eq!(audio.request_timeout(120), Duration::from_secs(120));
        }
    }

    #[test]
    fn mimo_timeout_uses_the_duration_of_each_request() {
        let wav = silent_pcm(48_000, 2, 40);
        let chunks = mimo_chunks(AudioInput::wav(&wav)).unwrap();
        let timeouts: Vec<_> = chunks
            .iter()
            .map(|chunk| AudioInput::wav(chunk).request_timeout(10).as_secs())
            .collect();
        assert_eq!(timeouts, [46, 15]);
    }

    #[test]
    fn compressed_or_unreadable_audio_keeps_configured_timeout_and_floor() {
        let bytes = vec![0; 2_000_000];
        for filename in ["clip.mp3", "clip.m4a", "broken.wav"] {
            let audio = AudioInput::from_file(&bytes, filename).unwrap();
            assert_eq!(audio.request_timeout(45), Duration::from_secs(45));
            assert_eq!(audio.request_timeout(10), Duration::from_secs(15));
        }
    }

    #[test]
    fn cloud_import_preserves_audio_format_and_mimo_checks_supported_types() {
        let bytes = b"audio fixture";
        let mp3 = AudioInput::from_file(bytes, "clip.MP3").unwrap();
        assert_eq!(mp3.file_name, "clip.MP3");
        assert_eq!(mp3.mime, "audio/mpeg");
        let json = build_mimo_json(mp3, "mimo-v2.5-asr", None);
        assert!(json
            .pointer("/messages/0/content/0/input_audio/data")
            .unwrap()
            .as_str()
            .unwrap()
            .starts_with("data:audio/mp3;base64,"));
        let mp4 = AudioInput::from_file(bytes, "clip.m4a").unwrap();
        assert_eq!(mp4.mime, "audio/mp4");
        assert!(mimo_chunks(mp4).is_err());
    }

    #[test]
    fn wav_chunks_keep_all_pcm_frames() {
        let source = generate_silent_wav();
        let original = parse_wav_data_chunk(&source).unwrap();
        let chunks = split_wav_into_chunks(&source, 1111).unwrap();
        assert!(chunks.len() > 1);
        let combined: Vec<_> = chunks
            .iter()
            .flat_map(|chunk| {
                assert!(chunk.len() <= 1111);
                parse_wav_data_chunk(chunk).unwrap().samples.iter().copied()
            })
            .collect();
        assert_eq!(combined, original.samples);
    }

    #[test]
    fn test_provider_name() {
        assert_eq!(provider_name("https://api.openai.com/v1"), "OpenAI");
        assert_eq!(provider_name("https://api.groq.com/openai/v1"), "Groq");
        assert_eq!(provider_name("https://api.fireworks.ai/v1"), "Fireworks");
        assert_eq!(provider_name("https://api.deepgram.com/v1"), "Deepgram");
        assert_eq!(provider_name("https://speech.googleapis.com/v1"), "Google Cloud");
        assert_eq!(provider_name("https://api.xiaomimimo.com/v1"), "MiMo");
        assert_eq!(provider_name("https://my-custom-api.com/v1"), "Custom");
    }

    #[test]
    fn test_provider_name_case_insensitive() {
        assert_eq!(provider_name("https://API.OPENAI.COM/v1"), "OpenAI");
        assert_eq!(provider_name("https://Api.Groq.Com/v1"), "Groq");
    }

    #[test]
    fn test_transcription_endpoint_standard() {
        let url = transcription_endpoint("https://api.openai.com/v1").unwrap();
        assert_eq!(url.as_str(), "https://api.openai.com/v1/audio/transcriptions");
    }

    #[test]
    fn test_transcription_endpoint_already_full() {
        let url = transcription_endpoint("https://api.openai.com/v1/audio/transcriptions").unwrap();
        assert_eq!(url.as_str(), "https://api.openai.com/v1/audio/transcriptions");
    }

    #[test]
    fn test_transcription_endpoint_no_v1() {
        let url = transcription_endpoint("https://api.example.com").unwrap();
        assert_eq!(url.as_str(), "https://api.example.com/v1/audio/transcriptions");
    }

    #[test]
    fn test_transcription_endpoint_empty() {
        assert!(transcription_endpoint("").is_err());
    }

    #[test]
    fn test_generate_silent_wav() {
        let wav = generate_silent_wav();
        assert!(wav.starts_with(b"RIFF"));
        assert!(wav.len() > 44); // At least header + some data
    }

    #[test]
    fn test_shorten_error_body_short() {
        assert_eq!(shorten_error_body("short error".to_string()), "short error");
    }

    #[test]
    fn test_shorten_error_body_long() {
        let long = "x".repeat(1000);
        let result = shorten_error_body(long);
        assert!(result.len() <= 503); // 500 + "…" (3 bytes UTF-8)
        assert!(result.ends_with('…'));
    }

    #[test]
    fn test_should_retry_status() {
        assert!(should_retry_status(StatusCode::TOO_MANY_REQUESTS));
        assert!(should_retry_status(StatusCode::INTERNAL_SERVER_ERROR));
        assert!(should_retry_status(StatusCode::BAD_GATEWAY));
        assert!(!should_retry_status(StatusCode::OK));
        assert!(!should_retry_status(StatusCode::BAD_REQUEST));
        assert!(!should_retry_status(StatusCode::UNAUTHORIZED));
    }

    #[test]
    fn test_backoff_duration() {
        let d0 = backoff_duration(0);
        let d1 = backoff_duration(1);
        let d2 = backoff_duration(2);
        assert!(d1 > d0);
        assert!(d2 > d1);
        assert_eq!(d0.as_millis(), 400);
        assert_eq!(d1.as_millis(), 800);
        assert_eq!(d2.as_millis(), 1600);
    }

    #[test]
    fn test_extract_text() {
        let json = serde_json::json!({"text": "hello world"});
        assert_eq!(extract_text(&json), Some("hello world".to_string()));

        let json2 = serde_json::json!({"transcript": "test transcript"});
        assert_eq!(extract_text(&json2), Some("test transcript".to_string()));

        let json3 = serde_json::json!({"choices": [{"message": {"content": "chat result"}}]});
        assert_eq!(extract_text(&json3), Some("chat result".to_string()));

        let json4 = serde_json::json!({"empty": true});
        assert_eq!(extract_text(&json4), None);
    }

    #[test]
    fn test_is_mimo_asr() {
        assert!(is_mimo_asr("mimo-v2.5-asr"));
        assert!(is_mimo_asr("MIMO-V2.5-ASR"));
        assert!(!is_mimo_asr("whisper-1"));
        assert!(!is_mimo_asr("gpt-4o-transcribe"));
    }
}
