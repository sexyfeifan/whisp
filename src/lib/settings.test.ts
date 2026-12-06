import { describe, expect, it } from "vitest";
import type { AppSettings } from "../types";
import { mergeSettings } from "./settings";

const settings = {
  api_base_url: "https://asr.example/v1",
  api_key: "asr-key",
  ai_polish_api_url: "https://polish.example/v1",
  ai_polish_api_key: "polish-key",
  summary_api_base_url: "",
  summary_api_key: "summary-key",
  diarization_api_base_url: "https://diarization.example",
  diarization_api_key: "diarization-key",
} as AppSettings;

describe("mergeSettings", () => {
  it("clears the keys tied to a changed service origin before the draft can be used", () => {
    const draft = mergeSettings(settings, { api_base_url: "https://new.example/v1" });
    expect(draft.api_key).toBe("");
    expect(draft.summary_api_key).toBe("");
    expect(draft.ai_polish_api_key).toBe("polish-key");
  });

  it("keeps the key for another path on the same origin", () => {
    expect(mergeSettings(settings, { api_base_url: "https://asr.example:443/v2" }).api_key)
      .toBe("asr-key");
  });
});
