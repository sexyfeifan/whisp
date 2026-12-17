import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";
import { listen } from "@tauri-apps/api/event";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import type { DownloadEvent, Update } from "@tauri-apps/plugin-updater";
import type { AppSettings, HistoryEntry, LogEntry } from "../types";
import { messages } from "../i18n";
import { useToast } from "../components/ui/toast-context";
import type { View, StatusFilter, UiLanguage } from "../lib/constants";
import { isMac } from "../lib/constants";
import { checkRelease, type UpdateInfo } from "../lib/update";
import { SettingsWriter } from "../lib/settingsWriter";
import { History, Settings, BarChart3 } from "lucide-react";

type SettingsFeedback = {
  tone: "success" | "error";
  message: string;
  retry?: Partial<AppSettings> | null;
};

export interface AppState {
  view: View;
  setView: React.Dispatch<React.SetStateAction<View>>;
  history: HistoryEntry[];
  settings: AppSettings | null;
  expandedId: number | null;
  setExpandedId: React.Dispatch<React.SetStateAction<number | null>>;
  copied: number | null;
  setCopied: React.Dispatch<React.SetStateAction<number | null>>;
  retrying: number | null;
  microphoneOk: boolean;
  accessibilityOk: boolean;
  globalShortcutsSupported: boolean;
  errorMsg: string | null;
  apiKeyStatus: "untested" | "testing" | "ok" | "error" | "warn";
  apiKeyError: string | null;
  showModelGuide: boolean;
  setShowModelGuide: React.Dispatch<React.SetStateAction<boolean>>;
  searchQuery: string;
  setSearchQuery: React.Dispatch<React.SetStateAction<string>>;
  statusFilter: StatusFilter;
  setStatusFilter: React.Dispatch<React.SetStateAction<StatusFilter>>;
  tagFilter: string | null;
  setTagFilter: React.Dispatch<React.SetStateAction<string | null>>;
  savingSettings: boolean;
  settingsFeedback: SettingsFeedback | null;
  setSettingsFeedback: React.Dispatch<React.SetStateAction<SettingsFeedback | null>>;
  startupWarning: string | null;
  retryStartup: () => Promise<void>;
  appVersion: string;
  selectedIds: Set<number>;
  setSelectedIds: React.Dispatch<React.SetStateAction<Set<number>>>;
  hasMore: boolean;
  historyLoadState: "loading" | "loadingMore" | "ready" | "error";
  shortcutConflictMsg: string | null;
  updateStatus: "idle" | "checking" | "available" | "latest" | "error" | "install-error";
  downloading: boolean;
  downloadMsg: string | null;
  updateInfo: UpdateInfo | null;
  polishErrorMsg: string | null;
  uploadingFile: boolean;
  transcribeFile: (fileData: string, fileName: string, polish: boolean) => Promise<string>;
  playingAudioId: number | null;
  audioUrls: Record<number, string>;
  audioProgress: number;    // current time in seconds
  audioDuration: number;    // total duration in seconds
  audioPaused: boolean;
  stopAudio: () => void;
  seekAudio: (time: number) => void;
  logs: LogEntry[];
  logsAutoScroll: boolean;
  setLogsAutoScroll: React.Dispatch<React.SetStateAction<boolean>>;
  logContainerRef: React.RefObject<HTMLDivElement | null>;
  defaultPolishPrompt: string;
  darkMode: boolean;
  setDarkMode: React.Dispatch<React.SetStateAction<boolean>>;
  uiLanguage: UiLanguage;
  m: Record<string, string>;
  stats: { total: number; success: number; failed: number; audioSaved: number; totalCost: number; totalTokens: number };
  todayCount: number;
  hasApiConfig: boolean;
  canProceed: boolean;
  navItems: Array<{ id: View; icon: React.ReactNode; label: string }>;
  embedded?: boolean;
  updateSettings: (patch: Partial<AppSettings>) => void;
  setRecordingShortcut: (shortcut: string) => Promise<void>;
  persistSettings: (patch?: Partial<AppSettings>, successMessage?: string) => Promise<boolean>;
  testApiKey: (apiKey: string, apiBaseUrl: string, model: string) => Promise<void>;
  copyText: (text: string, id: number) => Promise<void>;
  playAudio: (path: string, id: number) => Promise<void>;
  loadLogs: () => Promise<void>;
  clearLogs: () => Promise<void>;
  copyAllLogs: () => Promise<void>;
  flushAutoSave: () => Promise<boolean>;
  deleteEntry: (id: number) => Promise<void>;
  deleteSelected: (ids: number[]) => Promise<void>;
  clearHistory: () => Promise<void>;
  retryEntry: (id: number) => Promise<void>;
  loadHistory: (reset?: boolean) => Promise<void>;
  importingSettings: boolean;
  importSettings: (json: string) => Promise<void>;
  startRecording: () => Promise<void>;
  handleEnableMicrophone: () => Promise<void>;
  handleEnableAccessibility: () => Promise<void>;
  checkForUpdates: () => Promise<void>;
  downloadAndInstall: () => Promise<void>;
}

const HISTORY_PAGE_SIZE = 50;

export function useApp(): AppState {
  const [view, setView] = useState<View>("history");
  const [history, setHistory] = useState<HistoryEntry[]>([]);
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [expandedId, setExpandedId] = useState<number | null>(null);
  const [copied, setCopied] = useState<number | null>(null);
  const [retrying, setRetrying] = useState<number | null>(null);
  const [microphoneOk, setMicrophoneOk] = useState(false);
  const [accessibilityOk, setAccessibilityOk] = useState(false);
  const [globalShortcutsSupported, setGlobalShortcutsSupported] = useState(true);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [apiKeyStatus, setApiKeyStatus] = useState<"untested" | "testing" | "ok" | "error" | "warn">("untested");
  const [apiKeyError, setApiKeyError] = useState<string | null>(null);
  const [showModelGuide, setShowModelGuide] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const [tagFilter, setTagFilter] = useState<string | null>(null);
  const [savingSettings, setSavingSettings] = useState(false);
  const [importingSettings, setImportingSettings] = useState(false);
  const [settingsFeedback, setSettingsFeedback] = useState<SettingsFeedback | null>(null);
  const [startupWarning, setStartupWarning] = useState<string | null>(null);
  const { toast } = useToast();
  const settingsRequest = useRef(0);
  const [writer] = useState(() => new SettingsWriter({
    write: (draft) => invoke("save_settings", { settings: draft }),
    publish: setSettings,
    saving: (active) => {
      setSavingSettings(active);
      if (active) setSettingsFeedback(null);
    },
    failed: (error, draft, patch) => {
      const labels = messages[draft.ui_language] ?? messages["zh-CN"];
      const message = `${labels.settingsSaveFailed} ${String(error)}`;
      setSettingsFeedback({ tone: "error", message, retry: patch ?? null });
      toast({ message, variant: "error" });
    },
  }));
  const copyTimerRef = useRef<number>();
  const [appVersion, setAppVersion] = useState("");
  const [selectedIds, setSelectedIds] = useState<Set<number>>(new Set());
  const [hasMore, setHasMore] = useState(false);
  const [historyLoadState, setHistoryLoadState] = useState<AppState["historyLoadState"]>("loading");
  const [stats, setStats] = useState({ total: 0, success: 0, failed: 0, audioSaved: 0, totalCost: 0, totalTokens: 0 });
  const [todayCount, setTodayCount] = useState(0);
  const [shortcutConflictMsg, setShortcutConflictMsg] = useState<string | null>(null);
  const historyOffsetRef = useRef(0);
  const historyRequestRef = useRef(0);
  const historyLoadingRef = useRef(false);
  const historyFiltersRef = useRef({ query: "", status: null as string | null, tag: null as string | null });
  const [updateStatus, setUpdateStatus] = useState<AppState["updateStatus"]>("idle");
  const [downloading, setDownloading] = useState(false);
  const [downloadMsg, setDownloadMsg] = useState<string | null>(null);
  const [uploadingFile, setUploadingFile] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);
  const pendingUpdateRef = useRef<Update | null>(null);
  const updateAction = useRef<"checking" | "installing" | null>(null);
  const startupUpdateTimer = useRef<number>();
  const [polishErrorMsg, setPolishErrorMsg] = useState<string | null>(null);
  const [playingAudioId, setPlayingAudioId] = useState<number | null>(null);
  const [audioUrls, setAudioUrls] = useState<Record<number, string>>({});
  const [audioProgress, setAudioProgress] = useState(0);
  const [audioDuration, setAudioDuration] = useState(0);
  const [audioPaused, setAudioPaused] = useState(false);
  const audioElRef = useRef<HTMLAudioElement | null>(null);
  const audioAnimRef = useRef<number>(0);
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [logsAutoScroll, setLogsAutoScroll] = useState(true);
  const logContainerRef = useRef<HTMLDivElement>(null);
  const [defaultPolishPrompt, setDefaultPolishPrompt] = useState("");
  const [darkMode, setDarkMode] = useState(() => {
    if (typeof window !== "undefined") {
      return localStorage.getItem("whisp-theme") === "dark" ||
        (!localStorage.getItem("whisp-theme") && window.matchMedia("(prefers-color-scheme: dark)").matches);
    }
    return false;
  });

  // Apply dark mode
  useEffect(() => {
    document.documentElement.setAttribute("data-theme", darkMode ? "dark" : "light");
    localStorage.setItem("whisp-theme", darkMode ? "dark" : "light");
  }, [darkMode]);

  const checkForUpdates = useCallback(async () => {
    if (updateAction.current) return;
    window.clearTimeout(startupUpdateTimer.current);
    updateAction.current = "checking";
    setUpdateStatus("checking");
    setUpdateInfo(null);
    setDownloadMsg(null);
    try {
      if (pendingUpdateRef.current) {
        await pendingUpdateRef.current.close().catch(() => undefined);
        pendingUpdateRef.current = null;
      }
      const release = await checkRelease();
      pendingUpdateRef.current = release?.update ?? null;
      setUpdateInfo(release?.info ?? null);
      setUpdateStatus(release ? "available" : "latest");
    } catch (error) {
      console.warn("GitHub release check failed", error);
      setUpdateStatus("error");
    } finally {
      updateAction.current = null;
    }
  }, []);

  useEffect(() => {
    if (updateStatus !== "latest") return;
    const timeout = window.setTimeout(() => setUpdateStatus("idle"), 3000);
    return () => window.clearTimeout(timeout);
  }, [updateStatus]);

  const uiLanguage: UiLanguage = (settings?.ui_language as UiLanguage) ?? "zh-CN";
  useEffect(() => {
    document.documentElement.lang = uiLanguage;
  }, [uiLanguage]);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const m: Record<string, string> = useMemo(() => (messages[uiLanguage] ?? messages["zh-CN"]) || {}, [uiLanguage]);

  const downloadAndInstall = useCallback(async () => {
    const update = pendingUpdateRef.current;
    if (!update || updateAction.current) return;
    updateAction.current = "installing";
    setUpdateStatus("available");
    setDownloading(true);
    setDownloadMsg(m.downloadingFile);
    try {
      let downloadedBytes = 0;
      let totalBytes = 0;
      await update.downloadAndInstall((event: DownloadEvent) => {
        if (event.event === "Started") {
          totalBytes = event.data.contentLength ?? 0;
        } else if (event.event === "Progress") {
          downloadedBytes += event.data.chunkLength;
          if (totalBytes > 0) {
            const percent = Math.min(100, Math.round((downloadedBytes / totalBytes) * 100));
            setDownloadMsg(m.downloadingFile + " " + percent + "%");
          }
        } else {
          setDownloadMsg(m.installingUpdate);
        }
      });
      pendingUpdateRef.current = null;
      void update.close().catch(() => undefined);
      setUpdateInfo((info) => info && { ...info, installInApp: false });
      setDownloadMsg(m.updateInstalledRestart);
    } catch (error) {
      console.warn("Update download or installation failed", error);
      setDownloadMsg(null);
      setUpdateStatus("install-error");
    } finally {
      updateAction.current = null;
      setDownloading(false);
    }
  }, [m]);

  useEffect(() => () => {
    void pendingUpdateRef.current?.close();
    pendingUpdateRef.current = null;
  }, []);

  useEffect(() => { getVersion().then(setAppVersion); }, []);

  useEffect(() => {
    startupUpdateTimer.current = window.setTimeout(() => { void checkForUpdates(); }, 3000);
    return () => window.clearTimeout(startupUpdateTimer.current);
  }, [checkForUpdates]);

  const loadHistory = useCallback(async (reset = true) => {
    if (!reset && historyLoadingRef.current) return;
    const request = ++historyRequestRef.current;
    historyLoadingRef.current = true;
    setHistoryLoadState(reset ? "loading" : "loadingMore");
    const offset = reset ? 0 : historyOffsetRef.current;
    const today = new Date();
    today.setHours(0, 0, 0, 0);
    const statsRequest = reset
      ? invoke<AppState["stats"] & { todayCount: number }>("get_history_stats", { startOfDay: Math.floor(today.getTime() / 1000) }).catch((error) => {
        console.error("Failed to load history statistics:", error);
        return null;
      })
      : Promise.resolve(null);
    try {
      const [results, aggregate] = await Promise.all([
        invoke<HistoryEntry[]>("query_history_page", { ...historyFiltersRef.current, limit: HISTORY_PAGE_SIZE + 1, offset }),
        statsRequest,
      ]);
      if (request !== historyRequestRef.current) return;
      const entries = results.slice(0, HISTORY_PAGE_SIZE);
      setHistory((previous) => reset ? entries : [...previous, ...entries]);
      historyOffsetRef.current = offset + entries.length;
      if (reset) setSelectedIds(new Set());
      if (aggregate) {
        const { todayCount: nextTodayCount, ...nextStats } = aggregate;
        setStats(nextStats);
        setTodayCount(nextTodayCount);
      }
      setHasMore(results.length > HISTORY_PAGE_SIZE);
      setHistoryLoadState("ready");
    } catch (error) {
      if (request !== historyRequestRef.current) return;
      console.error("Failed to load history:", error);
      setHistoryLoadState("error");
    } finally {
      if (request === historyRequestRef.current) historyLoadingRef.current = false;
    }
  }, []);

  const historyQuery = searchQuery.trim();
  useEffect(() => {
    historyFiltersRef.current = { query: historyQuery, status: statusFilter === "all" ? null : statusFilter, tag: tagFilter };
    historyRequestRef.current += 1;
    historyLoadingRef.current = true;
    setHistoryLoadState("loading");
    setHasMore(false);
    const timer = window.setTimeout(() => { void loadHistory(); }, historyQuery ? 250 : 0);
    return () => window.clearTimeout(timer);
  }, [historyQuery, statusFilter, tagFilter, loadHistory]);

  const loadSettings = useCallback(async () => {
    const request = ++settingsRequest.current;
    try {
      const { startup_warning, ...nextSettings } = await invoke<AppSettings & { startup_warning?: string }>("get_settings");
      if (request !== settingsRequest.current) return;
      writer.load(nextSettings);
      setStartupWarning(startup_warning ?? null);
      if (startup_warning) {
        const labels = messages[nextSettings.ui_language] ?? messages["zh-CN"];
        toast({ message: `${labels.launchAtStartup} · ${startup_warning}`, variant: "error" });
      }
      if (!nextSettings.api_key && !nextSettings.transcription_use_local_model) { setView("onboarding"); }
    } catch (error) {
      console.error("Failed to load settings:", error);
      throw error;
    }
  }, [setView, toast, writer]);

  const importSettings = useCallback(async (json: string) => {
    setImportingSettings(true);
    try {
      if (!await writer.flush()) return;
      const message = await invoke<string>("import_settings_json", { json });
      await loadSettings();
      setSettingsFeedback({ tone: "success", message });
    } catch (error) {
      setSettingsFeedback({ tone: "error", message: String(error) });
    } finally {
      setImportingSettings(false);
    }
  }, [writer, loadSettings]);

  const checkPermissions = useCallback(async () => {
    const [microphone, accessibility] = await Promise.all([
      invoke<boolean>("check_microphone"), invoke<boolean>("check_accessibility"),
    ]);
    setMicrophoneOk(microphone); setAccessibilityOk(accessibility);
  }, []);

  const waitForPermission = useCallback(
    async (command: "check_microphone" | "check_accessibility", setter: (value: boolean) => void, attempts = 15) => {
      for (let index = 0; index < attempts; index += 1) {
        const ok = await invoke<boolean>(command);
        setter(ok);
        if (ok) return true;
        if (index < attempts - 1) { await new Promise((resolve) => setTimeout(resolve, 1000)); }
      }
      return false;
    }, [],
  );

  useEffect(() => {
    try {
      void loadSettings().catch((error) => toast({ message: String(error), variant: "error" }));
      void checkPermissions();
      void invoke<boolean>("global_shortcuts_supported").then(setGlobalShortcutsSupported).catch(console.error);
    } catch (error) {
      console.error("Initialization error:", error);
    }
    const unlistenHistory = listen("history-updated", () => { void loadHistory(true); });
    const unlistenError = listen<string>("transcription-error", (event) => {
      setErrorMsg(event.payload); window.setTimeout(() => setErrorMsg(null), 5000);
    });
    const unlistenFailed = listen<string>("transcription-failed", (event) => {
      setErrorMsg(event.payload); window.setTimeout(() => setErrorMsg(null), 5000);
    });
    const unlistenShortcutConflict = listen<string>("shortcut-conflict", (event) => { setShortcutConflictMsg(event.payload); });
    const unlistenPolishError = listen<string>("polish-error", (event) => {
      setPolishErrorMsg(event.payload);
      window.setTimeout(() => setPolishErrorMsg(null), 5000);
    });
    return () => {
      unlistenHistory.then((dispose) => dispose());
      unlistenError.then((dispose) => dispose());
      unlistenFailed.then((dispose) => dispose());
      unlistenShortcutConflict.then((dispose) => dispose());
      unlistenPolishError.then((dispose) => dispose());
    };
  }, [checkPermissions, loadHistory, loadSettings, toast]);

  useEffect(() => () => {
    window.clearTimeout(copyTimerRef.current);
  }, []);

  useEffect(() => {
    if (microphoneOk && accessibilityOk) return;
    const interval = window.setInterval(() => { void checkPermissions(); }, 2000);
    return () => window.clearInterval(interval);
  }, [microphoneOk, accessibilityOk, checkPermissions]);

  useEffect(() => {
    if (!accessibilityOk || !globalShortcutsSupported) return;
    invoke("initialize_enigo").catch((error) => { console.error("Failed to initialize auto-paste:", error); });
  }, [accessibilityOk, globalShortcutsSupported]);

  useEffect(() => {
    invoke<string>("get_default_polish_prompt").then(setDefaultPolishPrompt).catch(() => {});
  }, []);

  const handleEnableMicrophone = useCallback(async () => {
    await invoke("request_microphone");
    await waitForPermission("check_microphone", setMicrophoneOk);
  }, [waitForPermission]);

  const handleEnableAccessibility = useCallback(async () => {
    await invoke("request_accessibility");
    await waitForPermission("check_accessibility", setAccessibilityOk);
  }, [waitForPermission]);

  const startRecording = useCallback(async () => {
    try {
      await invoke("start_streaming_recording");
    } catch (error) {
      const message = String(error);
      setErrorMsg(message);
      toast({ message, variant: "error" });
      window.setTimeout(() => setErrorMsg(null), 5000);
    }
  }, [toast]);

  const updateSettings = useCallback((patch: Partial<AppSettings>) => {
    if ("api_key" in patch || "api_base_url" in patch || "model" in patch) {
      setApiKeyStatus("untested");
      setApiKeyError(null);
    }
    setSettingsFeedback(null);
    writer.edit(patch);
  }, [writer]);

  const setRecordingShortcut = useCallback(async (shortcut: string) => {
    setShortcutConflictMsg(null);
    await invoke("set_recording_shortcut", { shortcut });
    writer.shortcutSaved(shortcut);
  }, [writer]);

  const persistSettings = useCallback(async (patch?: Partial<AppSettings>, successMessage = m.settingsSaved) => {
    if (!await writer.flush(patch)) return false;
    if (patch?.launch_at_startup !== undefined) setStartupWarning(null);
    setSettingsFeedback({ tone: "success", message: successMessage });
    toast({ message: successMessage, variant: "success" });
    return true;
  }, [writer, m, toast]);

  const retryStartup = useCallback(async () => {
    if (!settings || !await writer.flush()) return;
    try {
      await invoke("toggle_autostart", { enabled: settings.launch_at_startup });
      setStartupWarning(null);
    } catch (error) {
      setStartupWarning(String(error));
    }
  }, [settings, writer]);

  useEffect(() => {
    if (settingsFeedback?.tone !== "success") return;
    const timer = window.setTimeout(() => {
      setSettingsFeedback((current) => current === settingsFeedback ? null : current);
    }, 3000);
    return () => window.clearTimeout(timer);
  }, [settingsFeedback]);

  const flushAutoSave = useCallback(() => writer.flush(), [writer]);

  useEffect(() => {
    const flush = () => { void writer.flush(); };
    window.addEventListener("pagehide", flush);
    return () => {
      window.removeEventListener("pagehide", flush);
      flush();
    };
  }, [writer]);

  const testApiKey = useCallback(async (apiKey: string, apiBaseUrl: string, model: string) => {
    if (!apiKey || !apiBaseUrl) return;
    setApiKeyStatus("testing"); setApiKeyError(null);
    try {
      await invoke("validate_api_key", { apiKey, apiBaseUrl, model });
      setApiKeyStatus("ok");
    } catch (error) {
      const detail = String(error);
      const isUpstreamOverload = /upstream|overloaded|429|503|upstream service/i.test(detail);
      setApiKeyStatus(isUpstreamOverload ? "warn" : "error");
      setApiKeyError(`${detail}\n${m.optionalValidationHint}`);
    }
  }, [m]);

  const copyText = useCallback(async (text: string, id: number) => {
    try {
      await writeText(text);
      setCopied(id);
      window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = window.setTimeout(() => setCopied(null), 1500);
    } catch (error) {
      toast({ message: String(error), variant: "error" });
    }
  }, [toast]);

  const stopAudio = useCallback(() => {
    if (audioElRef.current) {
      audioElRef.current.pause();
      audioElRef.current.src = "";
      audioElRef.current = null;
    }
    cancelAnimationFrame(audioAnimRef.current);
    setPlayingAudioId(null);
    setAudioProgress(0);
    setAudioDuration(0);
    setAudioPaused(false);
  }, []);

  const playAudio = useCallback(async (path: string, id: number) => {
    // Pause/resume if clicking the same entry
    if (playingAudioId === id && audioElRef.current) {
      if (audioElRef.current.paused) {
        audioElRef.current.play().then(() => {
          setAudioPaused(false);
          // Resume animation loop
          const tick = () => {
            if (audioElRef.current && !audioElRef.current.paused && playingAudioId === id) {
              setAudioProgress(audioElRef.current.currentTime);
              audioAnimRef.current = requestAnimationFrame(tick);
            }
          };
          audioAnimRef.current = requestAnimationFrame(tick);
        }).catch(() => {});
      } else {
        audioElRef.current.pause();
        setAudioPaused(true);
        cancelAnimationFrame(audioAnimRef.current);
      }
      return;
    }
    // Stop any currently playing audio first
    stopAudio();

    try {
      // Load audio data
      let url = audioUrls[id];
      if (!url) {
        const base64 = await invoke<string>("read_audio_file", { path });
        url = `data:audio/wav;base64,${base64}`;
        setAudioUrls((prev) => ({ ...prev, [id]: url }));
      }

      // Create and play Audio element
      const audio = new Audio(url);
      audioElRef.current = audio;
      audio.volume = 1;

      audio.addEventListener("loadedmetadata", () => {
        setAudioDuration(audio.duration);
      });

      audio.addEventListener("ended", () => {
        stopAudio();
      });

      audio.addEventListener("error", (e) => {
        console.error("Audio playback error:", e);
        // Invalidate cached URL so retry can re-fetch from backend
        setAudioUrls((prev) => {
          const next = { ...prev };
          delete next[id];
          return next;
        });
        stopAudio();
      });

      // Reset progress before starting new playback (prevents stale highlight on text)
      setAudioProgress(0);
      setAudioDuration(0);
      try {
        await audio.play();
      } catch (playError) {
        console.warn("Audio play failed:", playError);
        stopAudio();
        return;
      }
      setPlayingAudioId(id);

      // Animation loop for progress tracking — scoped to this entry id to prevent
      // cross-entry state leakage when rapidly switching between audio entries.
      const tick = () => {
        if (audioElRef.current && audioElRef.current === audio) {
          setAudioProgress(audio.currentTime);
          audioAnimRef.current = requestAnimationFrame(tick);
        }
      };
      audioAnimRef.current = requestAnimationFrame(tick);
    } catch (error) {
      console.error("Failed to load/play audio:", error);
      stopAudio();
    }
  }, [playingAudioId, audioUrls, stopAudio]);

  const seekAudio = useCallback((time: number) => {
    if (audioElRef.current) {
      audioElRef.current.currentTime = time;
      setAudioProgress(time);
    }
  }, []);

  const transcribeFile = useCallback(async (fileData: string, fileName: string, polish: boolean) => {
    setUploadingFile(true);
    try {
      return await invoke<string>("transcribe_file", { fileData, fileName, polish });
    } finally {
      setUploadingFile(false);
    }
  }, []);

  const loadLogs = useCallback(async () => {
    try {
      const entries = await invoke<LogEntry[]>("get_logs");
      setLogs(entries);
    } catch { /* ignore */ }
  }, []);

  const clearLogs = useCallback(async () => {
    await invoke("clear_logs");
    setLogs([]);
  }, []);

  const copyAllLogs = useCallback(async () => {
    const text = logs.map(l => `[${l.timestamp}] [${l.level}] ${l.target}: ${l.message}`).join('\n');
    await writeText(text);
  }, [logs]);

  useEffect(() => {
    if (view === "diagnostics") {
      loadLogs();
      const interval = window.setInterval(loadLogs, 2000);
      return () => window.clearInterval(interval);
    }
  }, [view, loadLogs]);

  useEffect(() => {
    if (logsAutoScroll && logContainerRef.current) {
      logContainerRef.current.scrollTop = logContainerRef.current.scrollHeight;
    }
  }, [logs, logsAutoScroll]);

  const deleteEntry = useCallback(async (id: number) => {
    await invoke("delete_history_entry", { id });
    if (playingAudioId === id) stopAudio();
    setHistory((items) => items.filter((item) => item.id !== id));
    setAudioUrls((prev) => {
      const next = { ...prev };
      delete next[id];
      return next;
    });
    setSelectedIds((prev) => { const next = new Set(prev); next.delete(id); return next; });
    await loadHistory(true);
  }, [playingAudioId, stopAudio, loadHistory]);

  const deleteSelected = useCallback(async (ids: number[]) => {
    if (ids.length === 0) return;
    await invoke("delete_history_entries", { ids });
    const deleted = new Set(ids);
    if (playingAudioId !== null && deleted.has(playingAudioId)) stopAudio();
    setHistory((items) => items.filter((item) => !deleted.has(item.id)));
    setAudioUrls((prev) => {
      const next = { ...prev };
      for (const id of ids) delete next[id];
      return next;
    });
    setSelectedIds(new Set());
    await loadHistory(true);
  }, [playingAudioId, stopAudio, loadHistory]);

  const clearHistory = useCallback(async () => {
    await invoke("clear_history");
    stopAudio();
    setAudioUrls({});
    setHistory([]);
    setSelectedIds(new Set());
    await loadHistory();
    toast({ message: m.clearSuccess, variant: "success" });
  }, [stopAudio, loadHistory, m, toast]);

  const retryEntry = useCallback(async (id: number) => {
    setRetrying(id);
    try { await invoke("retry_transcription", { id }); await loadHistory(); }
    catch (error) { toast({ variant: "error", message: `${m.transcriptionFailed} · ${String(error)}` }); }
    finally { setRetrying(null); }
  }, [loadHistory, m, toast]);

  const hasApiConfig = settings ? Boolean(settings.api_key.trim() && settings.api_base_url.trim()) : false;
  const canProceed = hasApiConfig && microphoneOk && (isMac ? accessibilityOk : true);

  const navItems: Array<{ id: View; icon: React.ReactNode; label: string }> = useMemo(() => [
    { id: "history", icon: <History size={16} />, label: m.history },
    { id: "stats", icon: <BarChart3 size={16} />, label: (m as Record<string, string>).stats ?? "Stats" },
    { id: "settings", icon: <Settings size={16} />, label: m.settings },
  ], [m]);

  return {
    view, setView, history, settings, expandedId, setExpandedId, copied, setCopied,
    retrying, microphoneOk, accessibilityOk, globalShortcutsSupported, errorMsg, apiKeyStatus, apiKeyError,
    showModelGuide, setShowModelGuide, searchQuery, setSearchQuery, statusFilter,
    setStatusFilter, tagFilter, setTagFilter, savingSettings, settingsFeedback, setSettingsFeedback, startupWarning, retryStartup,
    appVersion, selectedIds, setSelectedIds, hasMore, historyLoadState,
    shortcutConflictMsg, updateStatus, downloading, downloadMsg, updateInfo,
    polishErrorMsg, uploadingFile, transcribeFile, playingAudioId, audioUrls,
 audioProgress, audioDuration, stopAudio, seekAudio,
 audioPaused, logs, logsAutoScroll,
    setLogsAutoScroll, logContainerRef, defaultPolishPrompt, darkMode, setDarkMode,
    uiLanguage, m, stats, todayCount, hasApiConfig, canProceed,
    navItems, updateSettings, setRecordingShortcut, persistSettings, testApiKey,
    copyText, playAudio, loadLogs, clearLogs, copyAllLogs, flushAutoSave,
    deleteEntry, deleteSelected, clearHistory, retryEntry, loadHistory, importingSettings, importSettings,
    startRecording,
    handleEnableMicrophone, handleEnableAccessibility, checkForUpdates, downloadAndInstall,
  };
}
