import { useRef, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { AlertCircle, ExternalLink, RefreshCw } from "lucide-react";
import type { AppState } from "../hooks/useApp";
import { latestReleaseUrl } from "../lib/update";
import { Button } from "./ui/button";

export function ReleaseLink({ url, label, disabled }: { url: string; label: string; disabled?: boolean }) {
  const opening = useRef(false);
  const [showUrl, setShowUrl] = useState(false);

  async function openRelease(event: React.MouseEvent) {
    if (opening.current || event.detail > 1) return;
    opening.current = true;
    try {
      await openUrl(url);
      setShowUrl(false);
    } catch {
      // Keep the official URL selectable if the system browser cannot launch.
      setShowUrl(true);
    } finally {
      opening.current = false;
    }
  }

  return (
    <>
      <Button variant="secondary" size="sm" disabled={disabled} onClick={openRelease}>
        <ExternalLink size={12} className="mr-1" /> {label}
      </Button>
      {showUrl && <p role="status" className="w-full select-all break-all text-xs">{url}</p>}
    </>
  );
}

type RecoveryProps = Pick<AppState, "updateStatus" | "checkForUpdates" | "downloadAndInstall" | "m">;

export function UpdateRecovery({ updateStatus, checkForUpdates, downloadAndInstall, m }: RecoveryProps) {
  if (updateStatus !== "error" && updateStatus !== "install-error") return null;
  const installing = updateStatus === "install-error";

  return (
    <>
      <p role="alert" className="flex items-center gap-1.5 text-sm text-[hsl(var(--destructive))]">
        <AlertCircle size={14} /> {installing ? m.updateInstallError : m.updateError}
      </p>
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="secondary" size="sm" onClick={installing ? downloadAndInstall : checkForUpdates}>
          <RefreshCw size={12} className="mr-1" /> {m.retry}
        </Button>
        <ReleaseLink url={latestReleaseUrl} label={m.manualUpdateDownload} />
      </div>
    </>
  );
}
