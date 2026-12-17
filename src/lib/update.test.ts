import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import * as core from "@tauri-apps/api/core";
import * as updater from "@tauri-apps/plugin-updater";
import type { AppState } from "../hooks/useApp";
import { messages } from "../i18n";
import { AboutPage } from "../pages/AboutPage";
import { SettingsAppPage } from "../pages/SettingsAppPage";
import { checkRelease, latestReleaseUrl, releaseInfo } from "./update";

vi.mock("@tauri-apps/api/core", { spy: true });
vi.mock("@tauri-apps/plugin-updater", { spy: true });
afterEach(() => {
  vi.restoreAllMocks();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

describe("releaseInfo", () => {
  it("keeps the manual release on the official page without in-app installation", () => {
    const release = releaseInfo("0.0.2", "", "", false);
    expect(release.installInApp).toBe(false);
    expect(release.releaseUrl).toBe("https://github.com/sexyfeifan/Whisp/releases/tag/v0.0.2");
  });

  it("allows in-app installation when the updater has provided a release", () => {
    expect(releaseInfo("0.0.2", "", "", true).installInApp).toBe(true);
  });

  it("uses the official releases page when the version is not a stable tag", () => {
    expect(releaseInfo("0.0.2-beta", "", "", false).releaseUrl)
      .toBe("https://github.com/sexyfeifan/Whisp/releases/latest");
  });
});

describe("checkRelease", () => {
  it("keeps the signed update handle and skips the fallback on success", async () => {
    const update = new updater.Update({ rid: 1, currentVersion: "0.0.3", version: "0.0.4", rawJson: {} });
    vi.mocked(updater.check).mockResolvedValue(update);
    const release = await checkRelease();
    expect(release?.update).toBe(update);
    expect(release?.info.installInApp).toBe(true);
    expect(core.invoke).not.toHaveBeenCalled();
  });

  it("does not offer a downgrade when the updater finds no newer version", async () => {
    vi.mocked(updater.check).mockResolvedValue(null);
    expect(await checkRelease()).toBeNull();
    expect(core.invoke).not.toHaveBeenCalled();
  });

  it("offers only the official manual download when the fallback finds a release", async () => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    vi.mocked(updater.check).mockRejectedValue(new Error("feed unavailable"));
    vi.mocked(core.invoke).mockResolvedValue({
      has_update: true, latest_version: "0.0.4", release_notes: "", published_at: "",
      error: "", release_url: "https://untrusted.example/",
    });
    expect(await checkRelease()).toEqual({ update: null, info: releaseInfo("0.0.4", "", "", false) });
  });

  it("distinguishes two failed checks from an up-to-date result", async () => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    vi.mocked(updater.check).mockRejectedValue(new Error("feed unavailable"));
    vi.mocked(core.invoke)
      .mockResolvedValueOnce({ error: "HTTP 503", has_update: false })
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce({ error: "", has_update: false });
    await expect(checkRelease()).rejects.toThrow("HTTP 503");
    await expect(checkRelease()).rejects.toThrow("offline");
    expect(await checkRelease()).toBeNull();
    expect(latestReleaseUrl).toBe("https://github.com/sexyfeifan/Whisp/releases/latest");
  });
});

describe.each([AboutPage, SettingsAppPage])("%s update recovery", (Page) => {
  const m = messages.en;
  it.each(["error", "install-error"] as const)("offers retry and manual download on %s", (updateStatus) => {
    vi.stubGlobal("localStorage", { getItem: () => null });
    const app: Partial<AppState> = {
      updateStatus, m, navItems: [], settings: { ui_language: "en" } as AppState["settings"], uiLanguage: "en",
    };
    const html = renderToStaticMarkup(createElement(Page, app as AppState));
    expect(html).toContain(updateStatus === "error" ? m.updateError : m.updateInstallError);
    expect(html).toContain(m.retry);
    expect(html).toContain(m.manualUpdateDownload);
    expect(html).not.toContain(m.upToDate);
  });
});
