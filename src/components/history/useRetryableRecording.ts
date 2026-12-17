import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export function useRetryableRecording() {
  const [retryableId, setRetryableId] = useState<number | null>(null);
  const latest = useRef<Promise<number | null> | null>(null);
  const refresh = useCallback(async () => {
    const request = invoke<number | null>("get_retryable_recording");
    latest.current = request;
    try {
      const current = await request;
      if (request === latest.current) setRetryableId(current);
    } catch (error) {
      if (request === latest.current) setRetryableId(null);
      console.error("Failed to check recording availability:", error);
    }
  }, []);

  useEffect(() => {
    let active = true;
    // Subscribe before querying so we cannot miss a change during startup.
    const unlisten = listen("retryable-recording-changed", refresh).catch(console.error);
    void unlisten.then(() => { if (active) void refresh(); });
    window.addEventListener("focus", refresh);
    return () => {
      active = false;
      latest.current = null;
      window.removeEventListener("focus", refresh);
      void unlisten.then((dispose) => dispose?.());
    };
  }, [refresh]);

  return { retryableId, refresh };
}
