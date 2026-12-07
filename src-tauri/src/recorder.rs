use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Sample, SampleFormat};
use std::io::Cursor;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use tauri::{AppHandle, Emitter};

#[derive(Clone)]
pub struct RecordedAudio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

const VAD_FRAME_SIZE: usize = 512;

pub struct CaptureOptions {
    pub silence_timeout_sec: u64,
    pub silence_threshold: f32,
    pub adaptive_silence_threshold: bool,
    pub streaming: bool,
}

struct CaptureBuffer {
    samples: Vec<f32>,
    processed: usize,
    silent_samples: u64,
    silence_limit: u64,
    speech_seen: bool,
    sample_rate: u32,
    vad: VadDetector,
}

impl CaptureBuffer {
    fn new(options: &CaptureOptions, sample_rate: u32) -> Self {
        Self {
            samples: Vec::new(),
            processed: 0,
            silent_samples: 0,
            silence_limit: options.silence_timeout_sec.saturating_mul(u64::from(sample_rate)),
            speech_seen: false,
            sample_rate,
            vad: VadDetector::new(options.silence_threshold, options.adaptive_silence_threshold),
        }
    }

    fn append(&mut self, chunk: &[f32]) -> Option<f32> {
        self.samples.extend_from_slice(chunk);
        let mut level = None;
        let (frames, _) = self.samples[self.processed..].as_chunks::<VAD_FRAME_SIZE>();
        for frame in frames {
            self.processed += frame.len();
            let started_speech = self.vad.process_frame(frame);
            self.speech_seen |= started_speech;
            if self.vad.is_speech_active() {
                self.silent_samples = 0;
            } else if self.speech_seen && self.processed as u64 >= u64::from(self.sample_rate) * 3 {
                self.silent_samples += frame.len() as u64;
            }
            level = Some(compute_rms(frame).min(1.0));
        }
        level
    }

    fn should_stop(&self) -> bool {
        self.silence_limit > 0 && self.silent_samples >= self.silence_limit
    }

    fn finish(self) -> RecordedAudio {
        RecordedAudio {
            samples: self.samples,
            sample_rate: self.sample_rate,
        }
    }
}

enum Cmd {
    Stop(mpsc::Sender<RecordedAudio>),
    Cancel,
}

pub struct AudioRecorder {
    cmd_tx: Mutex<Option<mpsc::Sender<Cmd>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    is_recording: Arc<Mutex<bool>>,
    auto_stop_rx: Mutex<Option<mpsc::Receiver<RecordedAudio>>>,
    /// Shared buffer for streaming: worker writes samples here during recording.
    streaming_buffer: Arc<Mutex<(Vec<f32>, u32)>>,
    /// Shared VAD speech-active flag: worker thread updates this on every VAD frame.
    /// Streaming pipeline reads it to split chunks at speech pauses.
    vad_speech_active: Arc<Mutex<bool>>,
}

impl AudioRecorder {
    pub fn new() -> Self {
        Self {
            cmd_tx: Mutex::new(None),
            worker: Mutex::new(None),
            is_recording: Arc::new(Mutex::new(false)),
            auto_stop_rx: Mutex::new(None),
            streaming_buffer: Arc::new(Mutex::new((Vec::new(), 0))),
            vad_speech_active: Arc::new(Mutex::new(false)),
        }
    }

    pub fn is_recording(&self) -> bool {
        *self.is_recording.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Returns true if the VAD currently detects an active speech segment.
    /// Used by the streaming transcription pipeline for VAD-aware chunk splitting.
    pub fn is_vad_speech_active(&self) -> bool {
        *self.vad_speech_active.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Get current streaming samples and sample rate. Returns (samples_since_last_call, sample_rate).
    /// This is used by the streaming transcription pipeline.
    pub fn take_streaming_samples(&self) -> (Vec<f32>, u32) {
        let mut buf = self.streaming_buffer.lock().unwrap_or_else(|e| e.into_inner());
        let samples = std::mem::take(&mut buf.0);
        let rate = buf.1;
        (samples, rate)
    }

    pub fn start(&self, app_handle: AppHandle, options: CaptureOptions) -> Result<()> {
        if self.is_recording() {
            return Ok(());
        }

        let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
        let (auto_stop_tx, auto_stop_rx) = mpsc::channel::<RecordedAudio>();
        let (ready_tx, ready_rx) = mpsc::channel();
        let is_recording = self.is_recording.clone();
        let streaming_buf = self.streaming_buffer.clone();
        let vad_active_flag = self.vad_speech_active.clone();

        // Clear streaming buffer and reset VAD flag
        {
            let mut buf = streaming_buf.lock().unwrap_or_else(|e| e.into_inner());
            *buf = (Vec::new(), 0);
        }
        {
            let mut vad_flag = vad_active_flag.lock().unwrap_or_else(|e| e.into_inner());
            *vad_flag = false;
        }

        // Mark as recording before spawning thread to prevent double-start
        *is_recording.lock().unwrap_or_else(|e| e.into_inner()) = true;

        // Build stream on worker thread so Stream doesn't need Send
        let worker = thread::spawn(move || {
            let host = cpal::default_host();
            let device = match host.default_input_device() {
                Some(d) => d,
                None => {
                    log::error!("No input device available");
                    *is_recording.lock().unwrap_or_else(|e| e.into_inner()) = false;
                    return;
                }
            };
            let config = match device.default_input_config() {
                Ok(c) => c,
                Err(e) => {
                    log::error!("Failed to get input config: {}", e);
                    *is_recording.lock().unwrap_or_else(|e| e.into_inner()) = false;
                    return;
                }
            };
            let sample_rate = config.sample_rate().0;
            let channels = config.channels() as usize;

            let (audio_tx, audio_rx) = mpsc::channel::<Vec<f32>>();

            let stream = match config.sample_format() {
                SampleFormat::F32 => build_stream::<f32>(&device, &config.into(), audio_tx, channels),
                SampleFormat::I16 => build_stream::<i16>(&device, &config.into(), audio_tx, channels),
                SampleFormat::I32 => build_stream::<i32>(&device, &config.into(), audio_tx, channels),
                SampleFormat::U16 => build_stream::<u16>(&device, &config.into(), audio_tx, channels),
                _ => {
                    log::error!("Unsupported sample format");
                    *is_recording.lock().unwrap_or_else(|e| e.into_inner()) = false;
                    return;
                }
            };
            let stream = match stream {
                Ok(s) => s,
                Err(e) => {
                    log::error!("Failed to build stream: {}", e);
                    *is_recording.lock().unwrap_or_else(|e| e.into_inner()) = false;
                    return;
                }
            };
            if let Err(e) = stream.play() {
                log::error!("Failed to play stream: {}", e);
                *is_recording.lock().unwrap_or_else(|e| e.into_inner()) = false;
                return;
            }
            let _ = ready_tx.send(());
            drop(ready_tx);

            let mut capture = CaptureBuffer::new(&options, sample_rate);
            let drain_audio = |capture: &mut CaptureBuffer| {
                while let Ok(chunk) = audio_rx.try_recv() {
                    if let Some(level) = capture.append(&chunk) {
                        let _ = app_handle.emit("audio-level", level);
                        *vad_active_flag.lock().unwrap_or_else(|error| error.into_inner()) =
                            capture.vad.is_speech_active();
                    }
                    if options.streaming {
                        let mut buffer = streaming_buf.lock().unwrap_or_else(|error| error.into_inner());
                        buffer.0.extend_from_slice(&chunk);
                        buffer.1 = sample_rate;
                    }
                }
            };

            loop {
                drain_audio(&mut capture);
                if capture.should_stop() {
                    log::info!("Silence timeout reached, auto-stopping recording");
                    let _ = auto_stop_tx.send(capture.finish());
                    *is_recording.lock().unwrap_or_else(|e| e.into_inner()) = false;
                    let _ = app_handle.emit("silence-auto-stop", ());
                    break;
                }

                match cmd_rx.recv_timeout(std::time::Duration::from_millis(5)) {
                    Ok(Cmd::Stop(reply)) => {
                        drain_audio(&mut capture);
                        *is_recording.lock().unwrap_or_else(|e| e.into_inner()) = false;
                        let _ = reply.send(capture.finish());
                        break;
                    }
                    Ok(Cmd::Cancel) => {
                        *is_recording.lock().unwrap_or_else(|e| e.into_inner()) = false;
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }

            drop(stream);
        });

        if ready_rx.recv().is_err() {
            let _ = worker.join();
            *self.is_recording.lock().unwrap_or_else(|e| e.into_inner()) = false;
            anyhow::bail!("Could not start the microphone");
        }
        *self.cmd_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(cmd_tx);
        *self.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(worker);
        *self.auto_stop_rx.lock().unwrap_or_else(|e| e.into_inner()) = Some(auto_stop_rx);
        Ok(())
    }

    pub fn stop(&self) -> Result<RecordedAudio> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.send_cmd(Cmd::Stop(reply_tx));
        let audio = reply_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .context("Timeout waiting for audio data")?;
        self.join_worker();
        Ok(audio)
    }

    pub fn cancel(&self) {
        self.send_cmd(Cmd::Cancel);
        self.join_worker();
    }

    /// Returns audio if silence auto-stop fired, None otherwise (non-blocking).
    pub fn take_auto_stop_audio(&self) -> Option<RecordedAudio> {
        let rx = self.auto_stop_rx.lock().unwrap_or_else(|e| e.into_inner());
        rx.as_ref()?.try_recv().ok()
    }

    /// Joins the worker thread after silence auto-stop (worker already exited).
    pub fn join_worker_after_auto_stop(&self) {
        self.join_worker();
    }

    fn send_cmd(&self, cmd: Cmd) {
        if let Some(tx) = self.cmd_tx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = tx.send(cmd);
        }
    }

    fn join_worker(&self) {
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
        *self.cmd_tx.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.auto_stop_rx.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.streaming_buffer.lock().unwrap_or_else(|e| e.into_inner()) = (Vec::new(), 0);
    }
}

fn build_stream<T: Sample + cpal::SizedSample + Send + 'static>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    tx: mpsc::Sender<Vec<f32>>,
    channels: usize,
) -> Result<cpal::Stream> {
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let mut mono = Vec::with_capacity(data.len() / channels);
            if channels == 1 {
                mono.extend(data.iter().map(|s| s.to_float_sample().to_sample::<f32>()));
            } else {
                for frame in data.chunks_exact(channels) {
                    let sum: f32 = frame.iter().map(|s| s.to_float_sample().to_sample::<f32>()).sum();
                    mono.push(sum / channels as f32);
                }
            }
            let _ = tx.send(mono);
        },
        |err| {
            log::error!("Audio stream error: {}", err);
        },
        None,
    )?;
    Ok(stream)
}

pub fn encode_wav(audio: &RecordedAudio) -> Result<Vec<u8>> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: audio.sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    // Pre-allocate: 44-byte WAV header + 2 bytes per sample (16-bit mono).
    // Avoids repeated reallocation & memcpy for long recordings.
    let estimated_size = 44 + audio.samples.len() * 2;
    let mut cursor = Cursor::new(Vec::with_capacity(estimated_size));
    {
        let mut writer = hound::WavWriter::new(&mut cursor, spec)?;
        for &sample in &audio.samples {
            let s = (sample * 32767.0).clamp(-32768.0, 32767.0) as i16;
            writer.write_sample(s)?;
        }
        writer.finalize()?;
    }
    Ok(cursor.into_inner())
}

pub fn trim_silence(mut audio: RecordedAudio, floor_threshold: f32, padding_ms: u32) -> RecordedAudio {
    if audio.samples.is_empty() || audio.sample_rate == 0 {
        return audio;
    }

    let peak = audio.samples.iter().map(|sample| sample.abs()).fold(0.0_f32, f32::max);
    if peak <= floor_threshold {
        return audio;
    }

    // Adaptive threshold: use the larger of the noise floor (floor_threshold)
    // and 4% of the signal peak. 4% is more aggressive than the original 8% to
    // preserve trailing words that naturally fade in volume. Soft endings like
    // "…the", "…of", "…and" where the final consonant is quiet can drop below
    // 8% of peak amplitude — lowering to 4% ensures they survive trimming.
    // 0.04 = 4% of peak amplitude; balances noise rejection vs. tail preservation
    let threshold = floor_threshold.max(peak * 0.04);
    let start = audio.samples.iter().position(|sample| sample.abs() >= threshold);
    let end = audio.samples.iter().rposition(|sample| sample.abs() >= threshold);

    let (start, end) = match (start, end) {
        (Some(start), Some(end)) if end >= start => (start, end),
        _ => return audio.clone(),
    };

    let padding = ((audio.sample_rate as u64 * padding_ms as u64) / 1000) as usize;
    let trimmed_start = start.saturating_sub(padding);
    let trimmed_end = (end + padding + 1).min(audio.samples.len());

    // Keep enough samples for transcription even if only a short peak is detected.
    let min_samples = (audio.sample_rate as u64 * 200 / 1000) as usize;
    if trimmed_end - trimmed_start < min_samples {
        return audio;
    }
    audio.samples.copy_within(trimmed_start..trimmed_end, 0);
    audio.samples.truncate(trimmed_end - trimmed_start);
    audio
}

/// Calculate the RMS (root mean square) energy of the audio.
/// Returns a value in [0.0, 1.0] where 0.0 is silence and 1.0 is maximum amplitude.
pub fn audio_rms(audio: &RecordedAudio) -> f32 {
    if audio.samples.is_empty() {
        return 0.0;
    }
    let sum_of_squares: f32 = audio.samples.iter().map(|s| s * s).sum();
    (sum_of_squares / audio.samples.len() as f32).sqrt()
}

/// Returns true if the audio is mostly silent (RMS energy below the threshold).
/// Default threshold of ~0.005 filters out recordings where the user accidentally
/// triggered recording in a quiet room.
pub fn is_mostly_silent(audio: &RecordedAudio, threshold: f32) -> bool {
    audio_rms(audio) < threshold
}

/// Estimate the signal-to-noise ratio of the audio in decibels.
/// Uses peak signal vs. median absolute sample energy as a simple proxy.
/// Returns a value in dB (higher = better quality).
#[allow(dead_code)]
pub fn signal_to_noise_ratio(audio: &RecordedAudio) -> f32 {
    if audio.samples.is_empty() {
        return 0.0;
    }

    // Peak signal
    let peak = audio.samples.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    if peak == 0.0 {
        return 0.0;
    }

    // Median absolute sample as noise floor estimate
    let mut abs_samples: Vec<f32> = audio.samples.iter().map(|s| s.abs()).collect();
    abs_samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = abs_samples[abs_samples.len() / 2];

    // SNR = 20 * log10(peak / noise_floor)
    // Guard against log(0) when median is zero (very quiet signal with spikes)
    let noise_floor = if median > 0.0 { median } else { f32::MIN_POSITIVE };
    20.0 * (peak / noise_floor).log10()
}

// ── Voice Activity Detection ────────────────────────────────────────────────

/// Voice Activity Detector with adaptive noise-floor calibration.
///
/// During the first ~1 second of audio the detector calibrates its noise floor.
/// After calibration, a frame is classified as "speech" when its RMS energy
/// exceeds `noise_floor * 3.0 + minimum_threshold`.  Hysteresis is applied:
/// * 3 consecutive speech frames → speech **start**
/// * 5 consecutive silence frames → speech **end**
pub struct VadDetector {
    /// Adaptive threshold after calibration (noise_floor * multiplier + minimum)
    energy_threshold: f32,
    /// Count of consecutive frames above threshold
    speech_frames: usize,
    /// Count of consecutive frames below threshold
    silence_frames: usize,
    minimum_threshold: f32,
    /// Current state: true = inside a speech segment
    is_speech: bool,
    /// Estimated noise-floor RMS
    noise_floor: f32,
    /// Collects per-frame RMS values during calibration
    noise_samples: Vec<f32>,
    /// True once the initial calibration window has completed
    calibration_complete: bool,
}

impl VadDetector {
    /// Frames needed for calibration (~1 second at 16 kHz / 512 samples).
    const CALIBRATION_FRAMES: usize = 32;
    /// Minimum number of consecutive speech frames to declare speech start.
    const SPEECH_HANGON: usize = 3;
    /// Minimum number of consecutive silence frames to declare speech end.
    const SILECE_HANGON: usize = 5;
    /// Floor for the adaptive threshold so quiet environments still work.
    /// Multiplier applied to the calibrated noise floor.
    const THRESHOLD_MULTIPLIER: f32 = 3.0;

    pub fn new(minimum_threshold: f32, adaptive: bool) -> Self {
        let minimum_threshold = minimum_threshold.clamp(0.0, 1.0);
        Self {
            energy_threshold: minimum_threshold,
            speech_frames: 0,
            silence_frames: 0,
            minimum_threshold,
            is_speech: false,
            noise_floor: 0.0,
            noise_samples: Vec::with_capacity(Self::CALIBRATION_FRAMES),
            calibration_complete: !adaptive,
        }
    }

    /// Feed a slice of mono f32 samples (typically `frame_size` long).
    /// Returns `true` when the detector transitions to speech-active.
    pub fn process_frame(&mut self, samples: &[f32]) -> bool {
        let rms = compute_rms(samples);

        // ── calibration phase ──
        if !self.calibration_complete {
            self.noise_samples.push(rms);
            if self.noise_samples.len() >= Self::CALIBRATION_FRAMES {
                self.calibration_complete = true;
                // Use the 75th-percentile of collected noise samples as the
                // noise floor.  This is more robust than the mean because a
                // single noisy frame during calibration won't skew the result.
                let mut sorted = self.noise_samples.clone();
                sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let p75_idx = (sorted.len() as f32 * 0.75) as usize;
                self.noise_floor = sorted[p75_idx.min(sorted.len() - 1)];
                self.energy_threshold = (self.noise_floor * Self::THRESHOLD_MULTIPLIER).max(self.minimum_threshold);
                log::info!(
                    "VAD calibration complete: noise_floor={:.4}, threshold={:.4}",
                    self.noise_floor,
                    self.energy_threshold
                );
            }
            return false;
        }

        // ── detection phase ──
        let above = rms > 0.0 && rms >= self.energy_threshold;
        let was_speech = self.is_speech;

        if above {
            self.speech_frames += 1;
            self.silence_frames = 0;
        } else {
            self.silence_frames += 1;
            self.speech_frames = 0;
        }

        if !self.is_speech && self.speech_frames >= Self::SPEECH_HANGON {
            self.is_speech = true;
        } else if self.is_speech && self.silence_frames >= Self::SILECE_HANGON {
            self.is_speech = false;
        }

        // Return true on the *transition* to speech
        self.is_speech && !was_speech
    }

    /// Returns `true` while the detector considers us inside a speech segment.
    pub fn is_speech_active(&self) -> bool {
        self.is_speech
    }

    /// Returns `true` once the calibration window has finished.
    pub fn is_calibrated(&self) -> bool {
        self.calibration_complete
    }

    /// Calibration progress in `[0.0, 1.0]`.
    pub fn calibration_progress(&self) -> f32 {
        if self.calibration_complete {
            1.0
        } else {
            self.noise_samples.len() as f32 / Self::CALIBRATION_FRAMES as f32
        }
    }

    /// The current adaptive threshold (after calibration).
    pub fn threshold(&self) -> f32 {
        self.energy_threshold
    }

    /// The estimated noise floor (after calibration).
    pub fn noise_floor(&self) -> f32 {
        self.noise_floor
    }
}

/// Compute the RMS energy of a slice of samples.
fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
    (sum_sq / samples.len() as f32).sqrt()
}

// ── Pre-recording buffer ────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn make_audio(samples: Vec<f32>, sample_rate: u32) -> RecordedAudio {
        RecordedAudio { samples, sample_rate }
    }

    #[test]
    fn test_trim_silence_empty() {
        let audio = make_audio(vec![], 16000);
        let trimmed = trim_silence(audio.clone(), 0.015, 120);
        assert!(trimmed.samples.is_empty());
    }

    #[test]
    fn test_trim_silence_all_silent() {
        let audio = make_audio(vec![0.0; 16000], 16000); // 1s silence
        let trimmed = trim_silence(audio.clone(), 0.015, 120);
        assert_eq!(trimmed.samples.len(), 16000); // Should return original
    }

    #[test]
    fn test_trim_silence_with_speech() {
        // 0.5s silence + 1s speech + 0.5s silence at 16kHz
        let mut samples = vec![0.0; 8000]; // leading silence
        samples.extend(vec![0.5; 16000]); // speech
        samples.extend(vec![0.0; 8000]); // trailing silence
        let audio = make_audio(samples, 16000);
        let trimmed = trim_silence(audio.clone(), 0.015, 120);
        // Should trim silence but keep padding
        assert!(trimmed.samples.len() < 32000);
        assert!(trimmed.samples.len() > 16000); // speech + padding
    }

    #[test]
    fn test_encode_wav() {
        let audio = make_audio(vec![0.1, -0.1, 0.5, -0.5], 16000);
        let wav = encode_wav(&audio).unwrap();
        // WAV header starts with "RIFF"
        assert!(wav.starts_with(b"RIFF"));
        // Contains "WAVE"
        assert!(wav.windows(4).any(|w| w == b"WAVE"));
    }

    #[test]
    fn test_encode_wav_empty() {
        let audio = make_audio(vec![], 16000);
        let wav = encode_wav(&audio).unwrap();
        assert!(wav.starts_with(b"RIFF"));
    }

    #[test]
    fn test_trim_silence_zero_sample_rate() {
        let audio = make_audio(vec![0.5; 100], 0);
        let trimmed = trim_silence(audio.clone(), 0.015, 120);
        assert_eq!(trimmed.samples.len(), 100); // Should return original
    }

    // --- audio_rms tests ---

    #[test]
    fn test_audio_rms_empty() {
        let audio = make_audio(vec![], 16000);
        assert_eq!(audio_rms(&audio), 0.0);
    }

    #[test]
    fn test_audio_rms_silence() {
        let audio = make_audio(vec![0.0; 16000], 16000);
        assert_eq!(audio_rms(&audio), 0.0);
    }

    #[test]
    fn test_audio_rms_known_value() {
        // Constant signal of 0.5 → RMS = 0.5
        let audio = make_audio(vec![0.5; 1000], 16000);
        let rms = audio_rms(&audio);
        assert!((rms - 0.5).abs() < 1e-6, "expected ~0.5, got {rms}");
    }

    #[test]
    fn test_audio_rms_mixed() {
        // Alternating +1/-1 → RMS = 1.0
        let samples: Vec<f32> = (0..1000).map(|i| if i % 2 == 0 { 1.0 } else { -1.0 }).collect();
        let audio = make_audio(samples, 16000);
        let rms = audio_rms(&audio);
        assert!((rms - 1.0).abs() < 1e-6, "expected ~1.0, got {rms}");
    }

    // --- is_mostly_silent tests ---

    #[test]
    fn test_is_mostly_silent_empty() {
        let audio = make_audio(vec![], 16000);
        assert!(is_mostly_silent(&audio, 0.005));
    }

    #[test]
    fn test_is_mostly_silent_quiet() {
        let audio = make_audio(vec![0.001; 16000], 16000);
        assert!(is_mostly_silent(&audio, 0.005));
    }

    #[test]
    fn test_is_mostly_silent_loud() {
        let audio = make_audio(vec![0.5; 16000], 16000);
        assert!(!is_mostly_silent(&audio, 0.005));
    }

    #[test]
    fn test_is_mostly_silent_at_threshold() {
        // RMS slightly above threshold → NOT silent
        let audio = make_audio(vec![0.006; 100], 16000);
        assert!(!is_mostly_silent(&audio, 0.005));
        // RMS slightly below threshold → IS silent
        let audio_quiet = make_audio(vec![0.004; 100], 16000);
        assert!(is_mostly_silent(&audio_quiet, 0.005));
    }

    // --- signal_to_noise_ratio tests ---

    #[test]
    fn test_snr_empty() {
        let audio = make_audio(vec![], 16000);
        assert_eq!(signal_to_noise_ratio(&audio), 0.0);
    }

    #[test]
    fn test_snr_all_zeros() {
        let audio = make_audio(vec![0.0; 16000], 16000);
        assert_eq!(signal_to_noise_ratio(&audio), 0.0);
    }

    #[test]
    fn test_snr_clean_signal() {
        // Constant signal: peak = median → SNR = 0 dB
        let audio = make_audio(vec![0.5; 1000], 16000);
        let snr = signal_to_noise_ratio(&audio);
        assert!((snr - 0.0).abs() < 0.1, "expected ~0 dB, got {snr}");
    }

    #[test]
    fn test_snr_signal_with_noise() {
        // Mostly quiet (0.001) with a few loud peaks (0.8)
        let mut samples = vec![0.001; 16000];
        samples[8000] = 0.8;
        samples[8001] = -0.8;
        let audio = make_audio(samples, 16000);
        let snr = signal_to_noise_ratio(&audio);
        // Peak (0.8) / median (~0.001) → ~58 dB; should be substantially positive
        assert!(snr > 30.0, "expected high SNR, got {snr}");
    }

    // --- VadDetector tests ---

    #[test]
    fn test_vad_calibration_progress() {
        let mut vad = VadDetector::new(0.01, true);
        assert!(!vad.is_calibrated());
        assert_eq!(vad.calibration_progress(), 0.0);

        // Feed 16 silence frames (halfway through calibration)
        for _ in 0..16 {
            vad.process_frame(&vec![0.001; 512]);
        }
        assert!(!vad.is_calibrated());
        assert!((vad.calibration_progress() - 0.5).abs() < 0.01);

        // Feed remaining 16 frames
        for _ in 0..16 {
            vad.process_frame(&vec![0.001; 512]);
        }
        assert!(vad.is_calibrated());
        assert_eq!(vad.calibration_progress(), 1.0);
    }

    #[test]
    fn test_vad_threshold_adapts_to_noise() {
        let mut vad = VadDetector::new(0.01, true);

        // Calibrate with very quiet noise (RMS ≈ 0.002)
        for _ in 0..32 {
            vad.process_frame(&vec![0.002; 512]);
        }
        assert!(vad.is_calibrated());
        // Threshold should be noise_floor * 3.0, but floored at 0.01
        assert!(vad.threshold() >= 0.01);
        assert!(vad.noise_floor() > 0.0);
    }

    #[test]
    fn test_vad_no_speech_during_silence() {
        let mut vad = VadDetector::new(0.01, true);

        // Calibrate with silence
        for _ in 0..32 {
            vad.process_frame(&vec![0.001; 512]);
        }

        // Continue with silence — should never declare speech
        for _ in 0..100 {
            let onset = vad.process_frame(&vec![0.001; 512]);
            assert!(!onset, "should not detect speech in silence");
        }
        assert!(!vad.is_speech_active());
    }

    #[test]
    fn test_vad_detects_loud_signal_after_calibration() {
        let mut vad = VadDetector::new(0.01, true);

        // Calibrate with silence
        for _ in 0..32 {
            vad.process_frame(&vec![0.001; 512]);
        }

        // Feed 2 loud frames — not enough (needs 3 consecutive)
        let mut onset = false;
        onset |= vad.process_frame(&vec![0.5; 512]);
        onset |= vad.process_frame(&vec![0.5; 512]);
        assert!(!onset, "should not detect speech with only 2 speech frames");
        assert!(!vad.is_speech_active());

        // Third loud frame — now speech should be declared
        onset = vad.process_frame(&vec![0.5; 512]);
        assert!(onset, "speech onset should be detected on 3rd loud frame");
        assert!(vad.is_speech_active());
    }

    #[test]
    fn test_vad_speech_end_after_silence() {
        let mut vad = VadDetector::new(0.01, true);

        // Calibrate with silence
        for _ in 0..32 {
            vad.process_frame(&vec![0.001; 512]);
        }

        // Trigger speech onset (3 consecutive loud frames)
        for _ in 0..3 {
            vad.process_frame(&vec![0.5; 512]);
        }
        assert!(vad.is_speech_active());

        // Feed 4 silence frames — not enough (needs 5)
        for _ in 0..4 {
            vad.process_frame(&vec![0.001; 512]);
        }
        assert!(vad.is_speech_active(), "should still be speech with 4 silence frames");

        // 5th silence frame — speech should end
        vad.process_frame(&vec![0.001; 512]);
        assert!(!vad.is_speech_active(), "speech should end after 5 silence frames");
    }

    #[test]
    fn test_vad_onset_returns_true_only_once() {
        let mut vad = VadDetector::new(0.01, true);

        // Calibrate
        for _ in 0..32 {
            vad.process_frame(&vec![0.001; 512]);
        }

        // Speech onset on 3rd frame
        assert!(!vad.process_frame(&vec![0.5; 512]));
        assert!(!vad.process_frame(&vec![0.5; 512]));
        assert!(vad.process_frame(&vec![0.5; 512])); // onset!

        // Continuing loud frames should NOT return onset again
        assert!(!vad.process_frame(&vec![0.5; 512]));
        assert!(!vad.process_frame(&vec![0.5; 512]));
    }

    #[test]
    fn test_vad_speech_resumes_after_pause() {
        let mut vad = VadDetector::new(0.01, true);

        // Calibrate
        for _ in 0..32 {
            vad.process_frame(&vec![0.001; 512]);
        }

        // First speech segment (3 frames → onset)
        for _ in 0..3 {
            vad.process_frame(&vec![0.5; 512]);
        }
        assert!(vad.is_speech_active());

        // Silence → speech ends (5 frames)
        for _ in 0..5 {
            vad.process_frame(&vec![0.001; 512]);
        }
        assert!(!vad.is_speech_active());

        // Second speech segment (3 frames → new onset)
        let mut onset = false;
        for _ in 0..3 {
            onset |= vad.process_frame(&vec![0.5; 512]);
        }
        assert!(onset, "should detect speech onset again after pause");
        assert!(vad.is_speech_active());
    }

    #[test]
    fn manual_threshold_and_uneven_capture_chunks_drive_silence_detection() {
        let options = CaptureOptions {
            silence_timeout_sec: 1,
            silence_threshold: 0.25,
            adaptive_silence_threshold: false,
            streaming: false,
        };
        let mut capture = CaptureBuffer::new(&options, 16_000);
        capture.append(&[0.20; 2048]);
        assert!(!capture.speech_seen);
        capture.append(&[0.50; 2048]);
        assert!(capture.speech_seen);
        let extra = vec![0.0; 64_000];
        for chunk in extra.chunks(1000) {
            capture.append(chunk);
        }
        assert!(capture.should_stop());
        assert_eq!(capture.finish().samples.len(), 68_096);
    }

    #[test]
    fn test_compute_rms() {
        // Constant signal → RMS equals the constant
        assert!((compute_rms(&vec![0.5; 100]) - 0.5).abs() < 1e-6);
        // Silence
        assert_eq!(compute_rms(&vec![0.0; 100]), 0.0);
        // Empty
        assert_eq!(compute_rms(&[]), 0.0);
    }
}
