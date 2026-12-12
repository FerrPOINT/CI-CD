import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { expect, it, vi } from "vitest";
import { ApiError, api } from "@/api/client";
import type { components } from "@/api/schema";
import i18n from "@/shared/i18n/config";
import ArchitecturePage from "./index";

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
