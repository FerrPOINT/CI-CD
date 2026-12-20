import { api } from "@/api/client";
import type { components } from "@/api/schema";
import type { SnapshotReference } from "./diagram-export";

/** A transient handoff to the PDLC editor. Both applications check the snapshot's access. */
export function openSnapshotInDiagrams(base: string, reference: SnapshotReference, title: string,
  document: string, signal: AbortSignal): Promise<void> {
  const destination = new URL(base, window.location.origin);
  if (destination.origin !== window.location.origin) {
    return Promise.reject(new Error("The Diagrams service must share the PDLC origin"));
  }
  const nonce = crypto.randomUUID();
  destination.pathname = `${destination.pathname.replace(/\/+$/, "")}/managed`;
  destination.search = new URLSearchParams({ mode: "snapshot", project: reference.project, scan: reference.scan,
    digest: reference.digest, transfer: nonce }).toString();
  destination.hash = "";
  return new Promise((resolve, reject) => {
    const opened = window.open(destination.href, "_blank");
    if (!opened) { reject(new Error("The Diagrams tab could not be opened")); return; }
    const target: Window = opened;
    let delivering = false;
    let finished = false;
    const timeout = window.setTimeout(() => finish(new Error("The Diagrams handoff expired")), 120_000);
    const abort = () => finish(new Error("The selected view changed"));
    const finish = (error?: Error) => {
      if (finished) return;
      finished = true;
      window.clearTimeout(timeout);
      window.removeEventListener("message", ready);
      signal.removeEventListener("abort", abort);
      if (error) reject(error); else resolve();
    };
    async function ready(event: MessageEvent) {
      if (delivering || event.source !== target || event.origin !== destination.origin ||
        event.data?.type !== "pdlc-diagrams-ready" || event.data?.transfer !== nonce) return;
      delivering = true;
      try {
        // A selected graph can be cached in the UI. Recheck the exact snapshot before sending it.
        const current = await api<components["schemas"]["Snapshot"] | null>(
          `/projects/${reference.project}/reports/architecture?${new URLSearchParams({ scan_id: reference.scan })}`, { signal });
        if (finished || signal.aborted || current?.receipt.scan_id !== reference.scan || current.receipt.content_sha256 !== reference.digest) {
          throw new Error("The selected snapshot is no longer available");
        }
        target.postMessage({ type: "pdlc-diagrams-snapshot", transfer: nonce, reference, title, document }, destination.origin);
        finish();
      } catch (error) {
        if (!finished) target.postMessage({ type: "pdlc-diagrams-unavailable", transfer: nonce }, destination.origin);
        finish(error instanceof Error ? error : new Error("Snapshot unavailable"));
      }
    }
    window.addEventListener("message", ready);
    signal.addEventListener("abort", abort, { once: true });
    if (signal.aborted) abort();
  });
}
