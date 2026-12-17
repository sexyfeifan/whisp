import { useEffect, useId, useRef, useState } from "react";
import {
  AlertCircle, BookPlus, Check, Copy, Download, FileText,
  Headphones, Loader2, RefreshCw, Sparkles, Tag, Trash2, X,
} from "lucide-react";
import { AudioPlayer } from "../AudioPlayer";
import { Button } from "../ui/button";
import { Input } from "../ui/input";
import { displaySpeechLanguage, formatDuration } from "../../lib/utils";
import type { UiLanguage } from "../../lib/constants";
import type { HistoryEntry } from "../../types";
import { HistoryActions } from "./HistoryActions";
import { getHistoryLabels } from "./labels";

interface HistoryReaderProps {
  entry: HistoryEntry;
  title: string;
  copied: number | null;
  showPolished: boolean;
  setShowPolished: (show: boolean) => void;
  tags: string[];
  handleAddTag: (entryId: number, tag: string) => Promise<boolean>;
  handleRemoveTag: (entryId: number, tag: string) => Promise<void>;
  handleExport: (entryId: number, format: string) => Promise<void>;
  handleSummary: (entryId: number, text: string) => Promise<void>;
  retrying: number | null;
  retryEntry: (id: number) => Promise<void>;
  onDelete: () => void;
  temporaryAudio: boolean;
  copyText: (text: string, id: number) => Promise<void>;
  audioOpen: boolean;
  setAudioOpen: (open: boolean) => void;
  m: Record<string, string>;
  uiLanguage: UiLanguage;
  onAddVocabulary: (selectedText: string) => void;
}

function playbackBoundary(text: string, progress: number): number {
  const index = Math.min(text.length, Math.floor(text.length * progress));
  if (index <= 0 || index === text.length) return index;
  const start = Math.max(0, index - 8);
  const end = Math.min(text.length, index + 8);
  let boundary = index;
  let distance = Infinity;
  for (let offset = start; offset < end; offset++) {
    if (!/[\s，。,.、！？；：!?]/u.test(text[offset])) continue;
    const candidateDistance = Math.abs(index - offset);
    if (candidateDistance < distance) {
      boundary = offset + 1;
      distance = candidateDistance;
    }
  }
  return boundary;
}

export function HistoryReader({
  entry, title, copied, showPolished, setShowPolished, tags,
  handleAddTag, handleRemoveTag, handleExport, handleSummary,
  retrying, retryEntry, onDelete, temporaryAudio, copyText, audioOpen, setAudioOpen, m, uiLanguage, onAddVocabulary,
}: HistoryReaderProps) {
  const labels = getHistoryLabels(uiLanguage);
  const failed = entry.status === "failed";
  const hasPolished = Boolean(entry.polished_text);
  const showEdited = showPolished && hasPolished;
  const activeText = (showEdited ? entry.polished_text : entry.text) ?? entry.text;
  const errorText = entry.error_message ?? entry.text;
  const duration = formatDuration(entry.duration_ms);
  const date = new Date(entry.timestamp * 1000);
  const [showExports, setShowExports] = useState(false);
  const [editingTag, setEditingTag] = useState(false);
  const [tagInput, setTagInput] = useState("");
  const [progress, setProgress] = useState(0);
  const textRef = useRef<HTMLDivElement>(null);
  const audioRegionId = useId();
  const highlightedUntil = audioOpen && progress > 0 ? playbackBoundary(activeText, progress) : 0;

  useEffect(() => {
    if (!audioOpen) setProgress(0);
  }, [audioOpen]);

  function addVocabulary() {
    const selection = window.getSelection();
    const selectedText = selection && textRef.current?.contains(selection.anchorNode) && textRef.current.contains(selection.focusNode)
      ? selection.toString().trim()
      : "";
    onAddVocabulary(selectedText);
  }

  return (
    <>
      <header className="history-reader-header">
        <h2 id="history-reader-title">{title}</h2>
        <p className="history-reader-meta">
          <time dateTime={date.toISOString()}>
            {date.toLocaleDateString(uiLanguage, { month: "short", day: "numeric" })}{" · "}
            {date.toLocaleTimeString(uiLanguage, { hour: "2-digit", minute: "2-digit" })}
          </time>
          {duration && <span>{duration}</span>}
        </p>
      </header>

      <div className="history-reader-actions">
        {!failed && hasPolished && (
          <div className="history-drafts" role="group" aria-label={labels.details}>
            <button type="button" aria-pressed={!showEdited} onClick={() => setShowPolished(false)}>{m.originalText}</button>
            <button type="button" aria-pressed={showEdited} onClick={() => setShowPolished(true)}>{labels.polished}</button>
          </div>
        )}
        <div className="history-entry-actions">
          {failed && entry.audio_path && (
            <Button type="button" variant="secondary" size="sm" className="gap-1.5" disabled={retrying !== null}
              onClick={() => void retryEntry(entry.id)}>
              {retrying === entry.id ? <Loader2 size={14} className="animate-spin" aria-hidden="true" /> : <RefreshCw size={14} aria-hidden="true" />}
              {m.retry}
            </Button>
          )}
          {entry.audio_path && (
            <Button type="button" variant="secondary" size="sm" className="gap-1.5" aria-expanded={audioOpen}
              aria-controls={audioOpen ? audioRegionId : undefined} onClick={() => setAudioOpen(!audioOpen)}>
              <Headphones size={15} aria-hidden="true" /> {labels.listen}
            </Button>
          )}
          <Button type="button" variant={failed ? "secondary" : "primary"} size="sm"
            className="history-copy gap-1.5" onClick={() => void copyText(failed ? errorText : activeText, entry.id)}>
            {copied === entry.id ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
            <span aria-live="polite">{copied === entry.id ? m.copied : failed ? m.copyError : m.copy}</span>
          </Button>
          <HistoryActions label={labels.more}>
            {(close) => (
              <>
                {!failed && (
                  <>
                    <button type="button" className="history-action" onClick={() => { close(); void handleSummary(entry.id, activeText); }}>
                      <Sparkles size={14} aria-hidden="true" /> {m.aiSummary}
                    </button>
                    <button type="button" className="history-action" aria-expanded={showExports} onClick={() => setShowExports(!showExports)}>
                      <Download size={14} aria-hidden="true" /> {m.exportFormat}
                    </button>
                    {showExports && (
                      <div className="history-action-group">
                        {(["srt", "markdown", "csv", "json", "txt"] as const).map((format) => (
                          <button key={format} type="button" className="history-action" onClick={() => { setShowExports(false); close(); void handleExport(entry.id, format); }}>
                            <FileText size={14} aria-hidden="true" /> {format === "markdown" ? "Markdown" : format.toUpperCase()}
                          </button>
                        ))}
                      </div>
                    )}
                    <button type="button" className="history-action" onPointerDown={(event) => event.preventDefault()} onClick={() => { addVocabulary(); close(); }}>
                      <BookPlus size={14} aria-hidden="true" /> {m.addToVocabulary}
                    </button>
                  </>
                )}
                <button type="button" className="history-action" onClick={() => { close(); setEditingTag(true); setTagInput(""); }}>
                  <Tag size={14} aria-hidden="true" /> {labels.addTag}
                </button>
                {!failed && entry.audio_path && (
                  <button type="button" className="history-action" disabled={retrying !== null} onClick={() => { close(); void retryEntry(entry.id); }}>
                    {retrying === entry.id ? <Loader2 size={14} className="animate-spin" aria-hidden="true" /> : <RefreshCw size={14} aria-hidden="true" />} {m.retry}
                  </button>
                )}
                <button type="button" className="history-action history-action-danger" onClick={() => { close(); onDelete(); }}>
                  <Trash2 size={14} aria-hidden="true" /> {m.delete}
                </button>
              </>
            )}
          </HistoryActions>
        </div>
      </div>

      {entry.audio_path && audioOpen && (
        <div id={audioRegionId} className="history-replay">
          <AudioPlayer audioPath={entry.audio_path} durationMs={entry.duration_ms}
            autoPlay playLabel={labels.play} pauseLabel={labels.pause}
            onTimeUpdate={(currentTime, total) => setProgress(total > 0 ? Math.min(1, currentTime / total) : 0)}
          />
        </div>
      )}

      {failed ? (
        <div className="history-error">
          <AlertCircle size={15} aria-hidden="true" />
          <p>{errorText || m.transcriptionFailed}</p>
        </div>
      ) : (
        <div ref={textRef} className="history-transcript" dir="auto">
          {highlightedUntil > 0 ? (
            <><mark>{activeText.slice(0, highlightedUntil)}</mark>{activeText.slice(highlightedUntil)}</>
          ) : activeText}
        </div>
      )}

      {(tags.length > 0 || editingTag) && (
        <div className="history-reader-tags">
          {tags.map((tag) => (
            <span key={tag} className="history-reader-tag">
              {tag}
              <button type="button" aria-label={m.delete + " " + tag} onClick={() => void handleRemoveTag(entry.id, tag)}>
                <X size={12} aria-hidden="true" />
              </button>
            </span>
          ))}
          {editingTag && (
            <form onSubmit={async (event) => {
              event.preventDefault();
              if (tagInput.trim() && await handleAddTag(entry.id, tagInput)) setEditingTag(false);
            }}>
              <Input autoFocus type="text" value={tagInput} aria-label={labels.addTag} placeholder={labels.tags}
                className="h-8" onChange={(event) => setTagInput(event.target.value)}
                onBlur={() => { if (!tagInput.trim()) setEditingTag(false); }}
                onKeyDown={(event) => { if (event.key === "Escape") setEditingTag(false); }}
              />
            </form>
          )}
        </div>
      )}

      <section className="history-reader-details" aria-labelledby="history-reader-details-title">
        <h3 id="history-reader-details-title">{labels.details}</h3>
        <dl>
          <div><dt>{m.model}</dt><dd>{entry.model || "—"}</dd></div>
          <div><dt>{m.providerLabel}</dt><dd>{entry.provider || "—"}</dd></div>
          <div><dt>{m.language}</dt><dd>{displaySpeechLanguage(entry.language, uiLanguage)}</dd></div>
          <div><dt>{labels.audio}</dt><dd>{entry.audio_path ? m.audioSavedLabel : temporaryAudio ? m.temporaryAudio : m.noAudio}</dd></div>
          {!!entry.estimated_cost && entry.estimated_cost > 0 && (
            <div>
              <dt>{labels.estimatedCost}</dt>
              <dd>
                {new Intl.NumberFormat(uiLanguage, {
                  style: "currency", currency: "USD", currencyDisplay: "code", maximumFractionDigits: 4,
                }).format(entry.estimated_cost)}
              </dd>
            </div>
          )}
          {!!entry.polish_tokens && entry.polish_tokens > 0 && (
            <div><dt>{labels.polishTokens}</dt><dd>{entry.polish_tokens.toLocaleString(uiLanguage)}</dd></div>
          )}
        </dl>
      </section>
    </>
  );
}
