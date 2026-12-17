import { afterEach, describe, expect, it, vi } from "vitest";
import type { AppSettings } from "../types";
import { SettingsWriter } from "./settingsWriter";

const initial = {
  api_base_url: "https://asr.example/v1",
  api_key: "asr-key",
  ai_polish_api_url: "https://polish.example/v1",
  ai_polish_api_key: "",
  summary_api_base_url: "",
  summary_api_key: "",
  diarization_api_base_url: "",
  diarization_api_key: "",
  model: "first",
  launch_at_startup: false,
} as AppSettings;

function setup() {
  vi.useFakeTimers();
  const write = vi.fn<(draft: AppSettings) => Promise<void>>().mockResolvedValue(undefined);
  const failed = vi.fn();
  const publish = vi.fn();
  const saving = vi.fn();
  const writer = new SettingsWriter({ write, publish, failed, saving });
  writer.load(initial);
  return { writer, write, failed, publish, saving };
}

afterEach(() => vi.useRealTimers());

describe("settings persistence", () => {
  it("does not write untouched settings and flushes the latest edit once on navigation", async () => {
    const { writer, write } = setup();
    expect(await writer.flush()).toBe(true);
    expect(write).not.toHaveBeenCalled();
    writer.edit({ model: "second" });
    await vi.advanceTimersByTimeAsync(700);
    writer.edit({ model: "third" });
    writer.edit({ api_base_url: "https://new.example" });
    const leaving = writer.flush();
    expect(writer.flush()).toBe(leaving);
    expect(await leaving).toBe(true);
    await vi.runAllTimersAsync();
    expect(write).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ model: "third", api_key: "" }));
  });

  it("serializes new edits behind a slow save and waits for the newest values before leaving", async () => {
    const { writer, write, failed, saving } = setup();
    let resolve!: () => void;
    write.mockReturnValueOnce(new Promise<void>((done) => { resolve = done; }));
    writer.edit({ model: "second" });
    await vi.advanceTimersByTimeAsync(800);
    expect(write).toHaveBeenCalledTimes(1);
    writer.edit({ model: "third" });
    writer.edit({ language: "auto" });
    const leaving = writer.flush();
    expect(write).toHaveBeenCalledTimes(1);
    resolve();
    expect(await leaving).toBe(true);
    expect(write).toHaveBeenCalledTimes(2);
    expect(write).toHaveBeenLastCalledWith(expect.objectContaining({ model: "third", language: "auto" }));
    expect(failed).not.toHaveBeenCalled();
    expect(saving.mock.calls).toEqual([[true], [false]]);
  });

  it("retains a failed draft for retry, including subsequent shortcut updates", async () => {
    const { writer, write, failed } = setup();
    write.mockRejectedValueOnce("disk full");
    writer.edit({ model: "second" });
    await vi.advanceTimersByTimeAsync(800);
    expect(failed).toHaveBeenCalledExactlyOnceWith("disk full", expect.objectContaining({ model: "second" }), undefined);
    writer.shortcutSaved("Ctrl+Shift+U");
    expect(await writer.flush()).toBe(true);
    expect(write).toHaveBeenLastCalledWith(expect.objectContaining({ model: "second", shortcut: "Ctrl+Shift+U" }));
    expect(write).toHaveBeenCalledTimes(2);
  });

  it("does not show or persist a rejected launch change until the explicit retry succeeds", async () => {
    const { writer, write, failed, publish } = setup();
    const patch = { launch_at_startup: true };
    write.mockRejectedValueOnce("denied");
    expect(await writer.flush(patch)).toBe(false);
    expect(failed).toHaveBeenCalledExactlyOnceWith("denied", expect.objectContaining(patch), patch);
    expect(publish).toHaveBeenCalledExactlyOnceWith(initial);
    expect(await writer.flush(patch)).toBe(true);
    expect(publish).toHaveBeenLastCalledWith(expect.objectContaining(patch));
  });

  it("keeps edits made while an explicit action is being committed", async () => {
    const { writer, write, publish } = setup();
    let resolve!: () => void;
    write.mockReturnValueOnce(new Promise<void>((done) => { resolve = done; }));
    const action = writer.flush({ launch_at_startup: true });
    await vi.advanceTimersByTimeAsync(0);
    writer.edit({ model: "third" });
    resolve();
    expect(await action).toBe(true);
    const merged = expect.objectContaining({ launch_at_startup: true, model: "third" });
    expect(write).toHaveBeenLastCalledWith(merged);
    expect(publish).toHaveBeenLastCalledWith(merged);
  });
});
