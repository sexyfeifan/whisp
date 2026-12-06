import type { AppSettings } from "../types";

function origin(endpoint: string): string | null {
  try {
    const url = new URL(endpoint.trim());
    return url.protocol === "https:" || url.protocol === "http:" ? url.origin : null;
  } catch {
    return null;
  }
}

function summaryEndpoint(settings: AppSettings): string {
  return settings.summary_api_base_url.trim() || settings.api_base_url;
}

export function mergeSettings(current: AppSettings, patch: Partial<AppSettings>): AppSettings {
  const next = { ...current, ...patch };
  const credentials = [
    ["api_key", current.api_base_url, next.api_base_url],
    ["ai_polish_api_key", current.ai_polish_api_url, next.ai_polish_api_url],
    ["summary_api_key", summaryEndpoint(current), summaryEndpoint(next)],
    ["diarization_api_key", current.diarization_api_base_url, next.diarization_api_base_url],
  ] as const;
  for (const [key, before, after] of credentials) {
    if (origin(before) !== origin(after) && current[key].trim() === next[key].trim()) {
      next[key] = "";
    }
  }
  return next;
}
