import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { MemoryRouter } from "react-router";
import { api, ApiError } from "@/api/client";
import { WorkspaceArchitecture } from "./architecture";

vi.mock("@/api/client", async (original) => ({ ...(await original<object>()), api: vi.fn() }));
vi.mock("@pdlc/ui/ui", async (original) => ({ ...(await original<object>()), usePlatformServices: () => ({ services: [{ key: "next-ai-draw-io", ui_url: `${window.location.origin}/diagrams/` }] }) }));
vi.mock("@pdlc/ui/auth", async (original) => ({ ...(await original<object>()), useApplicationAccess: () => ({ permits: () => true }) }));

afterEach(() => { cleanup(); vi.resetAllMocks(); });

it("opens a project diagram using the confirmed branch and immutable Git revision", async () => {
  const commit = "a".repeat(40);
  const repository = { id: "repository-one", public_name: "pdlc/service", kind: "hosted", ready: true };
  const absent = { id: "repository-two", public_name: "pdlc/other", kind: "hosted", ready: true };
  const file = { name: "landscape.drawio", path: "docs/architecture/landscape.drawio", kind: "blob" };
  vi.mocked(api).mockImplementation(async (path) => {
    const url = new URL(path, window.location.origin);
    if (url.pathname === "/git-groups/group/repositories") return { items: [repository, absent], total: 2 };
    if (url.pathname.endsWith("/delivery-configs")) return { items: [], total: 0 };
    if (url.pathname.endsWith("/commits")) return { items: [{ sha: commit }], total: 1 };
    if (url.pathname === "/repos/pdlc%2Fservice/tree") {
      expect(url.searchParams.get("ref")).toBe(commit);
      return { items: [file], total: 1 };
    }
    if (url.pathname === "/repos/pdlc%2Fother/tree") {
      if (url.searchParams.get("path")) throw new ApiError({ kind: "api", status: 404, message: "absent" });
      return { items: [], total: 0 };
    }
    if (url.pathname.endsWith("/refs")) return { items: [{ name: "main", sha: commit }, { name: "outdated", sha: "b".repeat(40) }], total: 2 };
    throw new Error(`Unexpected request: ${path}`);
  });
  render(<QueryClientProvider client={new QueryClient()}><MemoryRouter><WorkspaceArchitecture groupId="group" view="" project={null} /></MemoryRouter></QueryClientProvider>);
  const link = await screen.findByRole("link", { name: "Открыть в Diagrams · main" });
  const url = new URL(link.getAttribute("href")!);
  expect(url.pathname).toBe("/diagrams/managed");
  expect(url.searchParams.get("repository")).toBe(repository.id);
  expect(url.searchParams.get("ref")).toBe(commit);
  expect(url.searchParams.get("path")).toBe(file.path);
  expect(url.searchParams.get("branch")).toBe("main");
  expect(screen.queryByRole("link", { name: /outdated/ })).not.toBeInTheDocument();
  expect(screen.getByText(commit)).toBeVisible();
});

it("shows the empty project state when the repository catalog has no diagrams", async () => {
  vi.mocked(api).mockResolvedValue({ items: [], total: 0 });
  render(<QueryClientProvider client={new QueryClient()}><MemoryRouter><WorkspaceArchitecture groupId="group" view="" project={null} /></MemoryRouter></QueryClientProvider>);
  expect(await screen.findByText("В этих репозиториях нет схем draw.io")).toBeVisible();
});
