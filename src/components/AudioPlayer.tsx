import { useState, useRef, useEffect, useCallback } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Play, Pause } from "lucide-react";

interface AudioPlayerProps {
  audioPath: string | null;
  durationMs: number | null;
  autoPlay?: boolean;
  playLabel?: string;
  pauseLabel?: string;
  onTimeUpdate?: (currentTime: number, duration: number) => void;
}

export function AudioPlayer({ audioPath, durationMs, autoPlay = false, playLabel = "Play", pauseLabel = "Pause", onTimeUpdate }: AudioPlayerProps) {
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const waveformRef = useRef<HTMLCanvasElement>(null);
  const animationRef = useRef<number>(0);

  const [isPlaying, setIsPlaying] = useState(false);
  const [currentTime, setCurrentTime] = useState(0);
  const [duration, setDuration] = useState(0);
  const [isLoading, setIsLoading] = useState(false);
  const [waveformData, setWaveformData] = useState<number[]>([]);
  const [hoverTime, setHoverTime] = useState<number | null>(null);

  const onTimeUpdateRef = useRef(onTimeUpdate);
  useEffect(() => { onTimeUpdateRef.current = onTimeUpdate; }, [onTimeUpdate]);

  const updateTime = useCallback(() => {
    const audio = audioRef.current;
    if (!audio) return;
    const t = audio.currentTime;
    const d = audio.duration || 0;
    setCurrentTime(t);
    onTimeUpdateRef.current?.(t, d);
    if (!audio.paused) animationRef.current = requestAnimationFrame(updateTime);
  }, []);


  // Generate waveform data from WAV bytes
  const generateWaveform = useCallback((bytes: Uint8Array) => {
    // Simple waveform: sample every Nth byte from the audio data
    // Skip WAV header (44 bytes)
    const dataStart = 44;
    const sampleCount = 100; // Number of bars in waveform
    const step = Math.max(1, Math.floor((bytes.length - dataStart) / sampleCount / 2));
    const samples: number[] = [];

    for (let i = 0; i < sampleCount; i++) {
      const offset = dataStart + i * step * 2;
      if (offset + 1 < bytes.length) {
        // 16-bit signed little-endian
        const sample = (bytes[offset + 1] << 8) | bytes[offset];
        const normalized = ((sample > 32768 ? sample - 65536 : sample) / 32768);
        samples.push(Math.abs(normalized));
      } else {
        samples.push(0);
      }
    }

    setWaveformData(samples);
  }, []);

  // Load audio data and generate waveform
  useEffect(() => {
    if (!audioPath) return;
    let cancelled = false;

    const loadAudio = async () => {
      setIsLoading(true);
      try {
        const base64 = await invoke<string>("read_audio_file", { path: audioPath });
        if (cancelled) return;
        const binary = atob(base64);
        const bytes = new Uint8Array(binary.length);
        for (let i = 0; i < binary.length; i++) {
          bytes[i] = binary.charCodeAt(i);
        }
        const blob = new Blob([bytes], { type: "audio/wav" });
        const url = URL.createObjectURL(blob);

        const audio = new Audio(url);
        audioRef.current = audio;

        audio.addEventListener("loadedmetadata", () => {
          // Prefer caller-provided durationMs (from DB) over metadata, which can be
          // unreliable for some WAV encodings or while the stream is still buffering.
          const d = (durationMs && durationMs > 0) ? durationMs / 1000 : audio.duration;
          setDuration(d);
          generateWaveform(bytes);
        });

        audio.addEventListener("ended", () => {
          setIsPlaying(false);
          cancelAnimationFrame(animationRef.current);
          // Fire final time update so consumers know playback ended
          const d = (durationMs && durationMs > 0) ? durationMs / 1000 : (audio.duration || 0);
          setCurrentTime(d);
          onTimeUpdateRef.current?.(d, d);
        });

        audio.volume = 1;
        if (autoPlay) {
          try {
            await audio.play();
            if (!cancelled) {
              setIsPlaying(true);
              animationRef.current = requestAnimationFrame(updateTime);
            }
          } catch {
            // Some WebViews require a click on the player after async loading.
          }
        }
      } catch (error) {
        console.error("Failed to load audio:", error);
      } finally {
        if (!cancelled) setIsLoading(false);
      }
    };

    loadAudio();

    return () => {
      cancelled = true;
      if (audioRef.current) {
        audioRef.current.pause();
        // Revoke object URL to free memory
        if (audioRef.current.src.startsWith("blob:")) {
          URL.revokeObjectURL(audioRef.current.src);
        }
        audioRef.current.src = "";
        audioRef.current = null;
      }
      cancelAnimationFrame(animationRef.current);
    };
  }, [audioPath, durationMs, autoPlay, generateWaveform, updateTime]);

  // Draw waveform on canvas
  useEffect(() => {
    const canvas = waveformRef.current;
    if (!canvas || waveformData.length === 0) return;

    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const dpr = window.devicePixelRatio || 1;
    const rect = canvas.getBoundingClientRect();
    canvas.width = rect.width * dpr;
    canvas.height = rect.height * dpr;
    ctx.scale(dpr, dpr);

    const width = rect.width;
    const height = rect.height;
    const barWidth = width / waveformData.length;
    const progressRatio = duration > 0 ? currentTime / duration : 0;
    const styles = getComputedStyle(document.documentElement);
    const primary = styles.getPropertyValue("--primary").trim() || "250 64% 57%";
    const hairline = styles.getPropertyValue("--hairline-strong").trim() || "242 18% 78%";

    ctx.clearRect(0, 0, width, height);

    waveformData.forEach((amplitude, i) => {
      const x = i * barWidth;
      const barHeight = Math.max(2, amplitude * height * 0.8);
      const y = (height - barHeight) / 2;

      // Color: played portion in primary color, rest in muted
      const isPlayed = i / waveformData.length <= progressRatio;
      ctx.fillStyle = isPlayed ? `hsl(${primary})` : `hsl(${hairline})`;
      ctx.fillRect(x + 1, y, barWidth - 2, barHeight);
    });
  }, [waveformData, currentTime, duration]);

  const togglePlay = useCallback(() => {
    const audio = audioRef.current;
    if (!audio) return;

    if (isPlaying) {
      audio.pause();
      cancelAnimationFrame(animationRef.current);
      setIsPlaying(false);
    } else {
      audio.play().then(() => {
        setIsPlaying(true);
        animationRef.current = requestAnimationFrame(updateTime);
      }).catch((e) => {
        console.warn("Audio play failed:", e);
        setIsPlaying(false);
      });
    }
  }, [isPlaying, updateTime]);

  const seek = useCallback((e: React.MouseEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const ratio = (e.clientX - rect.left) / rect.width;
    const time = ratio * duration;
    if (audioRef.current) {
      audioRef.current.currentTime = time;
      setCurrentTime(time);
    }
  }, [duration]);


  const formatTime = (seconds: number): string => {
    const m = Math.floor(seconds / 60);
    const s = Math.floor(seconds % 60);
    return `${m}:${s.toString().padStart(2, "0")}`;
  };

  if (!audioPath) return null;

  return (
    <div className="flex flex-col gap-2 p-4 rounded-lg" style={{ background: "hsl(var(--canvas))" }}>
      {/* Waveform visualization */}
      <div
        className="relative h-12 cursor-pointer group"
        onClick={seek}
        onMouseMove={(e) => {
          const rect = e.currentTarget.getBoundingClientRect();
          const ratio = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
          setHoverTime(ratio * duration);
        }}
        onMouseLeave={() => setHoverTime(null)}
      >
        <canvas
          ref={waveformRef}
          className="w-full h-full rounded"
          style={{ imageRendering: "crisp-edges" }}
        />
        {/* Hover time tooltip */}
        <div className="absolute inset-x-0 -top-6 flex justify-center opacity-0 group-hover:opacity-100 transition-opacity">
          <span className="text-[10px] px-2 py-1 rounded" style={{ background: "hsl(var(--ink))", color: "white" }}>
            {formatTime(hoverTime ?? currentTime)} / {formatTime(duration)}
          </span>
        </div>
      </div>

      {/* Controls */}
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-1">
          <button
            onClick={togglePlay}
            disabled={isLoading}
            className="p-2 rounded-full transition-all focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[hsl(var(--ring))]"
            aria-label={isPlaying ? pauseLabel : playLabel}
            style={{
              background: "hsl(var(--primary))",
              color: "hsl(var(--on-primary))",
              opacity: isLoading ? 0.5 : 1,
            }}
          >
            {isPlaying ? <Pause size={14} /> : <Play size={14} />}
          </button>
        </div>

        <div className="flex items-center gap-2">
          <span className="text-[10px] tabular-nums" style={{ color: "hsl(var(--steel))" }}>
            {formatTime(currentTime)} / {formatTime(duration)}
          </span>

        </div>
      </div>
    </div>
  );
}
