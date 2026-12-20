import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "@/api/client";
import type { components } from "@/api/schema";
import i18n from "@/shared/i18n/config";
import { contextDiagram, snapshotSystems } from "./diagram-model";
import { SnapshotExplorer } from "./snapshot";
import { exportDrawio } from "./diagram-export";

vi.mock("@/api/client", async original => ({ ...await original<object>(), api: vi.fn() }));
afterEach(() => { vi.unstubAllGlobals(); });

const tracker = "11111111-1111-4111-8111-111111111111";
const wiki = "22222222-2222-4222-8222-222222222222";
const scan = "33333333-3333-4333-8333-333333333333";
const project = "44444444-4444-4444-8444-444444444444";
const trackerCommit = "a".repeat(40);
const wikiCommit = "b".repeat(40);
const path = "backend/infra/src/wiki.rs";
const evidence = (path: string, line: number) => ({ status: "located", source: { path, line, object: "c".repeat(40) } });
const apiNode = { id: "api", name: "API", kind: "container", description: "Task operations",
  technology: "Rust", source_roots: [{ path: "backend", status: "located" }], evidence: evidence("docs/ARCHITECTURE.md", 12) };

function overview(verifyCaller = true): components["schemas"]["Snapshot"] {
  return {
    receipt: { scan_id: scan, content_sha256: "d".repeat(64), published_at: "2026-12-16T00:00:00Z" },
    inputs: [{ repository_id: tracker, commit: trackerCommit }, { repository_id: wiki, commit: wikiCommit }],
    c4_inputs: [{ repository_id: tracker, declaration: {
      status: "declared", source: { path: "docs/architecture/c4.json" },
      system: { id: "pdlc/tracker", name: "Tracker", description: "Tracks tasks" },
      nodes: [apiNode, { id: "wiki", system: "pdlc/wiki", name: "External Wiki", kind: "external_system",
        description: "Documents", evidence: evidence("docs/ARCHITECTURE.md", 16) }],
      relationships: [{ id: "read-history", from: "api", to: "wiki", description: "Reads Wiki history", protocol: "HTTP/JSON",
        contract: "wiki.history.v2", evidence: verifyCaller ? evidence(path, 59) : { status: "unverified", path } }],
      interfaces: [],
    } }, { repository_id: wiki, declaration: {
      status: "declared", source: { path: "docs/architecture/c4.json" },
      system: { id: "pdlc/wiki", name: "Wiki", description: "Stores documents" },
      nodes: [{ ...apiNode, name: "Wiki API" }], relationships: [],
      interfaces: [{ container: "api", contract: "wiki.history.v2", protocol: "HTTP/JSON",
        evidence: evidence("backend/api/src/namespace.rs", 125) }],
    } }],
  };
}

it("keeps cross-repository links unverified without a located caller", () => {
  const { systems } = snapshotSystems(overview(false));
  const diagram = contextDiagram(systems);
  expect(diagram.edges).toEqual([expect.objectContaining({ status: "unverified", evidence: [], gap: path })]);
});

it.each([true, false])("exports the same cross-repository graph with evidence=%s", verified => {
  const snapshot = overview(verified);
  const diagram = contextDiagram(snapshotSystems(snapshot).systems);
  const document = new DOMParser().parseFromString(exportDrawio(diagram, {
    project, scan, digest: snapshot.receipt.content_sha256, scope: { level: "C1" }, inputs: snapshot.inputs,
  }, "C1", item => {
    const commit = snapshot.inputs.find(input => input.repository_id === item.repository)!.commit;
    return { ...item, commit, url: `/forge/catalog/repositories/${item.repository}?ref=${commit}&file=${encodeURIComponent(item.path)}` };
  }), "text/xml");
  expect(document.querySelector("parsererror")).toBeNull();
  const nodes = [...document.querySelectorAll("object[kind]")];
  expect(nodes.map(node => node.getAttribute("sourceId"))).toEqual(diagram.nodes.map(node => node.id));
  const edge = document.querySelector("object[status]")!;
  expect(edge.getAttribute("status")).toBe(verified ? "confirmed" : "unverified");
  expect(JSON.parse(edge.getAttribute("evidence")!)).toHaveLength(verified ? 2 : 0);
  const edgeLinks = [...document.querySelectorAll(`diagram[id='evidence'] object[sourceId='${diagram.edges[0].id}']`)].map(item => item.getAttribute("link"));
  expect(edgeLinks).toHaveLength(verified ? 2 : 0);
  if (verified) { expect(edgeLinks[0]).toContain(`ref=${trackerCommit}`); expect(edgeLinks[1]).toContain(`ref=${wikiCommit}`); }
  expect(edge.querySelector("mxCell")?.getAttribute("style")?.includes("dashed=1")).toBe(!verified);
  expect(JSON.parse(document.querySelector("diagram")!.getAttribute("snapshot")!).scan).toBe(scan);
});

it("opens C1–C4 from one snapshot and fetches the detailed report only at C3", async () => {
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  await i18n.changeLanguage("ru");
  const reportPath = `/projects/${project}/reports/architecture/scans/${scan}/repositories/${tracker}`;
  const request = vi.mocked(api);
  request.mockImplementation(async url => {
    if (url === `/catalog/repositories/${tracker}`) return { id: tracker, public_name: "pdlc/tracker" };
    if (url === `/catalog/repositories/${wiki}`) return { id: wiki, public_name: "pdlc/wiki" };
    if (url === reportPath) return {
      schema_version: 1, scanner_version: "0.1.1", input: { repository_id: tracker, commit: trackerCommit },
      files: [{ path, coverage: "rust", origin: { kind: "unmarked" },
        classification: { status: "classified", component: "backend/infra", layer: "infra", module: null, role: "source" },
        code_elements: [{ name: "read_history", kind: "function", line: 42 }] }],
      rust_edges: [], rust_rules: { revision: "rules", results: [] },
      react_rules: { revision: "rules", results: [] }, typescript: { files: [] },
    };
    throw new Error(`Unexpected request: ${url}`);
  });
  const reads = () => request.mock.calls.map(([url]) => url).filter(url => url.includes("/repositories/") && url.includes("/scans/"));
  render(<QueryClientProvider client={new QueryClient()}><MemoryRouter>
    <SnapshotExplorer projectId={project} overview={overview()} />
  </MemoryRouter></QueryClientProvider>);

  const graph = screen.getByRole("region", { name: "Диаграмма архитектуры" });
  fireEvent.click(within(graph).getByText("Узлы и связи"));
  expect(within(graph).getByRole("heading", { name: "C1 · Контекст системы" })).toBeVisible();
  fireEvent.click(within(graph).getByRole("button", { name: /Reads Wiki history/ }));
  const panel = within(graph).getByRole("complementary", { name: "Сведения и основания" });
  expect(within(panel).getByText("Подтверждено")).toBeVisible();
  const source = await within(panel).findByRole("link", { name: /tracker.*wiki\.rs.*59/i });
  const target = await within(panel).findByRole("link", { name: /wiki.*namespace\.rs.*125/i });
  expect(source.getAttribute("href")).toContain(`ref=${trackerCommit}`);
  expect(target.getAttribute("href")).toContain(`ref=${wikiCommit}`);
  expect(reads()).toEqual([]);

  fireEvent.click(within(graph).getByRole("button", { name: "Tracker" }));
  expect(within(graph).getByRole("heading", { name: "C2 · Контейнеры" })).toBeVisible();
  expect(reads()).toEqual([]);
  fireEvent.click(within(graph).getByRole("button", { name: "API" }));
  expect(within(graph).getByRole("heading", { name: "C3 · Компоненты" })).toBeVisible();
  const componentList = await within(graph).findByText("Узлы и связи");
  if (!componentList.closest("details")?.open) fireEvent.click(componentList);
  const component = await within(graph).findByRole("button", { name: "backend/infra / infra" });
  expect(reads()).toEqual([reportPath]);
  fireEvent.click(component);
  expect(within(graph).getByRole("heading", { name: "C4 · Код" })).toBeVisible();
  fireEvent.click(within(graph).getByRole("button", { name: "src/wiki.rs" }));
  fireEvent.click(within(graph).getByRole("button", { name: "read_history" }));
  expect(within(graph).getByRole("link", { name: /wiki\.rs.*42/i }).getAttribute("href"))
    .toContain(`ref=${trackerCommit}`);
  const breadcrumbs = within(graph).getByRole("navigation", { name: "Уровни архитектуры" });
  fireEvent.click(within(breadcrumbs).getByRole("button", { name: "C1 · Контекст системы" }));
  expect(within(graph).getByRole("heading", { name: "C1 · Контекст системы" })).toBeVisible();
  expect(reads()).toEqual([reportPath]);
});
