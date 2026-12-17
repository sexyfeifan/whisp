import { useState } from "react";
import { Button } from "../ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "../ui/dialog";

export type HistoryDeleteTarget =
  | { kind: "entry"; id: number }
  | { kind: "selected"; ids: number[] }
  | { kind: "clear" }
  | { kind: "discard"; id: number };

interface HistoryDeleteDialogProps {
  target: HistoryDeleteTarget;
  onConfirm: () => Promise<void>;
  onClose: () => void;
  m: Record<string, string>;
}

export function HistoryDeleteDialog({ target, onConfirm, onClose, m }: HistoryDeleteDialogProps) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const clear = target.kind === "clear";
  const discard = target.kind === "discard";
  const title = clear ? m.clearConfirmTitle : discard ? m.discardRecordingTitle
    : target.kind === "selected" ? m.deleteSelectedTitle.replace("{count}", String(target.ids.length))
    : m.deleteEntryTitle;

  async function confirm() {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await onConfirm();
      onClose();
    } catch (err) {
      const message = clear ? m.clearFailed : discard ? m.discardRecordingFailed : m.deleteFailed;
      setError(`${message} ${String(err)}`);
      setBusy(false);
    }
  }

  return (
    <Dialog open onOpenChange={(open) => { if (!open && !busy) onClose(); }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle className="pe-6">{title}</DialogTitle>
          <DialogDescription>
            {clear ? m.clearConfirmDesc : discard ? m.discardRecordingDesc : m.deleteConfirmDesc}
          </DialogDescription>
        </DialogHeader>
        {error && <p role="alert" className="text-sm break-words text-[hsl(var(--destructive))]">{error}</p>}
        <DialogFooter>
          <Button autoFocus type="button" variant="ghost" size="sm" disabled={busy} onClick={onClose}>
            {m.cancel}
          </Button>
          <Button type="button" variant="danger" size="sm" disabled={busy} onClick={() => void confirm()}>
            {clear ? m.clearConfirm : discard ? m.discardRecording : m.delete}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
