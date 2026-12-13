import { useCallback, useEffect, useRef, useState } from "react";
import type { KeyboardEvent, MouseEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { keyEventToShortcut, translateShortcut } from "../lib/utils";

const modifierKeys = ["Control", "Shift", "Alt", "Meta", "AltGraph", "OS"];
type PressedShortcut = Pick<KeyboardEvent, "code" | "metaKey" | "ctrlKey" | "shiftKey" | "altKey"> & { value: string };

export function ShortcutInput({
  shortcut, onChange, invalidModifierText, unsupportedKeyText, promptText, savingText, resetText,
}: {
  shortcut: string;
  onChange: (shortcut: string) => Promise<void>;
  invalidModifierText: string;
  unsupportedKeyText: string;
  promptText: string;
  savingText: string;
  resetText?: string;
}) {
  const [phase, setPhase] = useState<"idle" | "preparing" | "capturing" | "saving">("idle");
  const [error, setError] = useState<string | null>(null);
  const resolveCapture = useRef<((value: string | null) => void) | null>(null);
  const pressedShortcut = useRef<PressedShortcut | null>(null);

  const finishCapture = useCallback((value: string | null = null) => {
    const resolve = resolveCapture.current;
    resolveCapture.current = null;
    pressedShortcut.current = null;
    resolve?.(value);
  }, []);

  useEffect(() => {
    const cancelCapture = () => finishCapture();
    window.addEventListener("blur", cancelCapture);
    return () => {
      window.removeEventListener("blur", cancelCapture);
      cancelCapture();
    };
  }, [finishCapture]);

  const applyShortcut = async (value: string) => {
    setPhase("saving");
    setError(null);
    try {
      await onChange(value);
    } catch (error) {
      setError(String(error));
    }
  };

  const handleClick = async (event: MouseEvent<HTMLButtonElement>) => {
    if (phase !== "idle") return;
    event.currentTarget.focus();
    setPhase("preparing");
    setError(null);

    const captured = new Promise<string | null>((resolve) => { resolveCapture.current = resolve; });
    try {
      await invoke("pause_shortcut");
      if (resolveCapture.current) setPhase("capturing");
      const value = await captured;
      if (value !== null) await applyShortcut(value);
    } catch (error) {
      setError(String(error));
    } finally {
      finishCapture();
      try {
        await invoke("resume_shortcut");
      } catch (error) {
        setError((current) => current ?? String(error));
      }
      setPhase("idle");
    }
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (phase !== "capturing" && phase !== "preparing") return;
    const hasModifier = event.metaKey || event.ctrlKey || event.altKey;
    if (event.key === "Tab" && !hasModifier) return;

    event.preventDefault();
    event.stopPropagation();
    if (event.key === "Escape" && !hasModifier) {
      setError(null);
      finishCapture();
      return;
    }
    if (phase === "preparing" || !resolveCapture.current || pressedShortcut.current ||
        event.repeat || event.nativeEvent.isComposing || modifierKeys.includes(event.key)) return;
    if (!hasModifier) {
      setError(invalidModifierText);
      return;
    }
    const value = keyEventToShortcut(event);
    if (!value) {
      setError(unsupportedKeyText);
      return;
    }
    const { code, metaKey, ctrlKey, shiftKey, altKey } = event;
    pressedShortcut.current = { value, code, metaKey, ctrlKey, shiftKey, altKey };
    setError(null);
  };

  const handleKeyUp = (event: KeyboardEvent<HTMLButtonElement>) => {
    const pressed = pressedShortcut.current;
    if (!pressed) return;

    // WebKit can skip the main key's keyup while Command is held.
    const releasedModifier = (pressed.metaKey && !event.metaKey) || (pressed.ctrlKey && !event.ctrlKey) ||
      (pressed.shiftKey && !event.shiftKey) || (pressed.altKey && !event.altKey);
    if (event.code !== pressed.code && !releasedModifier) return;

    event.preventDefault();
    event.stopPropagation();
    finishCapture(pressed.value);
  };

  const handleReset = async () => {
    await applyShortcut("");
    setPhase("idle");
  };

  const capturing = phase === "preparing" || phase === "capturing";
  const label = phase === "capturing" ? promptText : phase === "saving" ? savingText : translateShortcut(shortcut);

  return (
    <div>
      <button
        type="button"
        aria-busy={phase === "preparing" || phase === "saving"}
        className="w-full px-3 py-2 rounded-lg text-sm text-center cursor-pointer"
        style={{
          background: "hsl(var(--canvas))",
          border: capturing ? "1px solid hsl(var(--primary))" : error ? "1px solid hsl(var(--destructive))" : "1px solid hsl(var(--hairline))",
          color: capturing ? "hsl(var(--primary))" : "hsl(var(--ink))",
        }}
        onClick={handleClick}
        onBlur={() => finishCapture()}
        onKeyDown={handleKeyDown}
        onKeyUp={handleKeyUp}
      >
        {label}
      </button>
      {resetText && shortcut && (
        <button type="button" onClick={handleReset} disabled={phase !== "idle"} className="text-xs mt-1" style={{ color: "hsl(var(--primary))" }}>
          {resetText}
        </button>
      )}
      {error && (
        <p role="alert" className="text-xs mt-1" style={{ color: "hsl(var(--destructive))" }}>{error}</p>
      )}
    </div>
  );
}
