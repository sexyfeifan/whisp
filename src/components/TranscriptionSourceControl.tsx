import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Button } from "./ui/button";
import type { AppSettings, WhisperConfig, WhisperModelInfo } from "../types";

interface LocalModelStatus {
  supported: boolean;
  selected_model_path: string | null;
  installed: WhisperModelInfo[];
}

interface Props {
  settings: AppSettings;
  persistSettings: (patch: Partial<AppSettings>) => Promise<boolean>;
  m: Record<string, string>;
  onLocalReady?: (ready: boolean) => void;
}

const starterModel = "ggml-base";

export function TranscriptionSourceControl({ settings, persistSettings, m, onLocalReady }: Props) {
  const [status, setStatus] = useState<LocalModelStatus | null>(null);
  const [error, setError] = useState("");
  const [downloadProgress, setDownloadProgress] = useState<number | null>(null);
  const [savingSource, setSavingSource] = useState(false);
  const local = settings.transcription_use_local_model;
  const configJson = settings.whisper_config_json;

  useEffect(() => {
    if (!local) return;

    let active = true;
    invoke<LocalModelStatus>("local_transcription_status", { configJson }).then((result) => {
      if (!active) return;
      setStatus(result);
      onLocalReady?.(Boolean(result.selected_model_path));
    }).catch((reason) => {
      if (!active) return;
      setError(String(reason));
      onLocalReady?.(false);
    });
    return () => { active = false; };
  }, [local, configJson, onLocalReady]);

  const selectModel = async (modelPath: string) => {
    let previous: Partial<WhisperConfig> = {};
    try { previous = JSON.parse(configJson) as Partial<WhisperConfig> ?? {}; } catch { /* Treat invalid saved JSON as defaults. */ }
    const config: WhisperConfig = {
      language: previous.language ?? "auto",
      n_threads: previous.n_threads ?? 0,
      translate: previous.translate ?? false,
      prompt: previous.prompt ?? "",
      model_path: modelPath,
    };
    setSavingSource(true);
    try {
      await persistSettings({ whisper_config_json: JSON.stringify(config) });
    } finally {
      setSavingSource(false);
    }
  };

  const selectSource = async (source: string) => {
    setError("");
    setSavingSource(true);
    try {
      const saved = await persistSettings({ transcription_use_local_model: source === "local" });
      if (saved && source === "cloud") onLocalReady?.(false);
    } finally {
      setSavingSource(false);
    }
  };

  const downloadStarterModel = async () => {
    setError("");
    setDownloadProgress(0);
    let unlisten: (() => void) | undefined;
    try {
      unlisten = await listen<{ model_name: string; percentage: number }>("model-download-progress", ({ payload }) => {
        if (payload.model_name === starterModel) setDownloadProgress(Math.round(payload.percentage));
      });
      const path = await invoke<string>("download_whisper_model", { modelName: starterModel });
      await selectModel(path);
    } catch (reason) {
      setError(String(reason));
    } finally {
      unlisten?.();
      setDownloadProgress(null);
    }
  };

  const selectClass = "w-full rounded-lg px-4 py-2 text-sm bg-[hsl(var(--surface))] text-[hsl(var(--ink))] border border-[hsl(var(--hairline))]";

  return (
    <div className="space-y-4">
      <label className="block space-y-2 text-sm">
        <span>{m.transcriptionSource}</span>
        <select
          value={local ? "local" : "cloud"}
          onChange={(event) => void selectSource(event.target.value)}
          className={selectClass}
          disabled={savingSource || downloadProgress !== null}
        >
          <option value="cloud">{m.cloudTranscription}</option>
          <option value="local">{m.localTranscription}</option>
        </select>
      </label>
      {local && (
        <>
          <p className="text-xs text-[hsl(var(--steel))]">{m.localTranscriptionDesc}</p>
          {status?.supported === false && <p role="status" className="text-xs">{m.localTranscriptionUnavailable}</p>}
          {status?.selected_model_path && (
            <label className="block space-y-2 text-sm">
              <span>{m.model}</span>
              <select value={status.selected_model_path} onChange={(event) => void selectModel(event.target.value)} className={selectClass} disabled={savingSource}>
                {status.installed.map((model) => <option key={model.path} value={model.path}>{model.name}</option>)}
              </select>
            </label>
          )}
          {status?.supported && !status.selected_model_path && (
            <Button variant="secondary" onClick={downloadStarterModel} disabled={downloadProgress !== null}>
              {downloadProgress === null ? m.localDownloadStarter : `${m.downloadingFile} ${downloadProgress}%`}
            </Button>
          )}
          {error && <p role="alert" className="text-xs text-[hsl(var(--destructive))]">{error}</p>}
        </>
      )}
    </div>
  );
}
