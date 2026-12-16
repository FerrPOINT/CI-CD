import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { expect, it, vi } from "vitest";
import { ApiError, api } from "@/api/client";
import type { components } from "@/api/schema";
import i18n from "@/shared/i18n/config";
import { chooseValue } from "../../../test/choice";
import ArchitecturePage from "./index";
import { SnapshotExplorer } from "./snapshot";
import type { ScanReport, SourceFile } from "./report";

vi.mock("@/api/client", async (original) => ({ ...await original<object>(), api: vi.fn() }));
vi.mock("@pdlc/ui/auth", async (original) => ({
  ...await original<typeof import("@pdlc/ui/auth")>(),
  useApplicationAccess: () => ({ permits: () => true }),
}));
vi.mock("@pdlc/ui/ui", async (original) => ({
  ...await original<typeof import("@pdlc/ui/ui")>(),
  usePlatformServices: () => ({ services: [{ key: "fleet-control", ui_url: "https://fleet.test/" }] }),
}));

it("hides the archived snapshot and its explanation link when scan access is denied", async () => {
  await i18n.changeLanguage("ru");
  const project = "11111111-1111-4111-8111-111111111111";
  const scan = "22222222-2222-4222-8222-222222222222";
  const repository = "33333333-3333-4333-8333-333333333333";
  const page = `/projects/${project}/reports/architecture`;
  const archivedOverview = `${page}?scan_id=${scan}`;
  const snapshot: components["schemas"]["Snapshot"] = {
    receipt: { scan_id: scan, content_sha256: "a".repeat(64), published_at: "2026-12-10T00:00:00Z" },
    inputs: [{ repository_id: repository, commit: "b".repeat(40) }],
    c4_inputs: [{ repository_id: repository, declaration: null }],
  };
  let allowed = true;
  const request = vi.mocked(api);
  request.mockImplementation(async (path) => {
    if (path === `${page}/scans/${scan}`) {
      if (!allowed) throw new ApiError({ kind: "api", status: 403, message: "Scan access denied" });
      return { id: scan, state: "published", publication_error: null };
    }
    if (path === archivedOverview) return snapshot;
    if (path === `/catalog/repositories/${repository}`) return { id: repository, public_name: "test/archive" };
    throw new Error(`Unexpected request: ${path}`);
  });
  const client = new QueryClient();
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[`${page}?scan=${scan}`]}>
        <Routes>
          <Route path="/projects/:projectId/reports/architecture" element={<ArchitecturePage />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  const snapshotName = "Снимок архитектуры";
  const linkName = "Пояснить результаты";
  const expectedHref = `https://fleet.test/background?${new URLSearchParams({
    configuration_id: project, scan_id: scan, content_sha256: snapshot.receipt.content_sha256,
  })}`;
  expect(await screen.findByRole("link", { name: linkName })).toHaveAttribute("href", expectedHref);
  expect(screen.getByRole("region", { name: snapshotName })).toBeVisible();

  allowed = false;
  await act(async () => { await client.invalidateQueries({ queryKey: ["architecture-scan"] }); });

  expect(await screen.findByRole("heading", { name: "Доступ запрещён" })).toBeVisible();
  expect(screen.queryByRole("region", { name: snapshotName })).not.toBeInTheDocument();
  expect(screen.queryByRole("link", { name: linkName })).not.toBeInTheDocument();
  expect(request.mock.calls.filter(([path]) => path === archivedOverview)).toHaveLength(1);

  allowed = true;
  await act(async () => { await client.invalidateQueries({ queryKey: ["architecture-scan"] }); });

  expect(await screen.findByRole("link", { name: linkName })).toHaveAttribute("href", expectedHref);
  expect(screen.queryByRole("heading", { name: "Доступ запрещён" })).not.toBeInTheDocument();
  expect(request.mock.calls.map(([path]) => path)).not.toContain(page);
});

it("clears the snapshot when a repository report is denied before the overview refresh returns", async () => {
  await i18n.changeLanguage("ru");
  const project = "11111111-1111-4111-8111-111111111111";
  const scan = "22222222-2222-4222-8222-222222222222";
  const repository = "33333333-3333-4333-8333-333333333333";
  const page = `/projects/${project}/reports/architecture`;
  const details = `${page}/scans/${scan}/repositories/${repository}`;
  const forbidden = new ApiError({ kind: "api", status: 403, message: "Repository access denied" });
  const snapshot: components["schemas"]["Snapshot"] = {
    receipt: { scan_id: scan, content_sha256: "a".repeat(64), published_at: "2026-12-10T00:00:00Z" },
    inputs: [{ repository_id: repository, commit: "b".repeat(40) }],
    c4_inputs: [{ repository_id: repository, declaration: null }],
  };
  const report: ScanReport = {
    schema_version: 1, scanner_version: "0.1.1", input: snapshot.inputs[0],
    files: [], rust_edges: [], rust_rules: { revision: "rules", results: [] },
    react_rules: { revision: "rules", results: [] }, typescript: { files: [] },
  };
  let allowed = true;
  let denyOverview: () => void = () => {};
  const request = vi.mocked(api);
  request.mockImplementation(async (path) => {
    if (path === page) {
      if (allowed) return snapshot;
      return new Promise<never>((_, reject) => { denyOverview = () => reject(forbidden); });
    }
    if (path === details) {
      if (!allowed) throw forbidden;
      return report;
    }
    if (path === `/catalog/repositories/${repository}`) return { id: repository, public_name: "test/source" };
    throw new Error(`Unexpected request: ${path}`);
  });
  const client = new QueryClient();
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[page]}>
        <Routes>
          <Route path="/projects/:projectId/reports/architecture" element={<ArchitecturePage />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  fireEvent.click(await screen.findByRole("button", { name: "test/source" }));
  expect(await screen.findByRole("heading", { name: "test/source" })).toBeVisible();
  expect(screen.getByRole("link", { name: "Пояснить результаты" })).toBeVisible();

  allowed = false;
  await act(async () => { await client.invalidateQueries({ queryKey: ["architecture-report"] }); });

  await waitFor(() => expect(request.mock.calls.filter(([path]) => path === page)).toHaveLength(2));
  expect(screen.queryByRole("region", { name: "Снимок архитектуры" })).not.toBeInTheDocument();
  expect(screen.queryByRole("link", { name: "Пояснить результаты" })).not.toBeInTheDocument();

  await act(async () => { denyOverview(); });
  expect(await screen.findByRole("heading", { name: "Доступ запрещён" })).toBeVisible();

  allowed = true;
  await act(async () => { await client.invalidateQueries({ queryKey: ["architecture-snapshot"] }); });
  expect(await screen.findByRole("link", { name: "Пояснить результаты" })).toBeVisible();
});

it("links saved code declarations to the snapshot SHA and distinguishes missing analysis", async () => {
  await i18n.changeLanguage("ru");
  const project = "11111111-1111-4111-8111-111111111111";
  const scan = "22222222-2222-4222-8222-222222222222";
  const repository = "33333333-3333-4333-8333-333333333333";
  const commit = "b".repeat(40);
  const path = "backend/api/src/routes.rs";
  const empty = "backend/api/src/empty.rs";
  const archive = "backend/api/src/archive.rs";
  const source: Omit<SourceFile, "path"> = {
    coverage: "rust", origin: { kind: "unmarked" },
    classification: { status: "classified", component: "backend/api", layer: "api", module: null, role: "source" },
  };
  const report: ScanReport = {
    schema_version: 1, scanner_version: "0.1.1", input: { repository_id: repository, commit },
    files: [
      { ...source, path, code_elements: [{ name: "read", kind: "function", line: 42, scope: ["http"], conditional: true }] },
      { ...source, path: empty, code_elements: [] },
      { ...source, path: archive },
    ],
    rust_edges: [], rust_rules: { revision: "rules", results: [] },
    react_rules: { revision: "rules", results: [] }, typescript: { files: [] },
  };
  vi.mocked(api).mockImplementation(async (request) => {
    if (request === `/catalog/repositories/${repository}`) return { id: repository, public_name: "test/code" };
    if (request === `/projects/${project}/reports/architecture/scans/${scan}/repositories/${repository}`) return report;
    throw new Error(`Unexpected request: ${request}`);
  });
  const overview: components["schemas"]["Snapshot"] = {
    receipt: { scan_id: scan, content_sha256: "a".repeat(64), published_at: "2026-12-10T00:00:00Z" },
    inputs: [report.input],
    c4_inputs: [{ repository_id: repository, declaration: null }],
  };
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <SnapshotExplorer projectId={project} overview={overview} />
      </MemoryRouter>
    </QueryClientProvider>,
  );

  fireEvent.click(await screen.findByRole("button", { name: "test/code" }));
  await screen.findByRole("heading", { name: "test/code" });
  fireEvent.click(screen.getByText("backend/api", { exact: true }));
  await chooseValue(await screen.findByRole("combobox", { name: "Модуль" }), "module:");
  const file = screen.getByRole("combobox", { name: "Файл" });
  await chooseValue(file, path);
  const link = screen.getByRole("link", { name: "http::read · L42" });
  const target = new URL(link.getAttribute("href")!, "https://forge.test");
  expect(target.pathname).toBe(`/catalog/repositories/${repository}`);
  expect(Object.fromEntries(target.searchParams)).toEqual({ tab: "files", ref: commit, file: path, line: "42" });
  expect(link.closest("li")).toHaveTextContent("Функция · Условная компиляция");

  await chooseValue(file, empty);
  expect(screen.getByText("Поддерживаемых объявлений в файле нет.")).toBeVisible();
  await chooseValue(file, archive);
  expect(screen.getByText("В этом снимке объявления не анализировались.")).toBeVisible();
  expect(screen.queryByRole("link", { name: "http::read · L42" })).not.toBeInTheDocument();
});
