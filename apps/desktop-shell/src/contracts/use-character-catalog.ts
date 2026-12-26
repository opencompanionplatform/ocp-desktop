import { useCallback, useEffect, useRef, useState } from "react";
import type { CatalogCharacterVersion } from "./character-updates";

export type CatalogStatus = "idle" | "checking" | "ready" | "unavailable";
export function useCharacterCatalog(enabled: boolean) {
  const [items, setItems] = useState<readonly CatalogCharacterVersion[]>([]);
  const [status, setStatus] = useState<CatalogStatus>("idle");
  const generation = useRef(0);
  const busy = useRef(false);
  const refresh = useCallback(async () => {
    if (!enabled || busy.current || typeof window.ocpShell.getCharacterCatalog !== "function") return;
    const request = ++generation.current;
    busy.current = true;
    setStatus("checking");
    try {
      const next = await window.ocpShell.getCharacterCatalog();
      if (generation.current === request) { setItems(next); setStatus("ready"); }
    } catch {
      if (generation.current === request) { setItems([]); setStatus("unavailable"); }
    } finally { if (generation.current === request) busy.current = false; }
  }, [enabled]);
  useEffect(() => {
    if (!enabled) { setItems([]); setStatus("idle"); return; }
    void refresh();
    const timer = window.setInterval(() => void refresh(), 5 * 60_000);
    return () => { window.clearInterval(timer); generation.current++; busy.current = false; };
  }, [enabled, refresh]);
  return { items, status, refresh };
}
