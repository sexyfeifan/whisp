use anyhow::{Context, Result};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter};

use crate::recorder::{self, RecordedAudio};
use crate::transcribe;

const STREAMING_OVERLAP_MILLIS: usize = 500;

/// Configuration for real-time chunked streaming transcription.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct StreamingConfig {
    /// Whether streaming transcription is enabled.
    pub enabled: bool,
    /// Duration (in seconds) between chunk sends. Default: 2.
    pub chunk_duration_secs: u32,
    /// Language code for the transcription API (e.g., "en", "zh", "auto").
    pub language: String,
    /// Optional prompt to guide the transcription model.
    pub prompt: String,
    /// Use local Whisper model instead of cloud API.
    pub local_config: Option<crate::whisper::WhisperConfig>,
    /// Use VAD boundaries for smarter chunk splitting (split at speech pauses).
    pub vad_aware_chunking: bool,
}

impl Default for StreamingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            chunk_duration_secs: 2,
            language: "auto".to_string(),
            prompt: String::new(),
            local_config: None,
            vad_aware_chunking: true,
        }
    }
}

/// Accumulated state for real-time streaming transcription.
///
/// Tracks all samples captured since recording started, the index of the last
/// sent chunk, and the accumulated partial transcription text.
pub struct StreamingState {
    /// All samples accumulated since recording started.
    samples: Vec<f32>,
    /// Index into `samples` marking where the last sent chunk ended.
    last_sent_index: usize,
    /// Sample rate of the captured audio.
    sample_rate: u32,
    /// Accumulated partial text from all sent chunks so far.
    partial_text: String,
    /// Number of samples to overlap between consecutive chunks.
    /// Defaults to 8000 (0.5s at 16kHz) so words at chunk boundaries aren't split.
    overlap_samples: usize,
    /// Raw transcription text from the most recently sent chunk, used for
    /// deduplication against the overlapping region of the next chunk.
    last_chunk_text: String,
    /// Previous VAD speech-active state, for detecting speech→silence transitions.
    was_speech_active: bool,
    /// Sequence assigned to the next prepared chunk. Results use this value to
    /// preserve speech order when cloud requests finish out of order.
    next_sequence: u64,
}

impl StreamingState {
    /// Create a new streaming state for audio at the given sample rate.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            samples: Vec::new(),
            last_sent_index: 0,
            sample_rate,
            partial_text: String::new(),
            overlap_samples: overlap_samples_for_rate(sample_rate),
            last_chunk_text: String::new(),
            was_speech_active: false,
            next_sequence: 0,
        }
    }

    /// Update the sample rate (called when actual device rate is known).
    pub fn set_sample_rate(&mut self, rate: u32) {
        if rate > 0 {
            self.sample_rate = rate;
            self.overlap_samples = overlap_samples_for_rate(rate);
        }
    }

    /// Total accumulated duration in seconds.
    fn total_duration_secs(&self) -> f64 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        self.samples.len() as f64 / self.sample_rate as f64
    }

    /// Duration of unsent audio since the last chunk was sent, in seconds.
    fn duration_since_last_sent(&self) -> f64 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        (self.samples.len() - self.last_sent_index) as f64 / self.sample_rate as f64
    }

    /// Check whether a VAD boundary should trigger a chunk send.
    ///
    /// Returns `true` if:
    /// - VAD just transitioned from speech→silence AND we have >1 second of unsent audio, OR
    /// - Unsent audio reaches chunk_duration (safety valve for continuous speech)
    ///
    /// Also updates the internal `was_speech_active` tracking state.
    pub fn should_send_at_vad_boundary(&mut self, is_speech_active: bool, chunk_duration_secs: u32) -> bool {
        let was_active = self.was_speech_active;
        self.was_speech_active = is_speech_active;

        let duration_since = self.duration_since_last_sent();

        // Speech→silence transition: ideal time to send if we have enough audio
        if was_active && !is_speech_active && duration_since >= 1.0 {
            log::info!(
                "VAD boundary: speech→silence with {:.1}s unsent — triggering chunk send",
                duration_since
            );
            return true;
        }

        // Safety valve: send at the configured interval even if the speaker has
        // not paused. Waiting for 2× this interval made the first subtitle feel
        // several seconds slower than the selected setting.
        let max_wait = chunk_duration_secs.max(1) as f64;
        if duration_since >= max_wait {
            log::info!(
                "VAD safety valve: {:.1}s unsent exceeds {:.1}s max — forcing chunk send",
                duration_since,
                max_wait
            );
            return true;
        }

        false
    }
}

fn overlap_samples_for_rate(sample_rate: u32) -> usize {
    sample_rate as usize * STREAMING_OVERLAP_MILLIS / 1000
}

/// An immutable audio window ready to be recognized. Sequence numbers let the
/// caller run cloud requests concurrently and still commit text in speech order.
#[derive(Debug)]
pub struct PreparedStreamingChunk {
    pub sequence: u64,
    samples: Vec<f32>,
    sample_rate: u32,
}

/// Append newly captured audio without waiting for a network request.
pub fn append_streaming_samples(state: &Mutex<Option<StreamingState>>, new_samples: &[f32], sample_rate: u32) {
    if new_samples.is_empty() {
        return;
    }

    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = guard.as_mut() {
        st.set_sample_rate(sample_rate);
        st.samples.extend_from_slice(new_samples);
    }
}

/// Take one ready audio window from the accumulated samples. This is kept
/// separate from recognition so microphone draining remains responsive while
/// earlier requests are in flight.
pub fn prepare_streaming_chunk(
    state: &Mutex<Option<StreamingState>>,
    config: &StreamingConfig,
    is_vad_speech_active: Option<bool>,
) -> Option<PreparedStreamingChunk> {
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    let st = guard.as_mut()?;

    let should_send = if config.vad_aware_chunking {
        if let Some(vad_active) = is_vad_speech_active {
            st.should_send_at_vad_boundary(vad_active, config.chunk_duration_secs)
        } else {
            st.duration_since_last_sent() >= config.chunk_duration_secs.max(1) as f64
        }
    } else {
        st.duration_since_last_sent() >= config.chunk_duration_secs.max(1) as f64
    };

    if !should_send {
        return None;
    }

    let chunk_start = if st.last_sent_index > 0 {
        st.last_sent_index.saturating_sub(st.overlap_samples)
    } else {
        0
    };
    let samples = st.samples[chunk_start..].to_vec();
    if samples.is_empty() {
        return None;
    }

    let sequence = st.next_sequence;
    st.next_sequence += 1;
    let retain_from = st.samples.len().saturating_sub(st.overlap_samples);
    st.samples.drain(..retain_from);
    st.last_sent_index = st.samples.len();

    Some(PreparedStreamingChunk {
        sequence,
        samples,
        sample_rate: st.sample_rate,
    })
}

/// Remove overlapping text between consecutive transcription chunks.
///
/// When audio chunks overlap, the speech API may produce identical words at the
/// boundary. This function finds the longest suffix of `previous` that matches a
/// prefix of `current` and returns only the non-overlapping tail of `current`.
/// CJK text uses a two-character minimum because short chunks frequently do not
/// contain spaces; other scripts retain the safer four-character threshold.
fn deduplicate_overlap(previous: &str, current: &str) -> String {
    if previous.is_empty() || current.is_empty() {
        return current.to_string();
    }

    let prev_chars: Vec<char> = previous.chars().collect();
    let curr_chars: Vec<char> = current.chars().collect();
    let max_check = prev_chars.len().min(curr_chars.len());

    let minimum_overlap = if prev_chars.iter().chain(&curr_chars).any(|c| is_cjk(*c)) {
        2
    } else {
        4
    };

    if max_check < minimum_overlap {
        return current.to_string();
    }

    // Search from longest to shortest for a suffix/prefix match.
    for len in (minimum_overlap..=max_check).rev() {
        if prev_chars[prev_chars.len() - len..] == curr_chars[..len] {
            let remainder: String = curr_chars[len..].iter().collect();
            return remainder.trim_start().to_string();
        }
    }
    current.to_string()
}

/// Recognize one prepared audio window. Text merging and UI events happen in a
/// separate ordered commit step so multiple cloud requests may run at once.
pub async fn transcribe_streaming_chunk(
    chunk: PreparedStreamingChunk,
    config: &StreamingConfig,
    client: &reqwest::Client,
    api_key: &str,
    api_base_url: &str,
    model: &str,
    request_timeout_secs: u64,
    retry_count: u8,
) -> Result<String> {
    let audio = RecordedAudio {
        samples: chunk.samples,
        sample_rate: chunk.sample_rate,
    };
    if let Some(config) = config.local_config.clone() {
        return crate::local_transcription::transcribe_audio(audio, config)
            .await
            .map(|result| result.text);
    }

    let wav_data = recorder::encode_wav(&audio).context("Failed to encode streaming chunk to WAV")?;
    transcribe::transcribe_audio(
        client,
        api_key,
        api_base_url,
        model,
        &wav_data,
        (config.language != "auto").then_some(config.language.as_str()),
        (!config.prompt.trim().is_empty()).then_some(config.prompt.as_str()),
        request_timeout_secs,
        retry_count,
    )
    .await
    .context("Streaming chunk transcription failed")
}

fn is_cjk(character: char) -> bool {
    matches!(
        character,
        '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{AC00}'..='\u{D7AF}'
    )
}

fn should_insert_space(previous: &str, current: &str) -> bool {
    match (previous.chars().last(), current.chars().next()) {
        (Some(left), Some(right)) => left.is_ascii_alphanumeric() && right.is_ascii_alphanumeric(),
        _ => false,
    }
}

/// Merge one completed chunk into the cumulative preview and notify the
/// overlay. Callers must invoke this in sequence order.
pub fn commit_streaming_chunk(
    state: &Mutex<Option<StreamingState>>,
    chunk_text: String,
    app_handle: &AppHandle,
) -> String {
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    let st = match guard.as_mut() {
        Some(st) => st,
        None => return String::new(),
    };

    let deduped_text = deduplicate_overlap(&st.last_chunk_text, &chunk_text);
    st.last_chunk_text = chunk_text;

    if !deduped_text.is_empty() {
        if should_insert_space(&st.partial_text, &deduped_text) {
            st.partial_text.push(' ');
        }
        st.partial_text.push_str(&deduped_text);
    }

    let _ = app_handle.emit(
        "streaming-partial",
        serde_json::json!({
            "text": st.partial_text,
            "chunk_text": deduped_text,
        }),
    );

    deduped_text
}

pub fn reset_overlap_text(state: &Mutex<Option<StreamingState>>) {
    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = state.as_mut() {
        st.last_chunk_text.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_streaming_state_initial() {
        let st = StreamingState::new(16000);
        assert!(st.samples.is_empty());
        assert_eq!(st.last_sent_index, 0);
        assert_eq!(st.sample_rate, 16000);
        assert!(st.partial_text.is_empty());
        assert_eq!(st.overlap_samples, 8000);
        assert!(st.last_chunk_text.is_empty());
        assert!(!st.was_speech_active);
        assert_eq!(st.next_sequence, 0);
    }

    #[test]
    fn test_duration_since_last_sent() {
        let mut st = StreamingState::new(16000);
        // Add 3 seconds of audio (48000 samples at 16kHz)
        st.samples = vec![0.0_f32; 48000];
        assert!((st.duration_since_last_sent() - 3.0).abs() < 0.01);
    }

    #[test]
    fn test_duration_since_last_sent_after_send() {
        let mut st = StreamingState::new(16000);
        st.samples = vec![0.0_f32; 48000];
        st.last_sent_index = 32000; // 2 seconds already sent
        assert!((st.duration_since_last_sent() - 1.0).abs() < 0.01);
    }

    #[test]
    fn test_total_duration() {
        let mut st = StreamingState::new(16000);
        st.samples = vec![0.0_f32; 16000];
        assert!((st.total_duration_secs() - 1.0).abs() < 0.01);
    }

    #[test]
    fn test_total_duration_zero_rate() {
        let st = StreamingState::new(0);
        assert!((st.total_duration_secs()).abs() < f64::EPSILON);
    }

    #[test]
    fn test_streaming_config_default() {
        let cfg = StreamingConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.chunk_duration_secs, 2);
        assert_eq!(cfg.language, "auto");
        assert!(cfg.prompt.is_empty());
        assert!(cfg.vad_aware_chunking);
    }

    // ---- should_send_at_vad_boundary tests ----

    #[test]
    fn test_vad_boundary_speech_to_silence_triggers_send() {
        let mut st = StreamingState::new(16000);
        // Simulate 2 seconds of audio with speech active
        st.samples = vec![0.0_f32; 32000];
        st.was_speech_active = true;

        // Speech→silence with >1s unsent should trigger
        let result = st.should_send_at_vad_boundary(false, 2);
        assert!(result, "speech→silence with 2s unsent should trigger send");
        assert!(!st.was_speech_active);
    }

    #[test]
    fn test_vad_boundary_speech_to_silence_short_audio_no_trigger() {
        let mut st = StreamingState::new(16000);
        // Only 0.5 seconds of audio
        st.samples = vec![0.0_f32; 8000];
        st.was_speech_active = true;

        // Speech→silence but <1s unsent — should NOT trigger
        let result = st.should_send_at_vad_boundary(false, 2);
        assert!(!result, "speech→silence with <1s unsent should not trigger");
    }

    #[test]
    fn test_vad_boundary_safety_valve() {
        let mut st = StreamingState::new(16000);
        // 2 seconds of audio reaches the configured continuous-speech limit.
        st.samples = vec![0.0_f32; 32000];

        // Still speech-active (no pause), but reached chunk_duration.
        let result = st.should_send_at_vad_boundary(true, 2);
        assert!(result, "safety valve should trigger at chunk_duration");
    }

    #[test]
    fn test_vad_boundary_no_trigger_during_speech() {
        let mut st = StreamingState::new(16000);
        // 1 second of audio
        st.samples = vec![0.0_f32; 16000];
        st.was_speech_active = true;

        // Still speech active, not enough for the 2s safety valve.
        let result = st.should_send_at_vad_boundary(true, 2);
        assert!(!result, "should not trigger during active speech below safety valve");
    }

    #[test]
    fn test_vad_boundary_tracks_state_transitions() {
        let mut st = StreamingState::new(16000);
        st.samples = vec![0.0_f32; 8000];

        // Start: no speech
        st.was_speech_active = false;

        // Silence→speech: no trigger (only speech→silence triggers)
        let result = st.should_send_at_vad_boundary(true, 2);
        assert!(!result, "silence→speech should not trigger");
        assert!(st.was_speech_active);

        // Speech→silence: trigger
        st.samples.extend_from_slice(&vec![0.0_f32; 8000]); // total reaches 1s
        let result = st.should_send_at_vad_boundary(false, 2);
        assert!(result, "speech→silence should trigger");
    }

    #[test]
    fn test_vad_boundary_safety_valve_respects_minimum() {
        let mut st = StreamingState::new(16000);
        // chunk_duration_secs=0 → max(0,1)=1s.
        st.samples = vec![0.0_f32; 16000];

        let result = st.should_send_at_vad_boundary(true, 0);
        assert!(result, "safety valve should work even with chunk_duration=0");
    }

    #[test]
    fn test_overlap_tracks_device_sample_rate() {
        let mut st = StreamingState::new(48000);
        assert_eq!(st.overlap_samples, 24000);

        st.set_sample_rate(44100);
        assert_eq!(st.overlap_samples, 22050);
    }

    #[test]
    fn test_prepare_chunk_assigns_sequence_and_overlap() {
        let state = Mutex::new(Some(StreamingState::new(16000)));
        let config = StreamingConfig::default();

        append_streaming_samples(&state, &vec![0.0; 32000], 16000);
        let first = prepare_streaming_chunk(&state, &config, Some(true)).expect("first chunk");
        assert_eq!(first.sequence, 0);
        assert_eq!(first.samples.len(), 32000);

        append_streaming_samples(&state, &vec![0.0; 32000], 16000);
        let second = prepare_streaming_chunk(&state, &config, Some(true)).expect("second chunk");
        assert_eq!(second.sequence, 1);
        assert_eq!(second.samples.len(), 40000);
    }

    // ---- deduplicate_overlap tests ----

    #[test]
    fn test_dedup_exact_overlap() {
        // Previous ended with "world hello", current starts with "hello there"
        let result = deduplicate_overlap("world hello", "hello there");
        assert_eq!(result, "there");
    }

    #[test]
    fn test_dedup_no_overlap() {
        let result = deduplicate_overlap("the quick brown", "fox jumped over");
        assert_eq!(result, "fox jumped over");
    }

    #[test]
    fn test_dedup_empty_previous() {
        let result = deduplicate_overlap("", "hello world");
        assert_eq!(result, "hello world");
    }

    #[test]
    fn test_dedup_empty_current() {
        let result = deduplicate_overlap("hello world", "");
        assert_eq!(result, "");
    }

    #[test]
    fn test_dedup_both_empty() {
        let result = deduplicate_overlap("", "");
        assert_eq!(result, "");
    }

    #[test]
    fn test_dedup_short_overlap_not_deduped() {
        // Overlap of only 3 chars should NOT be deduplicated (minimum threshold is 4)
        let result = deduplicate_overlap("the cat", "cat sat");
        assert_eq!(result, "cat sat");
    }

    #[test]
    fn test_dedup_long_overlap() {
        let result = deduplicate_overlap(
            "this is a long sentence with extra words at the end",
            "at the end of the sentence we continue",
        );
        assert_eq!(result, "of the sentence we continue");
    }

    #[test]
    fn test_dedup_full_current_contained_in_previous() {
        // If current is entirely contained in the overlap, return empty
        let result = deduplicate_overlap("hello world foo", "world foo");
        assert_eq!(result, "");
    }

    #[test]
    fn test_dedup_identical_strings() {
        // If previous and current are identical, entire current is overlap
        let result = deduplicate_overlap("same text", "same text");
        assert_eq!(result, "");
    }

    #[test]
    fn test_dedup_unicode() {
        // "世界早上好" (5 chars) overlaps with "世界早上好今天" prefix
        let result = deduplicate_overlap("你好世界早上好", "世界早上好今天天气不错");
        assert_eq!(result, "今天天气不错");
    }

    #[test]
    fn test_dedup_short_cjk_overlap() {
        let result = deduplicate_overlap("我们开始语音", "语音识别测试");
        assert_eq!(result, "识别测试");
    }

    #[test]
    fn test_spacing_uses_spaces_for_latin_but_not_cjk() {
        assert!(should_insert_space("hello", "world"));
        assert!(!should_insert_space("你好", "世界"));
        assert!(!should_insert_space("hello", ", world"));
    }
}
