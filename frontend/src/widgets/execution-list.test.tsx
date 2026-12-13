import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, useLocation, useNavigate } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, ApiError } from "@/api/client";
import { ExecutionList } from "./execution-list";

vi.mock("@/api/client", async (importOriginal) => ({
  ...(await importOriginal<object>()),
  api: vi.fn(),
}));
vi.mock("@pdlc/ui/ui", async (importOriginal) => ({
  ...(await importOriginal<object>()),
  usePlatformServices: () => ({ services: [{ key: "task-tracker", ui_url: "https://tracker.example.test" }] }),
}));
const namespace = {
  registry_instance_id: "11111111-1111-4111-8111-111111111111",
  namespace_id: "22222222-2222-4222-8222-222222222222",
};
const initial = `/workspaces/${namespace.registry_instance_id}/${namespace.namespace_id}/ci-cd?view_projects=none&registry_instance_id=${namespace.registry_instance_id}&namespace_id=${namespace.namespace_id}`;
function HistoryProbe() {
  const location = useLocation(),
    navigate = useNavigate();
  return (
    <>
      <output data-testid="location">{location.search}</output>
      <button onClick={() => navigate(-1)}>Browser back</button>
    </>
  );
}
function mount(
  deployment = false,
  suffix = "",
  preview = false,
  scoped = true,
  previousEntry?: string,
  projectPipelines = false,
) {
  const start = scoped ? initial : initial.replace("view_projects=none&", "");
  render(
    <QueryClientProvider
      client={
        new QueryClient({ defaultOptions: { queries: { retry: false } } })
      }
    >
      <MemoryRouter initialEntries={previousEntry ? [previousEntry, start + suffix] : [start + suffix]}>
        <HistoryProbe />
        <ExecutionList
          namespace={namespace}
          deployment={deployment}
          preview={preview}
          projectPipelines={projectPipelines}
        />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}
beforeEach(() => {
  vi.mocked(api).mockImplementation(async (path) => {
    if (path.endsWith("/summary")) return { configurations: 1 };
    if (
      path.startsWith("/workspace-spaces/") &&
      !path.includes("/pipelines") &&
      !path.includes("/deployments")
    )
      return { group_id: "group" };
    return { items: [], total: 0 };
  });
});
afterEach(() => {
  cleanup();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

it("shows a real task link and an unlinked commit in the project pipeline table", async () => {
  const task = { tracker_instance_id: namespace.registry_instance_id, task_id: namespace.namespace_id };
  const run = {
    namespace, id: "run", repository_id: "repo", repository_name: "demo/store",
    configuration_id: "ci", configuration_name: "Витрина",
    git_ref: "main", commit_sha: "a".repeat(40), status: "success",
    created_at: "2026-12-04T12:15:00Z", stages: ["verify"],
  };
  vi.mocked(api).mockResolvedValue({
    items: [
      { ...run, tasks: [{ task, task_key: "MARKETDEMO-21" }] },
      { ...run, id: "unlinked", configuration_name: "Оплата", commit_sha: "b".repeat(40), tasks: [] },
    ],
    total: 2,
  });
  mount(false, "", false, false, undefined, true);
  const table = await screen.findByRole("table", { name: "Запуски пайплайнов" });
  expect(within(table).getByRole("columnheader", { name: "Задача" })).toBeVisible();
  const link = within(table).getByRole("link", { name: "MARKETDEMO-21" });
  expect(new URL(link.getAttribute("href")!).pathname).toBe(`/issues/${task.task_id}`);
  expect(within(table).getByLabelText("Задача не привязана")).toBeVisible();
  expect(within(table).getByRole("link", { name: "Витрина" })).toHaveAttribute("href", expect.stringContaining("/pipelines/run"));
});


it("keeps the first pipeline page and its rows when the viewport height changes", async () => {
  vi.stubGlobal("innerHeight", 900);
  vi.mocked(api).mockResolvedValue({
    items: [{
      namespace,
      id: "run", repository_id: "repo", repository_name: "demo/store",
      configuration_id: "ci", configuration_name: "Build",
      git_ref: "main", status: "success", created_at: "2026-12-04T12:15:00Z",
    }],
    total: 25,
  });
  const reads = () => vi.mocked(api).mock.calls
    .filter(([path]) => path.includes("/pipelines?"))
    .map(([path]) => {
      const params = new URL(path, "http://localhost").searchParams;
      return [params.get("limit"), params.get("offset")];
    });

  mount();
  await screen.findByRole("link", { name: "Build" });
  const initialReads = reads();

  await act(async () => {
    vi.stubGlobal("innerHeight", 610);
    window.dispatchEvent(new Event("resize"));
    await new Promise<void>(resolve => requestAnimationFrame(() => { requestAnimationFrame(() => resolve()); }));
  });
  expect(reads()).toEqual(initialReads);
  expect(initialReads).toEqual([["20", "0"]]);
  expect(screen.getByRole("link", { name: "Build" })).toBeVisible();
});

it("applies the draft once and browser Back restores the whole filter state", async () => {
  mount();
  await screen.findByText("Нет CI-конфигураций.");
  fireEvent.click(screen.getByRole("button", { name: "Фильтры" }));
  const input = screen.getByRole("textbox", { name: "Ветка / тег / коммит" });
  for (const value of ["m", "ma", "mai", "main"])
    fireEvent.change(input, { target: { value } });
  expect(screen.getByTestId("location")).not.toHaveTextContent("git_ref");
  expect(
    vi
      .mocked(api)
      .mock.calls.some(
        ([path]) => path.includes("/pipelines?") && path.includes("git_ref"),
      ),
  ).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "Применить" }));
  await waitFor(() =>
    expect(screen.getByTestId("location")).toHaveTextContent("git_ref=main"),
  );
  expect(screen.getByTestId("location")).toHaveTextContent("view_projects=none");
  fireEvent.click(screen.getByRole("button", { name: "Browser back" }));
  await waitFor(() =>
    expect(screen.getByTestId("location")).not.toHaveTextContent("git_ref"),
  );
});

it("keeps an invalid period in the form without replacing results or issuing a list request", async () => {
  mount();
  fireEvent.click(screen.getByRole("button", { name: "Фильтры" }));
  fireEvent.change(screen.getByLabelText("Дата начала"), {
    target: { value: "2026-10-12" },
  });
  fireEvent.change(screen.getByLabelText("Дата окончания"), {
    target: { value: "2026-10-10" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Применить" }));
  expect(await screen.findByRole("alert")).toHaveTextContent(
    "Дата начала позже даты окончания",
  );
  expect(screen.getByRole("dialog")).toBeInTheDocument();
  expect(screen.getByTestId("location")).not.toHaveTextContent("since=");
});

it("distinguishes no matches and resets only filter parameters", async () => {
  mount(false, "&status=queued");
  expect(
    await screen.findByText("По выбранным фильтрам ничего не найдено."),
  ).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Сбросить фильтры" }));
  await waitFor(() =>
    expect(screen.getByTestId("location")).not.toHaveTextContent("status="),
  );
  expect(screen.getByTestId("location")).toHaveTextContent(
    namespace.namespace_id,
  );
  expect(screen.getByTestId("location")).toHaveTextContent("view_projects=none");
});

it("validates native calendar values committed directly by the browser at submit", async () => {
  mount();
  fireEvent.click(screen.getByRole("button", { name: "Фильтры" }));
  const since = screen.getByLabelText("Дата начала") as HTMLInputElement;
  const until = screen.getByLabelText("Дата окончания") as HTMLInputElement;
  since.value = "2026-10-12";
  until.value = "2026-10-10";
  fireEvent.click(screen.getByRole("button", { name: "Применить" }));
  expect(await screen.findByRole("alert")).toHaveTextContent(
    "Дата начала позже даты окончания",
  );
  expect(since).toHaveValue("2026-10-12");
  expect(screen.getByTestId("location")).not.toHaveTextContent("since=");
});

it("links a deployment to its exact environment and keeps the pipeline as a separate action", async () => {
  vi.mocked(api).mockImplementation(async (path) =>
    path.includes("/deployments?")
      ? {
          total: 1,
          items: [
            {
              namespace,
              id: "deployment",
              repository_id: "repo",
              repository_name: "project/api",
              configuration_id: "config",
              configuration_name: "Build",
              status: "success",
              git_ref: "main",
              created_at: "2026-10-10T00:00:00Z",
              environment_id: "environment",
              environment_name: "Production",
              approval_state: "approved",
              pipeline_id: "pipeline",
            },
          ],
        }
      : { items: [], total: 0 },
  );
  mount(true);
  const target = await screen.findByRole("link", { name: "Деплой #deployme" });
  expect(target).toHaveClass("base-text-link");
  expect(target.querySelector("a,button")).toBeNull();
  expect(target.getAttribute("href")).toContain(
    "/delivery-configs/config/environments?environment_id=environment&deployment_id=deployment",
  );
  expect(
    screen.getByRole("link", { name: "Пайплайн" }).getAttribute("href"),
  ).toContain("/pipelines/pipeline");
});

it("overview preview requests five rows and omits filters and pagination", async () => {
  mount(false, "&status=failed&offset=50", true);
  await waitFor(() =>
    expect(
      vi
        .mocked(api)
        .mock.calls.some(([path]) =>
          path.endsWith("/pipelines?limit=5&offset=0&view_projects=none"),
        ),
    ).toBe(true),
  );
  expect(
    screen.queryByRole("button", { name: /Фильтры/ }),
  ).not.toBeInTheDocument();
  expect(
    screen.queryByRole("button", { name: "Далее" }),
  ).not.toBeInTheDocument();
});

it("replaces an expired page in history and keeps the execution filters", async () => {
  vi.mocked(api).mockImplementation(async (path) => {
    const offset = Number(new URL(path, "http://localhost").searchParams.get("offset"));
    return {
      total: 24,
      items: path.includes("/pipelines?") && offset < 24 ? [{
        namespace,
        id: `run-${offset}`,
        repository_id: "repo",
        repository_name: "project/api",
        configuration_id: "config",
        configuration_name: "Build",
        status: "success",
        git_ref: "main",
        created_at: "2026-10-10T00:00:00Z",
      }] : [],
    };
  });
  mount(false, "&status=success&offset=999", false, true, initial + "&git_ref=previous");
  await screen.findByRole("link", { name: "Build" });
  const location = screen.getByTestId("location");
  expect(location).toHaveTextContent("status=success");
  expect(location).toHaveTextContent("offset=23");
  expect(screen.getByRole("navigation", { name: "Страницы пайплайнов" })).toHaveTextContent("Найдено 24");
  fireEvent.click(screen.getByRole("button", { name: "Browser back" }));
  await waitFor(() => expect(location).toHaveTextContent("git_ref=previous"));
});

it.each([
  { status: 403, scoped: true, retained: false },
  { status: 503, scoped: true, retained: false },
  { status: 503, scoped: false, retained: true },
])(
  "handles refresh failure $status with scoped selection $scoped",
  async ({ status, scoped, retained }) => {
    let fail = false;
    vi.mocked(api).mockImplementation(async (path) => {
      if (path.includes("/pipelines?")) {
        if (fail)
          throw new ApiError({ kind: "api", status, message: "unavailable" });
        return {
          total: 1,
          items: [
            {
              namespace,
              id: "run",
              repository_id: "repo",
              repository_name: "project/api",
              configuration_id: "config",
              configuration_name: "Build",
              status: "success",
              git_ref: "main",
              created_at: "2026-10-10T00:00:00Z",
              pipeline_id: "run",
            },
          ],
        };
      }
      return { items: [], total: 0 };
    });
    mount(false, "", false, scoped);
    await screen.findByRole("link", { name: "Build" });
    fail = true;
    fireEvent.click(screen.getByRole("button", { name: "Обновить" }));
    await screen.findByRole("alert");
    expect(!!screen.queryByRole("link", { name: "Build" })).toBe(
      retained,
    );
  },
);
