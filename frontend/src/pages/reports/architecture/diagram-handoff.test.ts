import { afterEach, expect, it, vi } from "vitest";
import { api } from "@/api/client";
import { openSnapshotInDiagrams } from "./diagram-handoff";
import type { SnapshotReference } from "./diagram-export";

vi.mock("@/api/client", () => ({ api: vi.fn() }));
afterEach(() => { vi.clearAllMocks(); vi.restoreAllMocks(); });

const reference: SnapshotReference = { project: "project", scan: "scan", digest: "d".repeat(64),
  scope: { level: "C1" }, inputs: [] };

it("transfers the ready view only after checking the exact snapshot and recipient nonce", async () => {
  const popup = vi.spyOn(window, "open").mockReturnValue(window);
  const post = vi.spyOn(window, "postMessage").mockImplementation(() => {});
  const get = vi.mocked(api).mockResolvedValue({ receipt: { scan_id: reference.scan, content_sha256: reference.digest } });
  const pending = openSnapshotInDiagrams(`${window.location.origin}/diagrams/`, reference, "C1", "<mxfile/>", new AbortController().signal);
  const target = new URL(String(popup.mock.calls[0][0]));
  expect(target.pathname).toBe("/diagrams/managed");
  expect(target.search).not.toContain("mxfile");
  window.dispatchEvent(new MessageEvent("message", { source: window, origin: window.location.origin,
    data: { type: "pdlc-diagrams-ready", transfer: "wrong" } }));
  expect(get).not.toHaveBeenCalled();
  window.dispatchEvent(new MessageEvent("message", { source: window, origin: window.location.origin,
    data: { type: "pdlc-diagrams-ready", transfer: target.searchParams.get("transfer") } }));
  await pending;
  expect(get).toHaveBeenCalledWith(`/projects/${reference.project}/reports/architecture?scan_id=${reference.scan}`, expect.anything());
  expect(post).toHaveBeenCalledWith(expect.objectContaining({ type: "pdlc-diagrams-snapshot", reference, document: "<mxfile/>" }), window.location.origin);
});

it("refuses an unavailable or different snapshot without sending its graph", async () => {
  const popup = vi.spyOn(window, "open").mockReturnValue(window);
  const post = vi.spyOn(window, "postMessage").mockImplementation(() => {});
  vi.mocked(api).mockResolvedValueOnce({ receipt: { scan_id: reference.scan, content_sha256: "x" } });
  const pending = openSnapshotInDiagrams(`${window.location.origin}/diagrams/`, reference, "C1", "<mxfile/>", new AbortController().signal);
  const target = new URL(String(popup.mock.calls[0][0]));
  window.dispatchEvent(new MessageEvent("message", { source: window, origin: window.location.origin,
    data: { type: "pdlc-diagrams-ready", transfer: target.searchParams.get("transfer") } }));
  await expect(pending).rejects.toThrow("snapshot is no longer available");
  expect(post).toHaveBeenCalledWith(expect.objectContaining({ type: "pdlc-diagrams-unavailable" }), window.location.origin);
  expect(post.mock.calls.some(([message]) => message.type === "pdlc-diagrams-snapshot")).toBe(false);
});
