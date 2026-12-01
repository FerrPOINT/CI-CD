import { cleanup, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "@/api/client";
import { CatalogPullPage } from "./index";

vi.mock("@pdlc/ui/ui", async importOriginal => ({
  ...await importOriginal<object>(),
  usePlatformServices: () => ({ services: [] }),
}));

vi.mock("@/shared/auth/auth-provider", () => ({
  useAuth: () => ({ session: { subject: "catalog-reviewer" } }),
}));

vi.mock("@/api/client", async importOriginal => ({ ...await importOriginal<object>(), api: vi.fn() }));

afterEach(() => { cleanup(); vi.resetAllMocks(); });

it("keeps review and diff links on the catalog public name, preserving stored PR history", async () => {
  const id = "33333333-3333-4333-8333-333333333333";
  vi.mocked(api).mockImplementation(async path => {
    if (path === `/catalog/repositories/${id}`)
      return { id, public_name: "project/api", storage_name: "private-storage-id", kind: "hosted", ready: true, namespace: null };
    if (path === `/catalog/repositories/${id}/pulls/7`)
      return { number: 7, repository_name: "private-storage-id", title: "Review", source_branch: "feature", target_branch: "main", status: "open" };
    if (path.endsWith("/review-context"))
      return { base_sha: "a".repeat(40), head_sha: "b".repeat(40) };
    if (path.includes("/comments?") || path.includes("/checks?"))
      return { items: [], total: 0 };
    return [];
  });
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={[`/catalog/repositories/${id}/pulls/7`]}>
        <Routes><Route path="/catalog/repositories/:id/pulls/:number" element={<CatalogPullPage />} /></Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  expect(await screen.findByRole("link", { name: "Diff и проверки" }))
    .toHaveAttribute("href", "/repositories/project%2Fapi/pulls/7");
  expect(await screen.findByRole("link", { name: "Открыть diff проверяемой версии" }))
    .toHaveAttribute("href", `/repositories/project%2Fapi/compare?from=${"a".repeat(40)}&to=${"b".repeat(40)}`);
});
