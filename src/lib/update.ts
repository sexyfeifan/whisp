import { invoke } from "@tauri-apps/api/core";
import { check, type Update } from "@tauri-apps/plugin-updater";

export interface UpdateInfo {
  latestVersion: string;
  releaseUrl: string;
  releaseNotes: string;
  publishedAt: string;
  installInApp: boolean;
}

const releases = "https://github.com/sexyfeifan/Whisp/releases";
export const latestReleaseUrl = releases + "/latest";

export function releaseInfo(
  version: string,
  releaseNotes: string,
  publishedAt: string,
  installInApp: boolean,
): UpdateInfo {
  const releaseUrl = /^\d+\.\d+\.\d+$/.test(version)
    ? releases + "/tag/v" + version
    : latestReleaseUrl;
  return { latestVersion: version, releaseUrl, releaseNotes, publishedAt, installInApp };
}

// Only the signed updater can supply an installable handle. The fallback
// command compares versions against the same feed and only offers a web page.
export async function checkRelease(): Promise<{ info: UpdateInfo; update: Update | null } | null> {
  try {
    const update = await check({ timeout: 10_000 });
    if (!update) return null;
    return { update, info: releaseInfo(update.version, update.body ?? "", update.date ?? "", true) };
  } catch (error) {
    console.warn("Updater check failed, falling back to GitHub API", error);
  }

  const result = await invoke<{
    has_update: boolean; latest_version: string;
    release_notes: string; published_at: string; error: string;
  }>("check_for_updates");
  if (result.error) throw new Error(result.error);
  if (!result.has_update) return null;
  return {
    update: null,
    info: releaseInfo(result.latest_version, result.release_notes, result.published_at, false),
  };
}
