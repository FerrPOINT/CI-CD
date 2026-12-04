import { applicationAccessFixture } from "@/test/application-access";
const accessActor = vi.hoisted(() => ({
  role: "user" as "user" | "admin",
  applications: ["ci-cd"],
}));
vi.mock("@pdlc/ui/auth", async (original) => ({
  ...(await original<object>()),
  useApplicationAccess: () => applicationAccessFixture(accessActor),
}));
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";
import { PlatformServicesProvider } from "@pdlc/ui/lib";
import { MAX_VIEW_REFS } from "@pdlc/ui/lib";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SpacesPage } from "./index";
import { api } from "@/api/client";
vi.mock("@/api/client", async (original) => ({
  ...(await original<object>()),
  api: vi.fn(),
}));
const registry = "11111111-1111-4111-8111-111111111111";
const namespaces = [
  "22222222-2222-4222-8222-222222222222",
  "33333333-3333-4333-8333-333333333333",
];
function project(index: number) {
  return {
    registry_instance_id: registry,
    space_id: namespaces[index],
    name: "Same name",
    slug: index ? "TWO" : "ONE",
    state: "active",
    group_id: index ? null : registry,
    group_slug: "git-group",
    repositories: 3,
    latest_status: null,
  };
}
function Destination() {
  const { pathname, search } = useLocation();
  return <output>{pathname + search}</output>;
}

function mount(path = "/spaces?view_projects=none") {
  vi.stubGlobal(
    "fetch",
    vi.fn(() =>
      Promise.resolve(
        new Response(
          JSON.stringify({
            services: [
              {
                key: "task-tracker",
                label: "Own Tracker",
                url: "http://localhost:8771",
                ui_url: "http://localhost:8772",
                health: "unknown",
              },
            ],
          }),
        ),
      ),
    ),
  );
  return render(
    <QueryClientProvider
      client={
        new QueryClient({ defaultOptions: { queries: { retry: false } } })
      }
    >
      <PlatformServicesProvider catalogUrl="https://admin.own.test/api/v1/runtime/services">
        <MemoryRouter initialEntries={[path]}>
          <Routes>
            <Route path="/spaces/:section?" element={<SpacesPage />} />
            <Route path="/workspaces/:registry/:namespace/*" element={<Destination />} />
          </Routes>
        </MemoryRouter>
      </PlatformServicesProvider>
    </QueryClientProvider>,
  );
}
beforeEach(() => {
  vi.stubGlobal("innerHeight", 800);
  accessActor.role = "user";
  accessActor.applications = ["ci-cd"];
});
afterEach(() => {
  vi.unstubAllEnvs();
  cleanup();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});
describe("shared workspace catalog", () => {
  it("opens a single linked space in the requested section with the project selection", async () => {
    vi.mocked(api).mockResolvedValue({ items: [project(1)], total: 1 });
    const ref = registry + "/" + namespaces[0];
    const selection = new URLSearchParams({ view_spaces: "all", view_projects: "all", project: ref });
    mount("/spaces/deployments?" + selection);
    expect(await screen.findByText(
      `/workspaces/${registry}/${namespaces[1]}/deployments?${selection}`,
    )).toBeVisible();
    const catalogUrl = new URL(String(vi.mocked(api).mock.calls[0]?.[0]), "https://forge.test");
    expect(catalogUrl.searchParams.get("view_projects")).toBe(ref);
    expect(catalogUrl.searchParams.has("project")).toBe(false);
  });

  it("lets the user choose between linked spaces without losing the requested section", async () => {
    vi.mocked(api).mockResolvedValue({ items: [project(0), project(1)], total: 2 });
    const selection = new URLSearchParams({ project: registry + "/" + namespaces[0] });
    mount("/spaces/repositories?" + selection);
    const links = await screen.findAllByRole("link", { name: /Same name/ });
    expect(links).toHaveLength(2);
    fireEvent.click(links[1]);
    expect(await screen.findByRole("status")).toHaveTextContent(
      `/workspaces/${registry}/${namespaces[1]}/repositories?`,
    );
    expect(screen.getByRole("status")).toHaveTextContent(selection.toString());
  });

  it("shows an empty project catalog without opening another space", async () => {
    vi.mocked(api).mockResolvedValue({ items: [], total: 0 });
    const ref = registry + "/" + namespaces[0];
    mount("/spaces/syncs?" + new URLSearchParams({ project: ref }));
    expect(await screen.findByText("Нет доступных пространств проекта.")).toBeVisible();
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
  });

  it("rejects a project outside the header selection before requesting the catalog", async () => {
    mount("/spaces/syncs?" + new URLSearchParams({
      project: registry + "/" + namespaces[0],
      view_projects: registry + "/" + namespaces[1],
    }));
    expect(await screen.findByText("Некорректная ссылка на раздел проекта.")).toBeVisible();
    expect(api).not.toHaveBeenCalled();
  });

  it("keeps all selected spaces when adding a project to the catalog request", async () => {
    vi.mocked(api).mockResolvedValue({ items: [], total: 0 });
    const ref = registry + "/" + namespaces[0];
    const spaces = Array.from({ length: MAX_VIEW_REFS }, (_, index) =>
      registry + "/55555555-5555-4555-8555-" + String(index + 1).padStart(12, "0"),
    ).join(",");
    mount("/spaces/overview?" + new URLSearchParams({ project: ref, view_spaces: spaces }));
    expect(await screen.findByText("Нет доступных пространств проекта.")).toBeVisible();
    const catalogUrl = new URL(String(vi.mocked(api).mock.calls[0]?.[0]), "https://forge.test");
    expect(catalogUrl.searchParams.get("view_spaces")).toBe(spaces);
    expect(catalogUrl.searchParams.get("view_projects")).toBe(ref);
  });

  it("uses slugs and stable SpaceRef routes for equally named spaces", async () => {
    accessActor.role = "admin";
    accessActor.applications = ["ci-cd", "task-tracker"];
    vi.mocked(api).mockResolvedValue({
      items: [project(0), project(1)],
      total: 2,
    });
    mount();
    await screen.findByText("Git не подключён");
    const links = screen
      .getAllByRole("link")
      .filter((link) => link.textContent?.includes("Same name"));
    expect(links).toHaveLength(2);
    links.forEach((link, index) => {
      expect(link.getAttribute("href")).toContain(
        `/workspaces/${registry}/${namespaces[index]}`,
      );
      expect(
        link.querySelector(`[data-project-avatar="${index ? "TWO" : "ONE"}"]`),
      ).not.toBeNull();
      expect(
        screen.getByRole("link", {
          name: `Стенды и workspace пространства ${index ? "TWO" : "ONE"}`,
        }),
      ).toHaveAttribute(
        "href",
        expect.stringContaining(
          `/workspaces/${registry}/${namespaces[index]}/development-workspaces?`,
        ),
      );
    });
    expect(
      screen.queryByRole("button", { name: /Удалить|Создать/ }),
    ).toBeNull();
    expect(
      await screen.findByRole("link", { name: "Проекты Tracker" }),
    ).toHaveAttribute(
      "href",
      "http://localhost:8772/projects?view_projects=none",
    );
  });
  it("searches and paginates on the server beyond the first page", async () => {
    vi.mocked(api).mockImplementation(async (path) => ({
      items: [project(path.includes("offset=10") ? 1 : 0)],
      total: 11,
    }));
    mount();
    await screen.findByText("Репозитории: 3 · Git-группа git-group");
    expect(screen.getByText("Страница 1 из 2")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Страница 2" }));
    await screen.findByText("Git не подключён");
    expect(screen.getByText("Страница 2 из 2")).toBeInTheDocument();
    expect(
      vi
        .mocked(api)
        .mock.calls.some(([path]) => path.includes("limit=10&offset=10")),
    ).toBe(true);
    fireEvent.change(
      screen.getByRole("textbox", { name: "Поиск пространств" }),
      {
        target: { value: "ONE" },
      },
    );
    await waitFor(() =>
      expect(
        vi
          .mocked(api)
          .mock.calls.some(([path]) => path.includes("offset=0&search=ONE")),
      ).toBe(true),
    );
  });
  it("distinguishes an unavailable source from a successful empty catalog", async () => {
    vi.mocked(api)
      .mockRejectedValueOnce(new Error("Space owner unavailable"))
      .mockResolvedValueOnce({ items: [project(0)], total: 1 });
    mount();
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Каталог пространств недоступен",
    );
    expect(
      screen.queryByText(/В каталоге Forge пока нет пространств/),
    ).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /Повторить/ }));
    expect(
      await screen.findByRole("link", {
        name: "Стенды и workspace пространства ONE",
      }),
    ).toBeInTheDocument();
  });

  it("keeps the Forge catalog visible without exposing a disallowed Tracker action", async () => {
    vi.mocked(api).mockResolvedValue({
      items: [project(0), project(1)],
      total: 2,
    });
    mount();
    await screen.findByText("Git не подключён");
    expect(screen.getAllByText("Same name")).toHaveLength(2);
    expect(
      screen.queryByRole("link", { name: "Проекты Tracker" }),
    ).not.toBeInTheDocument();
  });
});
