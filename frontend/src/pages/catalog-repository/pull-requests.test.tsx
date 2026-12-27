import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { chooseValue } from "../../test/choice";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import { toast } from "@pdlc/ui/ui";
import { CatalogRepositoryPage } from "./index";
import { CatalogPullPage } from "@/pages/catalog-pull";
import type { ChangedFile, PullRequest } from "@/api/types";

const mocks = vi.hoisted(() => ({
  list: vi.fn(),
  detail: vi.fn(),
  refs: vi.fn(),
  comparison: vi.fn(),
  files: vi.fn(),
  commits: vi.fn().mockResolvedValue({items:[],total:0}),
  create: vi.fn(),
  action: vi.fn(),
  refetchList: vi.fn(),
  refetchDetail: vi.fn(),
  refetchRefs: vi.fn(),
  refetchDiff: vi.fn(),
}));

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (
      key: string,
      options?: {
        count?: number;
        total?: number;
        number?: number;
        source?: string;
        target?: string;
        defaultValue?: string;
      },
    ) =>
      options?.count !== undefined
        ? `${key} ${options.count}/${options.total}`
        : options?.number !== undefined
          ? `${key} #${options.number} ${options.source} ${options.target}`
          : (options?.defaultValue ?? key),
    i18n: { language: "en" },
  }),
}));
vi.mock("@/api/hooks", () => ({
  useRepositoryRefs: mocks.refs,
  useRepositoryComparison: mocks.comparison,
  readComparisonFiles: mocks.files,
  listComparisonCommits: mocks.commits,
  usePullReviewContext: () => ({ data: { base_sha: "a".repeat(40), head_sha: "b".repeat(40), merge_base: "a".repeat(40) } }),
}));
vi.mock("@/features/pull-request/queries", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/features/pull-request/queries")>()),
  listPullRequests: mocks.list,
  usePullRequest: mocks.detail,
  useCreatePullRequest: () => ({ mutate: mocks.create, isPending: false }),
  usePullRequestAction: () => ({ mutate: mocks.action, isPending: false }),
  usePullReviewContext: () => ({ data: { base_sha: "a".repeat(40), head_sha: "b".repeat(40), merge_base: "a".repeat(40) } }),
}));
const repository = {id:"platform-id", public_name:"platform", storage_name:"private-storage-id", kind:"hosted", ready:true, state:"active", namespace:null};
function makeClient() {const client = new QueryClient({defaultOptions:{queries:{retry:false}}}); client.setQueryData(["catalog-repository",undefined,undefined,"platform-id"], repository); return client;}
vi.mock("@/api/client", async (original) => ({
  ...await original<typeof import("@/api/client")>(),
  api: vi.fn(async (path: string) => path === "/catalog/repositories/platform-id" ? repository : path.endsWith("/tasks") ? [] : ({ task: { tracker_instance_id: "tracker-id", task_id: "task-id" } })),
}));
vi.mock("@/api/auth", () => ({
  sessionRevision: () => 0,
  currentSession: () => ({ username: "reviewer" }),
}));
vi.mock("@pdlc/ui/ui", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@pdlc/ui/ui")>()),
  usePlatformServices: () => ({services:[]}),
  ...(await (() => ({ toast: { success: vi.fn(), error: vi.fn() } }))()),
}));

function pullRequest(
  number: number,
  status: PullRequest["status"] = "open",
): PullRequest {
  return {
    id: `pr-${number}`,
    repository_name: "platform",
    number,
    title: `Change ${number}`,
    description: "",
    source_branch: `feature/${number}`,
    target_branch: "main",
    status,
    created_by: "reviewer",
    created_at: "2026-09-19T00:00:00Z",
    updated_at: "2026-09-19T00:00:00Z",
    merged_at: null,
    merge_commit_sha: null,
  };
}

function setup(
  pullRequests: PullRequest[],
  path = "/catalog/repositories/platform-id?tab=pulls",
  options: {
    list?: Error;
    detail?: Error;
    diff?: Error;
    comparison?: unknown;
    files?: ChangedFile[];
  } = {},
) {
  vi.stubGlobal('innerHeight', 1640);
  mocks.list.mockImplementation(
    (
      _repo: string,
      query: {
        limit?: number;
        offset?: number;
        status?: PullRequest["status"];
        search?: string;
      } = {},
    ) => {
      const search = query.search?.toLocaleLowerCase() ?? "";
      const filtered = [...pullRequests]
        .sort((left, right) => right.number - left.number)
        .filter(
          (pr) =>
            (!query.status || pr.status === query.status) &&
            (!search ||
              [
                String(pr.number),
                pr.title,
                pr.source_branch,
                pr.target_branch,
                pr.created_by,
              ].some((value) => value.toLocaleLowerCase().includes(search))),
        );
      const offset = query.offset ?? 0;
      const limit = query.limit ?? 20;
      if (options.list) return Promise.reject(options.list);
      return Promise.resolve({
        items: filtered.slice(offset, offset + limit),
        total: filtered.length,
        limit,
        offset,
      });
    },
  );
  mocks.detail.mockImplementation((_repo: string, number: number) => ({
    isPending: false,
    isError: Boolean(options.detail),
    data: options.detail
      ? undefined
      : pullRequests.find((pr) => pr.number === number),
    isLoading: false,
    error: options.detail ?? null,
    refetch: mocks.refetchDetail,
  }));
  mocks.refs.mockReturnValue({
    data: {
      items: [
        { name: "main", kind: "branch", sha: "abc", target: "" },
        { name: "feature/1", kind: "branch", sha: "def", target: "" },
      ],
      total: 2,
    },
    isLoading: false,
    error: null,
    refetch: mocks.refetchRefs,
  });
  const files = options.files ?? [];
  mocks.files.mockResolvedValue({ items: files.map((file) => ({ ...file, id: file.path })), total: files.length });
  mocks.comparison.mockReturnValue({
    data: options.comparison ?? null,
    isLoading: false,
    isError: Boolean(options.diff),
    error: options.diff ?? null,
    refetch: mocks.refetchDiff,
  });
  render(
    <QueryClientProvider client={makeClient()}>
    <MemoryRouter initialEntries={[path]}>
      <LocationProbe />
      <Routes>
        <Route
          path="/catalog/repositories/:id"
          element={<CatalogRepositoryPage />}
        />
        <Route
          path="/catalog/repositories/:id/pulls/:number"
          element={<CatalogPullPage />}
        />
      </Routes>
    </MemoryRouter>
    </QueryClientProvider>,
  );
}

function LocationProbe() {
  const location = useLocation();
  return <div data-testid="location">{location.search}</div>;
}

afterEach(() => {
  vi.clearAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("pull request workflow", () => {
  it("loads compact server pages and keeps search and page state in the URL", async () => {
    setup(Array.from({ length: 21 }, (_, index) => pullRequest(index + 1)));
    expect(await screen.findAllByRole("link", { name: /^#\d+ Change/ })).toHaveLength(
      20,
    );
    expect(screen.getByText("pulls.shown 20/21")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "pulls.next" }));
    expect(await screen.findByRole("link", { name: "#1 Change 1" })).toBeInTheDocument();
    expect(screen.getAllByRole("link", { name: /^#\d+ Change/ })).toHaveLength(1);
    expect(screen.getByTestId("location")).toHaveTextContent("pull_offset=20");
    expect(mocks.list).toHaveBeenLastCalledWith(
      "platform-id",
      expect.objectContaining({ limit: 20, offset: 20 }),
      expect.any(AbortSignal),
    );
    fireEvent.change(screen.getByRole("searchbox", { name: "pulls.search" }), {
      target: { value: "feature/7" },
    });
    expect(
      await screen.findByRole("link", { name: "#7 Change 7" }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("location")).toHaveTextContent("pull_search=feature%2F7");
    expect(screen.getByText("Page 1 of 1")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "pulls.next" })).toBeDisabled();
    fireEvent.change(screen.getByRole("searchbox", { name: "pulls.search" }), {
      target: { value: "missing" },
    });
    expect(await screen.findByText("pulls.noMatches")).toBeInTheDocument();
  });

  it("requests a server status filter and resets pagination", async () => {
    setup(
      [
        ...Array.from({ length: 20 }, (_, index) => pullRequest(index + 1)),
        pullRequest(21, "closed"),
      ],
      "/catalog/repositories/platform-id?tab=pulls&pull_offset=20",
    );
    await chooseValue(screen.getByLabelText("pulls.statusFilter"), "closed");
    expect(
      await screen.findByRole("link", { name: "#21 Change 21" }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("location")).toHaveTextContent("pull_status=closed");
    expect(mocks.list).toHaveBeenLastCalledWith(
      "platform-id",
      expect.objectContaining({ offset: 0, status: "closed" }),
      expect.any(AbortSignal),
    );
    expect(screen.getByText("Page 1 of 1")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "pulls.next" })).toBeDisabled();
  });

  it("requires distinct, user-entered branches and closes the form only after create succeeds", async () => {
    setup([]);
    fireEvent.click(screen.getByRole("button", { name: "pulls.create" }));
    const form = screen.getByRole("form", { name: "pulls.create" });
    expect(mocks.refs).toHaveBeenCalledWith("platform", {
      kind: "branch",
      limit: 50,
      search: "",
    });
    expect(
      screen.getByRole("combobox", { name: "pulls.sourceBranch" }),
    ).toHaveValue("");
    expect(
      screen.getByRole("combobox", { name: "pulls.targetBranch" }),
    ).toHaveValue("");
    fireEvent.change(
      screen.getByRole("textbox", { name: "pulls.titleField" }),
      { target: { value: "  Add cache  " } },
    );
    fireEvent.change(
      screen.getByRole("combobox", { name: "pulls.sourceBranch" }),
      {
        target: { value: "main" },
      },
    );
    fireEvent.change(
      screen.getByRole("combobox", { name: "pulls.targetBranch" }),
      {
        target: { value: "main" },
      },
    );
    expect(screen.getByRole("alert")).toHaveTextContent(
      "pulls.branchesMustDiffer",
    );
    expect(
      within(form).getByRole("button", { name: "pulls.create" }),
    ).toBeDisabled();
    fireEvent.change(
      screen.getByRole("combobox", { name: "pulls.sourceBranch" }),
      {
        target: { value: " feature/1 " },
      },
    );
    fireEvent.change(screen.getByRole("textbox", { name: /Задача/ }), { target: { value: "PROJECT-123" } });
    fireEvent.submit(form);
    await waitFor(() => expect(mocks.create).toHaveBeenCalled());
    expect(mocks.create).toHaveBeenCalledWith(
      expect.objectContaining({
        title: "Add cache",
        source_branch: "feature/1",
        target_branch: "main",
      }),
      expect.any(Object),
    );
    expect(form).toBeInTheDocument();
    act(() => mocks.create.mock.calls[0][1].onSuccess());
    expect(
      screen.queryByRole("form", { name: "pulls.create" }),
    ).not.toBeInTheDocument();
    expect(toast.success).toHaveBeenCalledWith("pulls.created");
  });

  it("offers only branch suggestions and does not create a PR while navigating them", async () => {
    // The real Popper needs a nonzero viewport/anchor in JSDOM.
    const width = vi.spyOn(document.documentElement, "clientWidth", "get").mockReturnValue(1024);
    const height = vi.spyOn(document.documentElement, "clientHeight", "get").mockReturnValue(768);
    const bounds = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      return DOMRect.fromRect(this === document.documentElement || this === document.body
        ? { x: 0, y: 0, width: 1024, height: 768 }
        : { x: 16, y: 16, width: 240, height: 40 });
    });
    try {
      setup([]);
      fireEvent.click(screen.getByRole("button", { name: "pulls.create" }));
      const source = screen.getByRole("combobox", { name: "pulls.sourceBranch" });
      act(() => source.focus());
      const list = await screen.findByRole("listbox");
      expect(within(list).getAllByRole("option").map(option => option.textContent)).toEqual(["main", "feature/1"]);
      fireEvent.keyDown(source, { key: "ArrowDown" });
      expect(mocks.create).not.toHaveBeenCalled();
      fireEvent.keyDown(source, { key: "Enter" });
      expect(source).toHaveValue("main");
      expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
      expect(mocks.create).not.toHaveBeenCalled();
    } finally {
      bounds.mockRestore(); width.mockRestore(); height.mockRestore();
    }
  });

  it("confirms merge with branch context and keeps confirmation open after failure", async () => {
    setup([pullRequest(1)]);
    fireEvent.click(await screen.findByRole("button", { name: "pulls.merge" }));
    const dialog = screen.getByRole("alertdialog");
    expect(dialog).toHaveTextContent(
      "pulls.confirmDescription #1 feature/1 main",
    );
    expect(mocks.action).not.toHaveBeenCalled();
    fireEvent.click(
      within(dialog).getByRole("button", { name: "pulls.merge" }),
    );
    expect(mocks.action).toHaveBeenCalledWith(
      { number: 1, action: "merge" },
      expect.any(Object),
    );
    act(() =>
      mocks.action.mock.calls[0][1].onError(new Error("Pipeline required")),
    );
    expect(dialog).toBeInTheDocument();
    expect(toast.error).toHaveBeenCalledWith("Pipeline required");
    act(() => mocks.action.mock.calls[0][1].onSuccess());
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it("places PR actions in a named shared rail after the primary", () => {
    setup([pullRequest(1)], "/catalog/repositories/platform-id/pulls/1");
    const rail = screen.getByRole("complementary", { name: "Действия PR" });
    const split = rail.parentElement!;
    expect(split).toHaveClass("page-split", "items-start");
    expect(split.lastElementChild).toBe(rail);
    expect(
      screen.getByRole("link", {name: "feature/1"}),
    ).toBeInTheDocument();
    expect(
      within(rail).getByRole("button", { name: "pulls.close" }),
    ).toBeInTheDocument();
  });

  it("keeps the inline diff a full working area without an actions rail", () => {
    setup([pullRequest(1)], "/catalog/repositories/platform-id/pulls/1?view=files");
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
    expect(document.querySelector(".page-split")).not.toBeInTheDocument();
  });

  it.each(["pulls.close", "pulls.merge"])(
    "returns focus after dismissing %s without mutation",
    async (label) => {
      setup([pullRequest(1)], "/catalog/repositories/platform-id/pulls/1");
      const trigger = screen.getByRole("button", { name: label });
      expect(trigger).toHaveAttribute("data-size", "default");
      trigger.focus();
      fireEvent.click(trigger);
      expect(screen.getByRole("alertdialog")).toBeInTheDocument();
      fireEvent.keyDown(document, { key: "Escape" });
      await waitFor(() =>
        expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument(),
      );
      await waitFor(() => expect(trigger).toHaveFocus());
      expect(mocks.action).not.toHaveBeenCalled();
    },
  );

  it("requires confirmation before closing from the detail page", () => {
    setup([pullRequest(1)], "/catalog/repositories/platform-id/pulls/1");
    fireEvent.click(screen.getByRole("button", { name: "pulls.close" }));
    expect(mocks.action).not.toHaveBeenCalled();
    expect(
      within(screen.getByRole("alertdialog")).getByRole("button", {
        name: "pulls.close",
      }),
    ).toHaveClass("text-destructive-foreground");
    expect(
      within(screen.getByRole("alertdialog")).getByRole("button", {
        name: "pulls.close",
      }),
    ).not.toHaveClass("text-white");
    fireEvent.click(
      within(screen.getByRole("alertdialog")).getByRole("button", {
        name: "pulls.close",
      }),
    );
    expect(mocks.action).toHaveBeenCalledWith(
      { number: 1, action: "close" },
      expect.any(Object),
    );
  });

  it("keeps manual branch entry available when ref suggestions fail", () => {
    mocks.list.mockResolvedValue({items: [], total: 0});
    mocks.refs.mockReturnValue({
      data: undefined,
      isLoading: false,
      error: new Error("Unavailable"),
      refetch: mocks.refetchRefs,
    });
    render(
      <QueryClientProvider client={makeClient()}>
      <MemoryRouter initialEntries={["/catalog/repositories/platform-id?tab=pulls"]}>
        <Routes>
          <Route
            path="/catalog/repositories/:id"
            element={<CatalogRepositoryPage />}
          />
        </Routes>
      </MemoryRouter>
      </QueryClientProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: "pulls.create" }));
    expect(screen.getByRole("alert")).toHaveTextContent(
      "pulls.refsUnavailable",
    );
    expect(
      screen.getByRole("combobox", { name: "pulls.sourceBranch" }),
    ).not.toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "common.retry" }));
    expect(mocks.refetchRefs).toHaveBeenCalled();
  });

  it("distinguishes a detail load error from a missing pull request and retries", () => {
    setup([], "/catalog/repositories/platform-id/pulls/1", {
      detail: new Error("Unavailable"),
    });
    expect(screen.getByRole("alert")).toHaveTextContent("Could not load data.");
    expect(screen.queryByText("Unavailable")).not.toBeInTheDocument();
    expect(screen.queryByText("pulls.notFound")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(mocks.refetchDetail).toHaveBeenCalled();
  });

  it("retries a failed diff request without losing the pull request context", () => {
    setup([pullRequest(1)], "/catalog/repositories/platform-id/pulls/1?view=files", {
      diff: new Error("Diff unavailable"),
    });
    expect(screen.getByRole("alert")).toHaveTextContent("Diff unavailable");
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(mocks.refetchDiff).toHaveBeenCalled();
    expect(screen.getByRole("link", { name: "Pull requests · platform" })).toHaveAttribute(
      "href",
      "/catalog/repositories/platform-id?tab=pulls",
    );
  });

  it.each(["open", "merged"] as const)("loads the %s PR diff using the exact review SHA", async (status) => {
    const pr = pullRequest(1, status);
    if (status === "merged") pr.merge_commit_sha = "c".repeat(40);
    setup([pr], "/catalog/repositories/platform-id/pulls/1?view=files", {
      comparison: {
        head: "b".repeat(40),
        merge_base: "a".repeat(40),
        patch: "+actual branch change",
        patch_truncated: false,
        total: 2,
        additions: 1,
        deletions: 0,
        has_text: true,
      },
      files: [
        {
          path: "source.txt",
          status: "modified",
          additions: 1,
          deletions: 0,
          binary: false,
        },
        {
          path: "removed.txt",
          status: "deleted",
          additions: 0,
          deletions: 1,
          binary: false,
        },
      ],
    });
    expect(mocks.comparison).toHaveBeenCalledWith(
      "platform",
      "a".repeat(40),
      "b".repeat(40),
    );
    expect(await screen.findByRole("link", { name: "source.txt" })).toHaveAttribute("href", `/catalog/repositories/platform-id?ref=${"b".repeat(40)}&file=source.txt`);
    expect(screen.getByRole("link", { name: "removed.txt" })).toHaveAttribute("href", `/catalog/repositories/platform-id?ref=${"a".repeat(40)}&file=removed.txt`);
    expect(screen.getByLabelText("compare.patch")).toHaveTextContent(
      "+actual branch change",
    );
  });

  it("labels binary changes instead of presenting invented line counts", async () => {
    setup([pullRequest(1)], "/catalog/repositories/platform-id/pulls/1?view=files", {
      comparison: {
        head: "b".repeat(40),
        merge_base: "a".repeat(40),
        patch: "+bounded change",
        patch_truncated: true,
        total: 1,
        additions: 0,
        deletions: 0,
        has_text: false,
      },
      files: [
        {
          path: "assets/screenshot.png",
          status: "modified",
          additions: 0,
          deletions: 0,
          binary: true,
        },
      ],
    });

    const file = (await screen.findByText("assets/screenshot.png")).closest("li");
    expect(file).toHaveTextContent("compare.binaryFile");
    expect(screen.queryByText("+0")).not.toBeInTheDocument();
    expect(screen.queryByText("−0")).not.toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent(
      "compare.patchTruncated",
    );
    expect(screen.getByLabelText("compare.patch")).toHaveAttribute(
      "tabindex",
      "0",
    );
  });
});
