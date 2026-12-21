import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { MemoryRouter } from "react-router";
import { api, ApiError } from "@/api/client";
import { WorkspaceArchitecture } from "./architecture";
import { parseDiagramSources } from "./diagram-sources";

vi.mock("@/api/client", async (original) => ({ ...(await original<object>()), api: vi.fn() }));
vi.mock("@pdlc/ui/ui", async (original) => ({ ...(await original<object>()), usePlatformServices: () => ({ services: [{ key: "next-ai-draw-io", ui_url: `${window.location.origin}/diagrams/` }] }) }));
vi.mock("@pdlc/ui/auth", async (original) => ({ ...(await original<object>()), useApplicationAccess: () => ({ permits: () => true }) }));

afterEach(() => { cleanup(); vi.resetAllMocks(); });

it("opens a project diagram using the confirmed branch and immutable Git revision", async () => {
  const commit = "a".repeat(40);
  const repository = { id: "repository-one", public_name: "pdlc/service", kind: "hosted", ready: true };
  const absent = { id: "repository-two", public_name: "pdlc/other", kind: "hosted", ready: true };
  const file = { name: "landscape.drawio", path: "docs/architecture/landscape.drawio", kind: "blob" };
  const manifestPath = "docs/architecture/landscape.sources.json";
  const sourceCommit = "c".repeat(40);
  const manifest = { schema_version: 1, project: "PDLC", project_ref: "11111111-1111-4111-8111-111111111111/22222222-2222-4222-8222-222222222222", analyzed_at: "2026-12-21",
    sources: [
      { repository: "FerrPOINT/service", ref: "refs/heads/main", commit: sourceCommit, status: "active", forge: { repository_id: "33333333-3333-4333-8333-333333333333", name: "pdlc/service", observed_head: "d".repeat(40) } },
      { repository: "FerrPOINT/additional", ref: "refs/heads/main", commit: "e".repeat(40), status: "source-only" },
    ],
    coverage: { basis: "Точные исходники", runtime: "Контейнеры", c1_c2: "C1/C2", c3_c4: "C3/C4", gaps: "Покрытие" },
  };
  vi.mocked(api).mockImplementation(async (path) => {
    const url = new URL(path, window.location.origin);
    if (url.pathname === "/git-groups/group/repositories") return { items: [repository, absent], total: 2 };
    if (url.pathname.endsWith("/delivery-configs")) return { items: [], total: 0 };
    if (url.pathname.endsWith("/commits")) return { items: [{ sha: commit }], total: 1 };
    if (url.pathname === "/repos/pdlc%2Fservice/tree") {
      expect(url.searchParams.get("ref")).toBe(commit);
      return { items: [file, { path: manifestPath, name: "landscape.sources.json", kind: "blob" }, { path: "docs/architecture/standalone.drawio", name: "standalone.drawio", kind: "blob" }], total: 3 };
    }
    if (url.pathname === "/repos/pdlc%2Fother/tree") {
      if (url.searchParams.get("path")) throw new ApiError({ kind: "api", status: 404, message: "absent" });
      return { items: [], total: 0 };
    }
    if (url.pathname.endsWith("/refs")) return { items: [{ name: "main", sha: commit }, { name: "outdated", sha: "b".repeat(40) }], total: 2 };
    if (url.pathname === "/repos/pdlc%2Fservice/blob") {
      expect(url.searchParams.get("ref")).toBe(commit);
      expect(url.searchParams.get("path")).toBe(manifestPath);
      return { content: JSON.stringify(manifest), binary: false, truncated: false };
    }
    throw new Error(`Unexpected request: ${path}`);
  });
  render(<QueryClientProvider client={new QueryClient()}><MemoryRouter><WorkspaceArchitecture groupId="group" view="" project={null} /></MemoryRouter></QueryClientProvider>);
  const links = await screen.findAllByRole("link", { name: "Открыть в Diagrams · main" });
  const link = links.find((candidate) => new URL(candidate.getAttribute("href")!).searchParams.get("path") === file.path)!;
  expect(links).toHaveLength(2);
  expect(screen.getByText("Исходные ревизии схемы не зафиксированы.")).toBeVisible();
  const url = new URL(link.getAttribute("href")!);
  expect(url.pathname).toBe("/diagrams/managed");
  expect(url.searchParams.get("repository")).toBe(repository.id);
  expect(url.searchParams.get("ref")).toBe(commit);
  expect(url.searchParams.get("path")).toBe(file.path);
  expect(url.searchParams.get("branch")).toBe("main");
  expect(screen.queryByRole("link", { name: /outdated/ })).not.toBeInTheDocument();
  expect(screen.getAllByText(commit)).toHaveLength(2);
  expect(vi.mocked(api).mock.calls.some(([path]) => path.includes("/blob?"))).toBe(false);
  fireEvent.click(screen.getByText("Исходные ревизии схемы"));
  const source = await screen.findByRole("link", { name: sourceCommit });
  expect(source).toHaveAttribute("href", `https://github.com/FerrPOINT/service/commit/${sourceCommit}`);
  expect(screen.getByText("d".repeat(40))).toBeVisible();
  expect(screen.getByText("FerrPOINT/additional")).toBeVisible();
  expect(screen.getByText(/2 источников, из них 1/)).toBeVisible();
  expect(() => parseDiagramSources(JSON.stringify({ ...manifest, sources: [...manifest.sources, manifest.sources[0]] }))).toThrow();
  expect(() => parseDiagramSources(JSON.stringify({ ...manifest, sources: [{ ...manifest.sources[0], commit: "main" }] }))).toThrow();
});

it("shows the empty project state when the repository catalog has no diagrams", async () => {
  vi.mocked(api).mockResolvedValue({ items: [], total: 0 });
  render(<QueryClientProvider client={new QueryClient()}><MemoryRouter><WorkspaceArchitecture groupId="group" view="" project={null} /></MemoryRouter></QueryClientProvider>);
  expect(await screen.findByText("В этих репозиториях нет схем draw.io")).toBeVisible();
});
