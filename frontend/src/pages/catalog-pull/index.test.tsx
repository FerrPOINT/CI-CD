import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "@/api/client";
import { CatalogPullPage } from "./index";

vi.mock("@pdlc/ui/ui", async importOriginal => ({
  ...await importOriginal<object>(),
  usePlatformServices: () => ({ services: [{ key: "task-tracker", ui_url: "https://platform.example.test/tracker/" }] }),
}));

vi.mock("@/shared/auth/auth-provider", () => ({
  useAuth: () => ({ session: { subject: "catalog-reviewer" } }),
}));

vi.mock("@/api/client", async importOriginal => ({ ...await importOriginal<object>(), api: vi.fn() }));

afterEach(() => { cleanup(); vi.resetAllMocks(); });

it.each(["/", "/forge"])("keeps catalog review and diff links within the router at %s", async basename => {
  const id = "33333333-3333-4333-8333-333333333333";
  const prefix = basename === "/" ? "" : basename;
  const namespace = {
    registry_instance_id: "11111111-1111-4111-8111-111111111111",
    namespace_id: "22222222-2222-4222-8222-222222222222",
  };
  const scope = new URLSearchParams({ ...namespace, view_projects: "none" });
  const task = { tracker_instance_id: namespace.registry_instance_id, task_id: "44444444-4444-4444-8444-444444444444" };
  const trackerScope = new URLSearchParams({
    registry_instance_id: namespace.registry_instance_id,
    space_id: namespace.namespace_id,
    view_projects: "none",
  });
  vi.mocked(api).mockImplementation(async path => {
    if (path === `/catalog/repositories/${id}`)
      return { id, public_name: "project/api", storage_name: "private-storage-id", kind: "hosted", ready: true, namespace };
    if (path === `/catalog/repositories/${id}/pulls/7`)
      return { number: 7, repository_name: "private-storage-id", title: "Review", source_branch: "feature", target_branch: "main", status: "open", created_by: "reviewer", created_at: "2026-09-19T00:00:00Z" };
    if (path === `/catalog/repositories/${id}/pulls/7/tasks`)
      return [{ namespace, task, task_key: "DEMO-7", source_commit_sha: "b".repeat(40) }];
    if (path.endsWith("/review-context"))
      return { base_sha: "a".repeat(40), head_sha: "b".repeat(40), merge_base: "a".repeat(40) };
    if (path.includes("/comments?") || path.includes("/checks?"))
      return { items: [], total: 0 };
    return [];
  });
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter basename={basename} initialEntries={[`${prefix}/catalog/repositories/${id}/pulls/7?${scope}`]}>
        <Routes><Route path="/catalog/repositories/:id/pulls/:number" element={<CatalogPullPage />} /></Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  const files = await screen.findByRole("link", { name: "Изменённые файлы" });
  const filesUrl = new URL(files.getAttribute("href")!, "https://forge.test");
  expect(filesUrl.pathname).toBe(`${prefix}/catalog/repositories/${id}/pulls/7`);
  expect(filesUrl.searchParams.get("view")).toBe("files");
  expect(filesUrl.searchParams.get("view_projects")).toBe("none");
  expect(await screen.findByRole("link", { name: "DEMO-7" }))
    .toHaveAttribute("href", `https://platform.example.test/tracker/issues/${task.task_id}?${trackerScope}`);
  fireEvent.click(screen.getByRole("link", {name: "Обсуждение"}));
  const comparison = await screen.findByRole("link", {name: "Открыть diff проверяемой версии"});
  const comparisonUrl = new URL(comparison.getAttribute("href")!, "https://forge.test");
  expect(comparisonUrl.pathname).toBe(`${prefix}/catalog/repositories/${id}`);
  expect(comparisonUrl.searchParams.get("tab")).toBe("compare");
  expect(comparisonUrl.searchParams.get("from")).toBe("a".repeat(40));
  expect(comparisonUrl.searchParams.get("to")).toBe("b".repeat(40));
  expect(comparisonUrl.searchParams.get("namespace_id")).toBe(namespace.namespace_id);
});
