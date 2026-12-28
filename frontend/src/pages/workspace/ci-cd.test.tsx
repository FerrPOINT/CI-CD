import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "@/api/client";
import { WorkspaceDelivery } from "./ci-cd";

vi.mock("@/api/client", async (original) => ({ ...await original<object>(), api: vi.fn() }));
vi.mock("@/widgets/execution-list", () => ({
  ExecutionList: ({ deployment }: { deployment?: boolean }) => <p>{deployment ? "Запуски деплоев" : "Запуски пайплайнов"}</p>,
}));
vi.mock("@/features/development-workspaces", () => ({
  DevelopmentWorkspacesPage: () => <p>Окружения разработчиков</p>,
}));
vi.mock("@/widgets/execution-filters", () => ({ ResourceChoice: () => null }));

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

it("keeps repository and project on all CI/CD tabs and opens scoped stand history", async () => {
  const registry = "11111111-1111-4111-8111-111111111111";
  const space = "22222222-2222-4222-8222-222222222222";
  const repository = "33333333-3333-4333-8333-333333333333";
  const stand = "44444444-4444-4444-8444-444444444444";
  const target = "55555555-5555-4555-8555-555555555555";
  const project = registry + "/" + repository;
  const pathname = `/workspaces/${registry}/${space}/ci-cd`;
  const view = new URLSearchParams({ view_spaces: registry + "/" + space, view_projects: project });
  vi.mocked(api).mockResolvedValue({
    items: [{
      id: stand, target_id: target, repository_count: 2, name: "QA", url: "https://qa.example.test/",
      configuration_id: repository, configuration_name: "Marketplace", repository_name: "demo/marketplace",
      confirmed_commit: "abcdef0123456789", confirmed_repository_name: "demo/backend", latest_repository_name: "demo/backend", latest_status: "failed", latest_at: "2026-12-03T08:30:00Z",
    }],
    total: 1,
  });
  const params = new URLSearchParams({ tab: "stands", project, repository_id: repository, view_spaces: "all" });
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter initialEntries={[`${pathname}?${params}`]}>
        <WorkspaceDelivery
          namespace={{ registry_instance_id: registry, namespace_id: space }}
          project={project}
          view={view.toString()}
        />
      </MemoryRouter>
    </QueryClientProvider>,
  );
  expect(await screen.findByText("abcdef012345")).toBeVisible();
  expect(screen.getByRole("link", { name: "Открыть адрес стенда QA · demo/marketplace" }))
    .toHaveAttribute("href", "https://qa.example.test/");
  expect(screen.getByRole("columnheader", { name: "Последняя попытка" })).toBeVisible();
  expect(screen.getByRole("time")).toHaveAttribute("datetime", "2026-12-03T08:30:00Z");
  const standLink = screen.getByRole("link", { name: "Стенд QA · demo/marketplace" });
  const standUrl = new URL(standLink.getAttribute("href")!, "https://forge.test");
  expect(standUrl.pathname).toBe(`/delivery-configs/${repository}/environments/${target}`);
  expect(standUrl.searchParams.get("project")).toBe(project);
  expect(standUrl.searchParams.get("repository_id")).toBe(repository);
  const request = new URL(String(vi.mocked(api).mock.calls[0][0]), "https://forge.test");
  expect(request.pathname).toBe(`/workspace-spaces/${registry}/${space}/stands`);
  expect(request.searchParams.get("view_projects")).toBe(project);
  expect(request.searchParams.get("repository_id")).toBe(repository);
  const link = screen.getByRole("link", { name: "Деплои" });
  const historyUrl = new URL(link.getAttribute("href")!, "https://forge.test");
  expect(historyUrl.searchParams.get("tab")).toBe("deployments");
  expect(historyUrl.searchParams.has("history")).toBe(false);
  expect(historyUrl.searchParams.get("repository_id")).toBe(repository);
  fireEvent.click(link);
  expect(await screen.findByText("Запуски деплоев")).toBeVisible();
  const workspaces = screen.getByRole("link", { name: "Рабочие окружения" });
  const workspacesUrl = new URL(workspaces.getAttribute("href")!, "https://forge.test");
  expect(workspacesUrl.pathname).toBe(pathname);
  expect(workspacesUrl.searchParams.get("project")).toBe(project);
  expect(workspacesUrl.searchParams.get("repository_id")).toBe(repository);
  expect(workspacesUrl.searchParams.has("environment_id")).toBe(false);
  fireEvent.click(workspaces);
  expect(await screen.findByText("Окружения разработчиков")).toBeVisible();
});
