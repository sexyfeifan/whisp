import { useState, useRef, useEffect, useCallback } from "react";
import { Search, Check, Tag, AlertCircle, ArrowLeft, Loader2 } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { Button } from "../components/ui/button";
import { Input } from "../components/ui/input";
import { useToast } from "../components/ui/toast-context";
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogFooter } from "../components/ui/dialog";
import { HistoryToolbar, HistoryReader, HistorySummaryModal, HistoryUploadDialog, HistoryDeleteDialog, useRetryableRecording } from "../components/history";
import type { HistoryDeleteTarget, SummaryModalState, UploadConfirmState } from "../components/history";
import { getHistoryLabels } from "../components/history/labels";
import type { AppState } from "../hooks/useApp";
import type { HistoryEntry } from "../types";
import type { UiLanguage } from "../lib/constants";
import "./HistoryWorkspace.css";

function groupByTime(entries: HistoryEntry[], m: Record<string, string>, language: UiLanguage) {
  const now = new Date();
  const today = now.toDateString();
  const yesterday = new Date(now);
  yesterday.setDate(yesterday.getDate() - 1);
  const groups = new Map<string, { key: string; label: string; shortDate: string | null; entries: HistoryEntry[] }>();
  for (const entry of entries) {
    const date = new Date(entry.timestamp * 1000);
    const key = date.toDateString();
    const existing = groups.get(key);
    if (existing) {
      existing.entries.push(entry);
      continue;
    }
    const relative = key === today ? m.today : key === yesterday.toDateString() ? m.yesterday : null;
    const label = date.toLocaleDateString(language, {
      month: "short",
      day: "numeric",
      ...(date.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
    });
    groups.set(key, { key, label: relative || label, shortDate: relative ? label : null, entries: [entry] });
  }
  return Array.from(groups.values());
}

function entryHeading(entry: HistoryEntry, fallback: string) {
  const text = (entry.polished_text || entry.text).trim();
  const firstClause = text.split(/[\r\n。！？!?]/u, 1)[0].trim();
  const symbols = Array.from(firstClause || text);
  if (symbols.length <= 36) return symbols.join("") || fallback;
  return symbols.slice(0, 36).join("").trimEnd() + "…";
}

export function HistoryPage(app: AppState) {
  const { toast } = useToast();
  const {
    settings, stats, errorMsg, polishErrorMsg,
    settingsFeedback, searchQuery, setSearchQuery, statusFilter, setStatusFilter, tagFilter, setTagFilter,
    selectedIds, setSelectedIds, expandedId, setExpandedId, copied,
    retrying, hasMore, historyLoadState, deleteEntry, deleteSelected, clearHistory,
    retryEntry, copyText, loadHistory, m, uiLanguage,
    uploadingFile, transcribeFile, history, persistSettings, savingSettings,
  } = app;

  const [summaryModal, setSummaryModal] = useState<SummaryModalState | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<HistoryDeleteTarget | null>(null);
  const { retryableId, refresh: refreshRetryableRecording } = useRetryableRecording();
  const [uploadConfirm, setUploadConfirm] = useState<UploadConfirmState | null>(null);
  const [uploadStatus, setUploadStatus] = useState<{ type: "success" | "error"; message: string } | null>(null);
  const [showPolished, setShowPolished] = useState<Record<number, boolean>>({});
  const [openAudioId, setOpenAudioId] = useState<number | null>(null);
  const [selecting, setSelecting] = useState(() => selectedIds.size > 0);
  const [openOnNarrow, setOpenOnNarrow] = useState(false);
  const [entryTags, setEntryTags] = useState<Record<number, string[]>>({});
  const [allTags, setAllTags] = useState<string[]>([]);
  const [vocabularyDraft, setVocabularyDraft] = useState<string | null>(null);

  const fileInputRef = useRef<HTMLInputElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const readerRef = useRef<HTMLElement>(null);
  const backRef = useRef<HTMLButtonElement>(null);
  const tagLoadVersion = useRef(0);
  const labels = getHistoryLabels(uiLanguage);
  const activeEntry = historyLoadState === "error"
    ? undefined
    : history.find((entry) => entry.id === expandedId) ?? history[0];
  const activeId = activeEntry?.id;

  useEffect(() => {
    if (readerRef.current) readerRef.current.scrollTop = 0;
  }, [activeId]);

  useEffect(() => {
    setDeleteTarget((target) => target?.kind === "discard" && target.id !== retryableId ? null : target);
  }, [retryableId]);

  const handleUploadAudio = () => { fileInputRef.current?.click(); };

  const confirmDeletion = async (target: HistoryDeleteTarget) => {
    switch (target.kind) {
      case "entry": return deleteEntry(target.id);
      case "selected": return deleteSelected(target.ids);
      case "clear": return clearHistory();
      case "discard":
        await invoke<void>("discard_retryable_recording", { id: target.id });
        return refreshRetryableRecording();
    }
  };

  const handleFileSelected = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    e.target.value = "";
    setUploadConfirm({ fileName: file.name, file });
  };

  const handleUploadConfirm = async (polish: boolean) => {
    if (!uploadConfirm) return;
    const { fileName, file } = uploadConfirm;
    setUploadConfirm(null);
    setUploadStatus(null);
    try {
      const reader = new FileReader();
      const base64 = await new Promise<string>((resolve, reject) => {
        reader.onload = () => {
          const result = reader.result as string;
          const base64Data = result.split(",")[1] || result;
          resolve(base64Data);
        };
        reader.onerror = reject;
        reader.readAsDataURL(file);
      });
      await transcribeFile(base64, fileName, polish);
      setUploadStatus({ type: "success", message: `"${fileName}" ${polish ? m.uploadTranscribedWithPolish : m.uploadTranscribed}` });
    } catch (e) {
      console.error("Transcription failed:", e);
      setUploadStatus({ type: "error", message: `"${fileName}" ${m.uploadFailed}: ${String(e).slice(0, 100)}` });
    }
    setTimeout(() => setUploadStatus(null), 5000);
  };

  const loadTags = useCallback(async () => {
    const version = ++tagLoadVersion.current;
    try {
      const ids = history.map((entry) => entry.id);
      const [tagsMap, tags] = await Promise.all([
        ids.length ? invoke<Record<number, string[]>>("get_tags_batch", { ids }) : {},
        invoke<string[]>("get_all_tags"),
      ]);
      if (version !== tagLoadVersion.current) return;
      setEntryTags(tagsMap ?? {});
      setAllTags(tags ?? []);
    } catch (e) { console.error("Failed to load tags:", e); }
  }, [history]);

  useEffect(() => { loadTags(); }, [loadTags]);

  const handleAddTag = async (entryId: number, tag: string) => {
    if (!tag.trim()) return false;
    try {
      await invoke("add_tag", { entryId, tag: tag.trim() });
      await loadTags();
      if (tagFilter || searchQuery.trim()) await loadHistory();
      return true;
    } catch (e) {
      console.error("Failed to add tag:", e);
      return false;
    }
  };

  const handleRemoveTag = async (entryId: number, tag: string) => {
    try {
      await invoke("remove_tag", { entryId, tag });
      await loadTags();
      if (tagFilter || searchQuery.trim()) await loadHistory();
    } catch (e) { console.error("Failed to remove tag:", e); }
  };

  const handleBatchExport = async (fmt: string) => {
    const ids = Array.from(selectedIds);
    if (ids.length === 0) return;
    try {
      const content = await invoke<string>("export_entries_batch", { ids, format: fmt });
      const ext = fmt === "json" ? "json" : fmt === "csv" ? "csv" : fmt === "srt" ? "srt" : fmt === "md" || fmt === "markdown" ? "md" : "txt";
      const ts = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
      const filename = `whisp_export_${ts}.${ext}`;
      const path = await invoke<string>("save_export_to_file", { content, filename });
      await revealItemInDir(path);
    } catch (error) {
      toast({ variant: "error", message: String(error) });
    }
  };

  if (!settings) return null;

  const local = settings.transcription_use_local_model;
  const mimo = settings.model.trim().toLowerCase() === "mimo-v2.5-asr";
  const vocabularyTerm = (vocabularyDraft ?? "").trim().normalize("NFC");
  const existingTerm = settings.vocabulary.some((term) => term.trim().normalize("NFC").toLowerCase() === vocabularyTerm.toLowerCase());
  const saveVocabularyTerm = async () => {
    if (!vocabularyTerm || existingTerm || savingSettings) return;
    const saved = await persistSettings({ vocabulary: [...settings.vocabulary, vocabularyTerm], vocabulary_enabled: true }, m.vocabularyAdded);
    if (saved) setVocabularyDraft(null);
  };

  const filterActive = Boolean(searchQuery.trim() || tagFilter || statusFilter !== "all");
  const resetFilters = () => {
    setSearchQuery("");
    setStatusFilter("all");
    setTagFilter(null);
  };
  const focusActiveRow = () => {
    requestAnimationFrame(() => listRef.current?.querySelector<HTMLButtonElement>('.history-row[aria-pressed="true"]')?.focus());
  };
  const readEntry = (id: number) => {
    if (activeId !== id) setOpenAudioId(null);
    setExpandedId(id);
    setOpenOnNarrow(true);
    requestAnimationFrame(() => {
      if (backRef.current?.getClientRects().length) backRef.current.focus();
    });
  };

  const handleExport = async (entryId: number, fmt: string) => {
    try {
      const content = fmt === "json" || fmt === "txt"
        ? await invoke<string>("export_entries_batch", { ids: [entryId], format: fmt })
        : await invoke<string>("export_transcription", { entryId, format: fmt });
      const ext = fmt === "markdown" ? "md" : fmt;
      const ts = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
      const filename = `whisp_${ts}.${ext}`;
      const path = await invoke<string>("save_export_to_file", { content, filename });
      await revealItemInDir(path);
    } catch (error) {
      toast({ variant: "error", message: String(error) });
    }
  };

  const handleSummary = async (entryId: number, text: string) => {
    const pending = { entry: { id: entryId, text }, loading: true };
    setSummaryModal(pending);
    try {
      const result = await invoke<{ title: string; summary: string; todos: string[]; keywords: string[] }>("generate_summary", { entryId });
      setSummaryModal((current) => current === pending ? { ...pending, result, loading: false } : current);
    } catch (e: unknown) {
      const raw = String(e);
      const enhanced = raw.includes("404") || raw.includes("Not Found") || raw.includes("model")
        ? `${raw}\n\nHint: Your API provider may not support chat completions. The AI Summary feature requires a chat/completions endpoint (not just Whisper). Please verify your API settings include a compatible model.`
        : raw;
      setSummaryModal((current) => current === pending ? { ...pending, error: enhanced, loading: false } : current);
    }
  };

  return (
    <section className="history-workspace">
      <input
        ref={fileInputRef}
        type="file"
        accept={local ? ".wav" : mimo ? ".wav,.mp3" : ".wav,.mp3,.m4a,.ogg,.flac,.webm,.aac,.wma,.opus"}
        hidden
        onChange={handleFileSelected}
      />

      {(retryableId !== null || uploadStatus || errorMsg || polishErrorMsg || settingsFeedback) && (
        <div className="history-feedback">
          {retryableId !== null && (
            <div className="flex flex-wrap items-center gap-2">
              <p className="flex-1 basis-56" role="status">{m.temporaryRetryHint}</p>
              <div className="flex items-center gap-1">
                <Button type="button" size="sm" variant="secondary" className="gap-1.5"
                  disabled={retrying !== null} onClick={() => void retryEntry(retryableId).finally(refreshRetryableRecording)}>
                  {retrying === retryableId && <Loader2 size={14} className="animate-spin" aria-hidden="true" />}
                  {m.retry}
                </Button>
                <Button type="button" size="sm" variant="ghost" disabled={retrying === retryableId}
                  onClick={() => setDeleteTarget({ kind: "discard", id: retryableId })}>
                  {m.discardRecording}
                </Button>
              </div>
            </div>
          )}
          {uploadStatus && (
            <p data-tone={uploadStatus.type} role={uploadStatus.type === "error" ? "alert" : "status"}>
              {uploadStatus.type === "success"
                ? <Check size={14} aria-hidden="true" />
                : <AlertCircle size={14} aria-hidden="true" />}
              {uploadStatus.message}
            </p>
          )}
          {errorMsg && <p data-tone="error" role="alert"><AlertCircle size={14} aria-hidden="true" />{errorMsg}</p>}
          {polishErrorMsg && <p data-tone="warning" role="alert"><AlertCircle size={14} aria-hidden="true" />{polishErrorMsg}</p>}
          {settingsFeedback && (
            <p data-tone={settingsFeedback.tone} role={settingsFeedback.tone === "error" ? "alert" : "status"}>
              {settingsFeedback.tone === "success" ? <Check size={14} aria-hidden="true" /> : <AlertCircle size={14} aria-hidden="true" />}
              {settingsFeedback.message}
            </p>
          )}
        </div>
      )}

      <div className="history-layout" data-detail={openOnNarrow && !!activeEntry}>
        <aside className="history-index" aria-labelledby="history-index-title">
          <header className="history-index-header">
            <HistoryToolbar
              selectedIds={selectedIds}
              hasRecords={stats.total > 0 || history.length > 0}
              m={m}
              uiLanguage={uiLanguage}
              selecting={selecting}
              toggleSelecting={() => {
                if (selecting) setSelectedIds(new Set());
                setSelecting(!selecting);
              }}
              handleUploadAudio={handleUploadAudio}
              uploadingFile={uploadingFile}
              handleBatchExport={handleBatchExport}
              onClear={() => setDeleteTarget({ kind: "clear" })}
            />
            <div className="history-search">
              <Search size={15} aria-hidden="true" />
              <Input
                ref={searchRef}
                type="search"
                aria-label={m.searchPlaceholder}
                value={searchQuery}
                onChange={(event) => {
                  setOpenAudioId(null);
                  setSearchQuery(event.target.value);
                }}
                placeholder={labels.search}
              />
            </div>
            <div className="history-filters">
              {(["all", "success", "failed"] as const).map((status) => (
                <button key={status} type="button" aria-pressed={statusFilter === status}
                  onClick={() => { setOpenAudioId(null); setStatusFilter(status); }}>
                  {status === "all" ? m.filterAll : status === "success" ? m.filterSuccess : m.filterFailed}
                </button>
              ))}
              {(allTags.length > 0 || tagFilter) && (
                <label className="history-tag-filter">
                  <Tag size={13} aria-hidden="true" />
                  <select className="history-tag-select" aria-label={labels.tags} value={tagFilter ?? ""}
                    onChange={(event) => { setOpenAudioId(null); setTagFilter(event.target.value || null); }}>
                    <option value="">{labels.allTags}</option>
                    {tagFilter && !allTags.includes(tagFilter) && <option value={tagFilter}>{tagFilter}</option>}
                    {allTags.map((tag) => <option key={tag} value={tag}>{tag}</option>)}
                  </select>
                </label>
              )}
            </div>
            {selectedIds.size > 0 && (
              <Button type="button" variant="secondary" size="sm"
                onClick={() => setDeleteTarget({ kind: "selected", ids: Array.from(selectedIds) })}>
                {m.deleteSelected} ({selectedIds.size})
              </Button>
            )}
          </header>

          <div className="history-index-list" ref={listRef}
            aria-busy={historyLoadState === "loading" || historyLoadState === "loadingMore"}
            onKeyDown={(event) => {
              if (!(event.target instanceof HTMLButtonElement) || !event.target.matches(".history-row")) return;
              if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
              const rows = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>(".history-row"));
              const next = rows[rows.indexOf(event.target) + (event.key === "ArrowDown" ? 1 : -1)];
              event.preventDefault();
              if (next) {
                setOpenAudioId(null);
                setExpandedId(Number(next.dataset.entryId));
                next.focus();
              }
            }}>
            {historyLoadState === "loading" ? (
              <p className="history-list-message" role="status">{m.loading}</p>
            ) : historyLoadState === "error" ? (
              <div className="history-list-message">
                <p role="alert">{labels.loadError}</p>
                <Button type="button" variant="secondary" size="sm" onClick={() => void loadHistory()}>{m.retry}</Button>
              </div>
            ) : history.length === 0 ? (
              <div className="history-list-message">
                <p role="status">{filterActive ? m.noResults : m.noHistory}</p>
                {filterActive && (
                  <Button type="button" variant="secondary" size="sm"
                    onClick={() => { resetFilters(); searchRef.current?.focus(); }}>{labels.resetFilters}</Button>
                )}
              </div>
            ) : (
              <>
                {groupByTime(history, m, uiLanguage).map((group) => (
                  <section key={group.key} className="history-day">
                    <h2>{group.label}{group.shortDate && <span>{group.shortDate}</span>}</h2>
                    <ul>
                      {group.entries.map((entry) => {
                        const date = new Date(entry.timestamp * 1000);
                        const failed = entry.status === "failed";
                        const heading = failed ? m.transcriptionFailed : entryHeading(entry, labels.untitled);
                        const excerpt = failed ? entry.error_message || entry.text : entry.polished_text || entry.text;
                        return (
                          <li key={entry.id} className="history-index-entry">
                            {selecting && (
                              <input
                                type="checkbox"
                                aria-label={labels.select + " " + heading}
                                checked={selectedIds.has(entry.id)}
                                onChange={(event) => {
                                  const checked = event.target.checked;
                                  setSelectedIds((previous) => {
                                    const ids = new Set(previous);
                                    if (checked) ids.add(entry.id);
                                    else ids.delete(entry.id);
                                    return ids;
                                  });
                                }}
                              />
                            )}
                            <button type="button" className="history-row" data-entry-id={entry.id}
                              aria-pressed={activeId === entry.id} onClick={() => readEntry(entry.id)}>
                              <span className="history-row-line">
                                <span className="history-row-title">{heading}</span>
                                <time dateTime={date.toISOString()}>{date.toLocaleTimeString(uiLanguage, { hour: "2-digit", minute: "2-digit" })}</time>
                              </span>
                              {excerpt !== heading && <span className="history-row-excerpt" data-failed={failed}>{excerpt}</span>}
                            </button>
                          </li>
                        );
                      })}
                    </ul>
                  </section>
                ))}
                {hasMore && (
                  <Button type="button" variant="secondary" size="sm" className="history-load-more"
                    disabled={historyLoadState === "loadingMore"} onClick={() => void loadHistory(false)}>
                    {historyLoadState === "loadingMore" ? m.loading : m.loadMore}
                  </Button>
                )}
              </>
            )}
          </div>
        </aside>

        {activeEntry && (
          <article ref={readerRef} className="history-reader" aria-labelledby="history-reader-title">
            <Button ref={backRef} type="button" variant="ghost" size="sm" className="history-reader-back gap-1.5"
              onClick={() => { setOpenOnNarrow(false); setOpenAudioId(null); focusActiveRow(); }}>
              <ArrowLeft size={15} aria-hidden="true" />{labels.back}
            </Button>
            <HistoryReader
              key={activeEntry.id}
              entry={activeEntry}
              title={activeEntry.status === "failed" ? m.transcriptionFailed : entryHeading(activeEntry, labels.untitled)}
              copied={copied}
              showPolished={showPolished[activeEntry.id] !== false}
              setShowPolished={(show) => setShowPolished((prev) => ({ ...prev, [activeEntry.id]: show }))}
              tags={entryTags[activeEntry.id] ?? []}
              handleAddTag={handleAddTag}
              handleRemoveTag={handleRemoveTag}
              handleExport={handleExport}
              handleSummary={handleSummary}
              retrying={retrying}
              retryEntry={retryEntry}
              onDelete={() => setDeleteTarget({ kind: "entry", id: activeEntry.id })}
              temporaryAudio={activeEntry.id === retryableId}
              copyText={copyText}
              audioOpen={openAudioId === activeEntry.id}
              setAudioOpen={(open) => setOpenAudioId(open ? activeEntry.id : null)}
              m={m}
              uiLanguage={uiLanguage}
              onAddVocabulary={(text) => setVocabularyDraft(text.length <= 80 && !/[\r\n]/.test(text) ? text : "")}
            />
          </article>
        )}
      </div>

      <HistorySummaryModal summaryModal={summaryModal} setSummaryModal={setSummaryModal} m={m} />

      <Dialog open={vocabularyDraft !== null} onOpenChange={(open) => { if (!open && !savingSettings) setVocabularyDraft(null); }}>
        <DialogContent>
          <DialogHeader><DialogTitle>{m.addToVocabulary}</DialogTitle></DialogHeader>
          <form onSubmit={(event) => { event.preventDefault(); void saveVocabularyTerm(); }}>
            <label className="block space-y-1.5 text-sm">
              <span>{m.vocabularyTerm}</span>
              <Input autoFocus value={vocabularyDraft ?? ""} maxLength={80} onChange={(event) => setVocabularyDraft(event.target.value)} />
            </label>
            {existingTerm && <p role="status" className="mt-2 text-xs text-[hsl(var(--steel))]">{m.vocabularyAlreadyAdded}</p>}
            <DialogFooter>
              <Button type="button" variant="ghost" disabled={savingSettings} onClick={() => setVocabularyDraft(null)}>{m.cancel}</Button>
              <Button type="submit" variant="primary" disabled={savingSettings || !vocabularyTerm || existingTerm}>{savingSettings ? m.saving : m.save}</Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {deleteTarget && (
        <HistoryDeleteDialog target={deleteTarget} m={m}
          onConfirm={() => confirmDeletion(deleteTarget)} onClose={() => setDeleteTarget(null)} />
      )}

      <HistoryUploadDialog
        uploadConfirm={uploadConfirm}
        setUploadConfirm={setUploadConfirm}
        handleUploadConfirm={handleUploadConfirm}
        local={local}
        m={m}
      />
    </section>
  );
}
