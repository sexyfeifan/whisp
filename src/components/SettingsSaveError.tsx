import type { AppState } from "../hooks/useApp";
import { Button } from "./ui/button";

export function SettingsSaveError({ settingsFeedback, savingSettings, persistSettings, m }: AppState) {
  if (settingsFeedback?.retry === undefined) return null;
  return (
    <div role="alert" className="flex items-center gap-4 px-6 py-4 text-xs text-[hsl(var(--destructive))]">
      <span className="min-w-0 flex-1 break-words">{settingsFeedback.message}</span>
      <Button
        variant="secondary"
        size="sm"
        disabled={savingSettings}
        onClick={() => void persistSettings(settingsFeedback.retry ?? undefined)}
      >
        {m.retrySettings}
      </Button>
    </div>
  );
}
