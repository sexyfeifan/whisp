import type { AppSettings } from "../types";
import { mergeSettings } from "./settings";

type Patch = Partial<AppSettings>;

type Effects = {
  write: (settings: AppSettings) => Promise<void>;
  publish: (settings: AppSettings) => void;
  saving: (active: boolean) => void;
  failed: (error: unknown, settings: AppSettings, patch?: Patch) => void;
};

// Keep the draft synchronous. React can replay state updaters and delay rendering
// until after a click on Done or a navigation link.
export class SettingsWriter {
  private draft: AppSettings | null = null;
  private dirty = false;
  private timer?: ReturnType<typeof setTimeout>;
  private pending?: Promise<boolean>;

  constructor(private effects: Effects) {}

  load(settings: AppSettings) {
    clearTimeout(this.timer);
    this.draft = settings;
    this.dirty = false;
    this.effects.publish(settings);
  }

  shortcutSaved(shortcut: string) {
    if (!this.draft) return;
    this.draft = { ...this.draft, shortcut };
    this.effects.publish(this.draft);
  }

  edit(patch: Patch) {
    if (!this.draft) return;
    this.draft = mergeSettings(this.draft, patch);
    this.dirty = true;
    this.effects.publish(this.draft);
    clearTimeout(this.timer);
    this.timer = setTimeout(() => void this.flush(), 800);
  }

  flush(patch?: Patch): Promise<boolean> {
    clearTimeout(this.timer);
    if (!this.draft) return Promise.resolve(false);
    if (!patch && this.pending) return this.pending;
    if (!patch && !this.dirty) return Promise.resolve(true);

    this.effects.saving(true);
    const task = (this.pending ?? Promise.resolve()).then(() => this.writeLatest(patch)).finally(() => {
      if (task === this.pending) {
        this.pending = undefined;
        this.effects.saving(false);
      }
    });
    this.pending = task;
    return task;
  }

  private async writeLatest(patch?: Patch): Promise<boolean> {
    while (this.draft && (this.dirty || patch)) {
      clearTimeout(this.timer);
      const before = this.draft;
      const next = patch ? mergeSettings(before, patch) : before;
      try {
        await this.effects.write(next);
      } catch (error) {
        // A newer edit may already have fixed an invalid field.
        if (!patch && before !== this.draft) continue;
        this.effects.failed(error, next, patch);
        return false;
      }
      if (before === this.draft) this.dirty = false;
      if (patch) {
        // Explicit actions (e.g. launch at login) only become visible after a
        // successful write. Never replace fields edited while waiting.
        const unchanged = Object.entries(patch).filter(([key]) =>
          before[key as keyof AppSettings] === this.draft?.[key as keyof AppSettings]);
        this.draft = mergeSettings(this.draft, Object.fromEntries(unchanged));
        this.effects.publish(this.draft);
        patch = undefined;
      }
    }
    return true;
  }
}
