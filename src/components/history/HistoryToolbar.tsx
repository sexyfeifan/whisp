import { CheckSquare, Download, FileText, Loader2, Trash2, Upload } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import type { UiLanguage } from "../../lib/constants";
import { useToast } from "../ui/toast-context";
import { HistoryActions } from "./HistoryActions";
import { getHistoryLabels } from "./labels";

interface HistoryToolbarProps {
  selectedIds: Set<number>;
  hasRecords: boolean;
  m: Record<string, string>;
  uiLanguage: UiLanguage;
  selecting: boolean;
  toggleSelecting: () => void;
  handleUploadAudio: () => void;
  uploadingFile: boolean;
  handleBatchExport: (fmt: string) => Promise<void>;
  onClear: () => void;
}

export function HistoryToolbar({
  selectedIds, hasRecords, m, uiLanguage, selecting, toggleSelecting,
  handleUploadAudio, uploadingFile,
  handleBatchExport,
  onClear,
}: HistoryToolbarProps) {
  const labels = getHistoryLabels(uiLanguage);
  const { toast } = useToast();

  async function exportHistory() {
    try {
      const csv = await invoke<string>("export_history");
      const ts = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
      const path = await invoke<string>("save_export_to_file", { content: csv, filename: `whisp_history_${ts}.csv` });
      await revealItemInDir(path);
    } catch (error) {
      toast({ variant: "error", message: String(error) });
    }
  }

  return (
    <div className="history-index-heading">
        <h1 id="history-index-title">{labels.heading}</h1>
        <HistoryActions label={labels.more}>
          {(close) => (
            <>
              <button type="button" className="history-action" disabled={uploadingFile} onClick={() => { close(); handleUploadAudio(); }}>
                {uploadingFile ? <Loader2 size={14} className="animate-spin" /> : <Upload size={14} />} {m.uploadAudio}
              </button>
              <button type="button" className="history-action" disabled={!hasRecords} onClick={() => { close(); void exportHistory(); }}>
                <Download size={14} /> {m.exportHistory} (CSV)
              </button>
              <button type="button" className="history-action" disabled={!hasRecords && !selecting} onClick={() => { close(); toggleSelecting(); }}>
                <CheckSquare size={14} /> {selecting ? labels.finishSelection : labels.selectMultiple}
              </button>
              {selectedIds.size > 0 && (
                <div className="history-action-group">
                  <span className="history-action-label">{m.exportHistory} ({selectedIds.size})</span>
                  {(["srt", "markdown", "csv", "json", "txt"] as const).map((fmt) => (
                    <button key={fmt} type="button" className="history-action" onClick={() => { close(); void handleBatchExport(fmt); }}>
                      <FileText size={14} /> {fmt === "markdown" ? "Markdown" : fmt.toUpperCase()}
                    </button>
                  ))}
                </div>
              )}
              <button type="button" className="history-action history-action-danger" disabled={!hasRecords} onClick={() => { close(); onClear(); }}>
                <Trash2 size={14} /> {m.clearConfirmTitle}
              </button>
            </>
          )}
        </HistoryActions>
    </div>
  );
}
