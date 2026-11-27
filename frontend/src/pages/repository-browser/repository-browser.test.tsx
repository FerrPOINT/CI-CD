import { ApiError } from "@/api/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { toast } from "@pdlc/ui/ui";
import { RepositoryBrowserPage } from "./index";

const mocks = vi.hoisted(() => ({
  refs: vi.fn(),
  commits: vi.fn(),
  tree: vi.fn(),
  blob: vi.fn(),
  tags: vi.fn(),
  releases: vi.fn(),
  refetchRefs: vi.fn(),
  refetchCommits: vi.fn(),
  refetchTree: vi.fn(),
  refetchBlob: vi.fn(),
  refetchTags: vi.fn(),
  createRelease: vi.fn(),
  deleteRelease: vi.fn(),
  create: vi.fn(),
  remove: vi.fn(),
}));

vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
vi.mock("@/api/hooks", async () => {
  const { useOffsetResults } = await import("@/shared/lib/offset-results");
  return {
    useRepositoryRefs: mocks.refs,
    listRepositoryCommits: (...args: unknown[]) => readMock(mocks.commits, args),
    listRepositoryTree: (...args: unknown[]) => readPageMock(mocks.tree, args, args[3]),
    listRepositoryRefs: (...args: unknown[]) =>
      readPageMock(mocks.refs, args),
    listRepositoryTags: (...args: unknown[]) => readPageMock(mocks.tags, args),
    useRepositoryBlob: mocks.blob,
    useRepositoryTags: mocks.tags,
    useReleasePages: (repo: string, anchor: number, onOffsetChange: (offset: number) => void) =>
      useOffsetResults({
        key: ["releases", repo],
        anchor,
        onOffsetChange,
        rowHeight: 84,
        measureRows: true,
        retry: false,
        load: async (limit, offset, signal) => {
          const page = mocks.releases(repo, limit, offset, signal);
          if (page.error) throw page.error;
          return { items: page.data.slice(offset, offset + limit), total: page.data.length };
        },
      }),
    useSaveRelease: mocks.createRelease,
    useDeleteRelease: mocks.deleteRelease,
  };
});
vi.mock("@/api/client", async (original) => ({
  ...(await original<typeof import("@/api/client")>()),
  apiRetry: () => false,
}));
vi.mock("@pdlc/ui/ui", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@pdlc/ui/ui")>()),
  ...(await (() => ({ toast: { success: vi.fn(), error: vi.fn() } }))()),
}));

function result<T>(data: T, refetch = vi.fn()) {
  return { data, isLoading: false, error: null, refetch };
}

async function readMock(
  mock: typeof mocks.tree,
  args: unknown[],
) {
  const result = mock(...args);
  if (result.error) throw result.error;
  return result.data;
}

async function readPageMock(mock: typeof mocks.tree, args: unknown[], params = args[1]) {
  const { offset, limit, kind, search } = params as {
    offset: number;
    limit: number;
    kind?: string;
    search: string;
  };
  const page = await readMock(mock, args);
  const rows = page.items.filter((row: { name: string; kind?: string }) =>
    (!kind || row.kind === kind) && row.name.includes(search),
  );
  return { items: rows.slice(offset, offset + limit), total: rows.length };
}

function renderWithQueries(element: React.ReactNode) {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      {element}
    </QueryClientProvider>,
  );
}

function Location() {
  const location = useLocation();
  return (
    <output data-testid="location">
      {location.pathname}
      {location.search}
    </output>
  );
}

function setup(path = "/repositories/demo") {
  renderWithQueries(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route
          path="/repositories/:repo"
          element={
            <>
              <RepositoryBrowserPage />
              <Location />
            </>
          }
        />
      </Routes>
    </MemoryRouter>,
  );
}

function release() {
  return {
    id: "release-1",
    repository_name: "demo",
    tag_name: "v1.0.0",
    name: "Version 1",
    description: "First release",
    prerelease: false,
    created_by: null,
    created_at: "2026-09-19T00:00:00Z",
  };
}

beforeEach(() => {
  vi.stubGlobal("innerHeight", 5280);
  mocks.refs.mockReturnValue(
    result(
      {
        items: [
          { name: "main", kind: "branch", sha: "abc123456", target: "" },
          { name: "v1", kind: "tag", sha: "def123456", target: "" },
        ],
        total: 2,
      },
      mocks.refetchRefs,
    ),
  );
  mocks.tree.mockReturnValue(result({ items: [], total: 0 }, mocks.refetchTree));
  mocks.blob.mockReturnValue(
    result(
      {
        path: "empty.txt",
        sha: "abc123456",
        size: 0,
        content: "",
        binary: false,
        truncated: false,
      },
      mocks.refetchBlob,
    ),
  );
  mocks.commits.mockReturnValue(
    result({ items: [], total: 0 }, mocks.refetchCommits),
  );
  mocks.tags.mockReturnValue(result({ items: [], total: 0 }, mocks.refetchTags));
  mocks.releases.mockReturnValue(result([]));
  mocks.createRelease.mockReturnValue({
    mutate: mocks.create,
    isPending: false,
  });
  mocks.deleteRelease.mockReturnValue({
    mutate: mocks.remove,
    isPending: false,
  });
});

afterEach(() => {
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

describe("RepositoryBrowserPage", () => {
  it("keeps the catalog tab and stable storage identity when browsing embedded history", async () => {
    vi.stubGlobal("innerHeight", 1680);
    renderWithQueries(
      <MemoryRouter
        initialEntries={[
          "/catalog/repositories/repository-id?tab=files&view_projects=none",
        ]}
      >
        <RepositoryBrowserPage
          repositoryName="immutable-storage-name"
          embedded
        />
        <Location />
      </MemoryRouter>,
    );
    await waitFor(() =>
      expect(mocks.tree).toHaveBeenCalledWith(
        "immutable-storage-name",
        "HEAD",
        "",
        { limit: 30, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
    expect(
      screen.queryByRole("link", { name: "navigation.repositories" }),
    ).not.toBeInTheDocument();
    fireEvent.mouseDown(
      screen.getByRole("tab", { name: "repositoryBrowser.commits" }),
      { button: 0, ctrlKey: false },
    );
    expect(screen.getByTestId("location")).toHaveTextContent("tab=files");
    expect(screen.getByTestId("location")).toHaveTextContent("git_tab=commits");
    expect(screen.getByTestId("location")).toHaveTextContent(
      "view_projects=none",
    );
    await waitFor(() =>
      expect(mocks.commits).toHaveBeenCalledWith(
        "immutable-storage-name",
        "HEAD",
        25,
        0,
        expect.any(AbortSignal),
      ),
    );
  });

  it("opens code by default and keeps nested directories and files in the URL", async () => {
    mocks.tree.mockImplementation((_repo: string, _ref: string, dir?: string) => {
      const items = dir === "src"
          ? [
              {
                path: "src/index.tsx",
                name: "index.tsx",
                kind: "blob",
                sha: "def123456",
                size: 12,
              },
            ]
          : [
              {
                path: "src",
                name: "src",
                kind: "tree",
                sha: "abc123456",
                size: null,
              },
            ];
      return result({ items, total: items.length });
    });
    setup();

    expect(
      screen.getByRole("tab", { name: "repositoryBrowser.code" }),
    ).toHaveAttribute("data-state", "active");
    expect(
      screen.getByRole("link", { name: "navigation.repositories" }),
    ).toHaveClass("min-h-10");
    expect(
      screen.getByRole("link", { name: "repositoryBrowser.compareChanges" }),
    ).toHaveClass("h-10");
    expect(
      screen.getByRole("link", { name: "repositoryBrowser.createPullRequest" }),
    ).toHaveClass("h-10");
    const root = screen.getByRole("button", {
      name: "repositoryBrowser.rootDirectory",
    });
    expect(root).toHaveAttribute("type", "button");
    expect(root).toHaveAttribute("aria-current", "page");
    expect(root).toHaveClass("base-breadcrumb-control");
    fireEvent.click(await screen.findByRole("button", { name: "src" }));
    expect(screen.getByTestId("location")).toHaveTextContent("dir=src");
    await waitFor(() =>
      expect(mocks.tree).toHaveBeenLastCalledWith(
        "demo",
        "HEAD",
        "src",
        { limit: 100, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
    fireEvent.click(await screen.findByRole("button", { name: "index.tsx" }));
    expect(screen.getByTestId("location")).toHaveTextContent(
      "file=src%2Findex.tsx",
    );
    expect(mocks.blob).toHaveBeenCalledWith("demo", "HEAD", "src/index.tsx");
    expect(
      screen.getByRole("button", { name: "repositoryBrowser.backToTree" }),
    ).toBeInTheDocument();
  });

  it("opens the last numbered page in the selected folder and resets it for a new search", async () => {
    mocks.tree.mockReturnValue(
      result({
        items: Array.from({ length: 201 }, (_, index) => ({
          path: `src/release-${String(index + 1).padStart(4, "0")}.txt`,
          name: `release-${String(index + 1).padStart(4, "0")}.txt`,
          kind: "blob",
          sha: `sha-${index}`,
          size: index,
        })),
        total: 201,
      }),
    );
    setup("/repositories/demo?dir=src&treeOffset=100&treeSearch=release");

    await waitFor(() =>
      expect(mocks.tree).toHaveBeenLastCalledWith(
        "demo",
        "HEAD",
        "src",
        { limit: 100, offset: 100, search: "release" },
        expect.any(AbortSignal),
      ),
    );
    expect(await screen.findByText("release-0101.txt")).toBeInTheDocument();
    expect(screen.queryByText("release-0201.txt")).not.toBeInTheDocument();

    fireEvent.click(
      await screen.findByRole("button", {
        name: "baseUi.page 3",
      }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent("treeOffset=200");
    expect(screen.getByTestId("location")).toHaveTextContent("dir=src");
    await waitFor(() =>
      expect(mocks.tree).toHaveBeenLastCalledWith(
        "demo",
        "HEAD",
        "src",
        { limit: 100, offset: 200, search: "release" },
        expect.any(AbortSignal),
      ),
    );
    expect(await screen.findByText("release-0201.txt")).toBeVisible();

    fireEvent.change(
      screen.getByRole("searchbox", { name: "repositoryBrowser.searchTree" }),
      { target: { value: "hotfix" } },
    );
    fireEvent.click(
      screen.getByRole("button", { name: "repositoryBrowser.applyTreeSearch" }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent(
      "treeSearch=hotfix",
    );
    expect(screen.getByTestId("location")).not.toHaveTextContent("treeOffset=");
    await waitFor(() =>
      expect(mocks.tree).toHaveBeenLastCalledWith(
        "demo",
        "HEAD",
        "src",
        { limit: 100, offset: 0, search: "hotfix" },
        expect.any(AbortSignal),
      ),
    );
  });

  it("keeps repeated directory names distinct and resets only tree state on explicit breadcrumb actions", async () => {
    setup(
      "/repositories/demo?dir=shared%2Fshared&ref=release&treeOffset=200&treeSearch=needle&source=keep",
    );
    const navigation = screen.getByRole("navigation", {
      name: "repositoryBrowser.code",
    });
    const directories = within(navigation).getAllByRole("button", {
      name: "shared",
    });
    expect(directories).toHaveLength(2);
    expect(directories[1]).toHaveAttribute("aria-current", "page");
    expect(directories[0]).not.toHaveAttribute("aria-current");
    const location = screen.getByTestId("location").textContent;
    const reads = mocks.tree.mock.calls.length;
    directories[1].focus();
    fireEvent.mouseOver(directories[1]);
    expect(screen.getByTestId("location").textContent).toBe(location);
    expect(mocks.tree).toHaveBeenCalledTimes(reads);

    fireEvent.click(directories[1]);
    expect(screen.getByTestId("location")).toHaveTextContent(
      "dir=shared%2Fshared",
    );
    expect(screen.getByTestId("location")).not.toHaveTextContent("treeOffset=");
    expect(screen.getByTestId("location")).not.toHaveTextContent("treeSearch=");
    fireEvent.click(
      within(navigation).getAllByRole("button", { name: "shared" })[0],
    );
    await waitFor(() =>
      expect(mocks.tree).toHaveBeenLastCalledWith(
        "demo",
        "release",
        "shared",
        { limit: 100, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
    fireEvent.click(
      within(navigation).getByRole("button", {
        name: "repositoryBrowser.rootDirectory",
      }),
    );
    await waitFor(() =>
      expect(mocks.tree).toHaveBeenLastCalledWith(
        "demo",
        "release",
        "",
        { limit: 100, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
    expect(screen.getByTestId("location")).toHaveTextContent("source=keep");
    expect(screen.getByTestId("location")).toHaveTextContent("ref=release");
    expect(screen.getByTestId("location")).not.toHaveTextContent("dir=");
  });

  it("opens a deep-linked empty file without a tree request or endless loading state", () => {
    setup("/repositories/demo?file=src%2Fempty.txt&ref=refs%2Fheads%2Fmain");

    expect(mocks.tree).not.toHaveBeenCalled();
    expect(mocks.blob).toHaveBeenCalledWith(
      "demo",
      "refs/heads/main",
      "src/empty.txt",
    );
    expect(screen.getByText("repositoryBrowser.emptyFile")).toBeInTheDocument();
    expect(screen.queryByText("common.loading")).not.toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", { name: "repositoryBrowser.backToTree" }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent("dir=src");
    expect(screen.getByTestId("location")).not.toHaveTextContent("file=");
  });

  it("keeps code usable when refs fail, and retries a file error in place", () => {
    mocks.refs.mockReturnValue({
      ...result(undefined, mocks.refetchRefs),
      error: new Error("offline"),
    });
    mocks.blob.mockReturnValue({
      ...result(undefined, mocks.refetchBlob),
      error: new Error("missing"),
    });
    setup("/repositories/demo?file=README.md");

    expect(screen.getAllByRole("alert")[0]).toHaveTextContent(
      "repositoryBrowser.refsUnavailable",
    );
    expect(
      screen.getByText("repositoryBrowser.fileLoadError"),
    ).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole("button", { name: "common.retry" })[1]);
    expect(mocks.refetchBlob).toHaveBeenCalledOnce();
  });

  it("distinguishes binary and truncated file previews", () => {
    mocks.blob.mockReturnValue(
      result({
        path: "image.png",
        sha: "abc123456",
        size: 40,
        content: "",
        binary: true,
        truncated: false,
      }),
    );
    setup("/repositories/demo?file=image.png");
    expect(
      screen.getByText("repositoryBrowser.binaryFile"),
    ).toBeInTheDocument();
  });

  it("warns when the displayed text is truncated", () => {
    mocks.blob.mockReturnValue(
      result({
        path: "large.txt",
        sha: "abc123456",
        size: 600000,
        content: "partial text",
        binary: false,
        truncated: true,
      }),
    );
    setup("/repositories/demo?file=large.txt");
    expect(
      screen
        .getByText("repositoryBrowser.truncatedFile")
        .closest('[role="status"]'),
    ).toBeVisible();
    expect(screen.getByText("partial text")).toBeInTheDocument();
    expect(
      screen.getByLabelText("repositoryBrowser.filePreview"),
    ).toHaveAttribute("tabindex", "0");
    expect(screen.getByText(/585.9 KiB/)).toBeInTheDocument();
  });

  it("retries a tree error without hiding the other tabs", async () => {
    mocks.tree.mockReturnValue({
      ...result(undefined, mocks.refetchTree),
      error: new Error("offline"),
    });
    setup();
    expect(
      await screen.findByText("repositoryBrowser.codeLoadError"),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "common.retry" }));
    await waitFor(() => expect(mocks.tree).toHaveBeenCalledTimes(2));
    expect(
      screen.getByRole("tab", { name: "repositoryBrowser.branches" }),
    ).toBeInTheDocument();
  });

  it("shows only branches in the branch tab and opens the selected ref", async () => {
    setup("/repositories/demo?tab=branches");

    await waitFor(() =>
      expect(mocks.refs).toHaveBeenLastCalledWith(
        "demo",
        { kind: "branch", limit: 100, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
    expect(
      await screen.findByRole("button", { name: "main" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "v1" }),
    ).not.toBeInTheDocument();
    fireEvent.click(await screen.findByRole("button", { name: "main" }));
    expect(screen.getByTestId("location")).toHaveTextContent(
      "ref=refs%2Fheads%2Fmain",
    );
    expect(
      screen.getByRole("tab", { name: "repositoryBrowser.code" }),
    ).toHaveAttribute("data-state", "active");
    await waitFor(() =>
      expect(mocks.tree).toHaveBeenLastCalledWith(
        "demo",
        "refs/heads/main",
        "",
        { limit: 100, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
  });

  it("opens the last branch page by number and resets the page for a new search", async () => {
    mocks.refs.mockReturnValue(
      result({
        items: Array.from({ length: 201 }, (_, index) => ({
          name: `release/${String(index + 1).padStart(3, "0")}`,
          kind: "branch",
          sha: `sha-${index}`,
          target: "",
        })),
        total: 201,
      }),
    );
    setup("/repositories/demo?tab=branches&refOffset=100&refSearch=release");

    await waitFor(() =>
      expect(mocks.refs).toHaveBeenLastCalledWith(
        "demo",
        { kind: "branch", limit: 100, offset: 100, search: "release" },
        expect.any(AbortSignal),
      ),
    );
    expect(
      await screen.findByRole("button", { name: "release/101" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "release/201" }),
    ).not.toBeInTheDocument();
    fireEvent.click(
      await screen.findByRole("button", {
        name: "baseUi.page 3",
      }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent("refOffset=200");
    await waitFor(() =>
      expect(mocks.refs).toHaveBeenLastCalledWith(
        "demo",
        { kind: "branch", limit: 100, offset: 200, search: "release" },
        expect.any(AbortSignal),
      ),
    );
    expect(await screen.findByRole("button", { name: "release/201" })).toBeVisible();

    fireEvent.change(
      screen.getByRole("searchbox", { name: "repositoryBrowser.searchRefs" }),
      { target: { value: "hotfix" } },
    );
    fireEvent.click(
      screen.getByRole("button", { name: "repositoryBrowser.applyRefSearch" }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent(
      "refSearch=hotfix",
    );
    expect(screen.getByTestId("location")).not.toHaveTextContent("refOffset=");
  });

  it("uses bounded ref suggestions and opens a manually entered revision", () => {
    setup();
    expect(mocks.refs).toHaveBeenLastCalledWith("demo", {
      limit: 50,
      search: "",
    });
    fireEvent.change(screen.getByLabelText("repositoryBrowser.gitRef"), {
      target: { value: "refs/tags/v2" },
    });
    fireEvent.click(
      screen.getByRole("button", { name: "repositoryBrowser.applyRef" }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent(
      "ref=refs%2Ftags%2Fv2",
    );
  });

  it("pages tags and opens the selected tag in the code tab", async () => {
    mocks.tags.mockReturnValue(
      result({ items: [{ name: "v2.0.0", sha: "abc123456", message: "Version 2" }], total: 1 }),
    );
    setup("/repositories/demo?tab=tags");
    await waitFor(() =>
      expect(mocks.tags).toHaveBeenLastCalledWith(
        "demo",
        { limit: 100, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
    fireEvent.click(await screen.findByRole("button", { name: "v2.0.0" }));
    expect(screen.getByTestId("location")).toHaveTextContent(
      "ref=refs%2Ftags%2Fv2.0.0",
    );
    expect(
      screen.getByRole("tab", { name: "repositoryBrowser.code" }),
    ).toHaveAttribute("data-state", "active");
  });

  it("isolates commits and tags errors from the code tab", async () => {
    vi.stubGlobal("innerHeight", 1680);
    mocks.commits.mockReturnValue({
      ...result(undefined, mocks.refetchCommits),
      error: new Error("offline"),
    });
    mocks.tags.mockReturnValue({
      ...result(undefined, mocks.refetchTags),
      error: new Error("offline"),
    });
    setup();

    fireEvent.mouseDown(
      screen.getByRole("tab", { name: "repositoryBrowser.commits" }),
      { button: 0 },
    );
    expect(screen.getByTestId("location")).toHaveTextContent("tab=commits");
    expect(
      screen.getByRole("tab", { name: "repositoryBrowser.commits" }),
    ).toHaveAttribute("data-state", "active");
    expect(
      await screen.findByText("repositoryBrowser.commitsLoadError"),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(mocks.commits).toHaveBeenCalledWith(
        "demo",
        "HEAD",
        25,
        0,
        expect.any(AbortSignal),
      ),
    );
    fireEvent.mouseDown(
      screen.getByRole("tab", { name: "repositoryBrowser.tags" }),
      { button: 0 },
    );
    expect(
      await screen.findByText("repositoryBrowser.tagsLoadError"),
    ).toBeInTheDocument();
    fireEvent.mouseDown(
      screen.getByRole("tab", { name: "repositoryBrowser.code" }),
      { button: 0 },
    );
    expect(
      await screen.findByText("repositoryBrowser.emptyTree"),
    ).toBeInTheDocument();
  });

  it("falls back to the first commit page when the URL offset exceeds the API range", async () => {
    vi.stubGlobal("innerHeight", 1680);
    mocks.commits.mockReturnValue(result({ items: [], total: 0 }, mocks.refetchCommits));
    setup("/repositories/demo?tab=commits&commitOffset=9007199254740991");

    await waitFor(() =>
      expect(mocks.commits).toHaveBeenLastCalledWith(
        "demo",
        "HEAD",
        25,
        0,
        expect.any(AbortSignal),
      ),
    );
  });

  it("opens commit history beyond the first 50 rows and keeps the page in the URL", async () => {
    vi.stubGlobal("innerHeight", 1680);
    const commits = Array.from({ length: 51 }, (_, index) => ({
      sha: String(index + 1).padStart(40, "0"),
      short_sha: String(index + 1).padStart(7, "0"),
      author: "Reviewer",
      email: "reviewer@example.test",
      message: `Commit ${index + 1}`,
      date: "2026-09-22T12:00:00Z",
    }));
    mocks.commits.mockImplementation(
      (_repo: string, _ref: string, limit: number, offset: number) =>
        result({ items: commits.slice(offset, offset + limit), total: commits.length }, mocks.refetchCommits),
    );
    setup("/repositories/demo?tab=commits");

    expect(await screen.findByText("Commit 1")).toBeInTheDocument();
    expect(screen.queryByText("Commit 51")).not.toBeInTheDocument();
    fireEvent.click(
      await screen.findByRole("button", {
        name: "repositoryBrowser.nextCommits",
      }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent(
      "tab=commits&commitOffset=25",
    );
    await waitFor(() =>
      expect(mocks.commits).toHaveBeenLastCalledWith(
        "demo",
        "HEAD",
        25,
        25,
        expect.any(AbortSignal),
      ),
    );
    expect(await screen.findByText("Commit 50")).toBeInTheDocument();
    fireEvent.click(
      await screen.findByRole("button", {
        name: "baseUi.page 3",
      }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent(
      "tab=commits&commitOffset=50",
    );
    await waitFor(() =>
      expect(mocks.commits).toHaveBeenLastCalledWith(
        "demo",
        "HEAD",
        25,
        50,
        expect.any(AbortSignal),
      ),
    );
    expect(await screen.findByText("Commit 51")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "repositoryBrowser.previousCommits" }),
    ).toBeEnabled();
    expect(
      await screen.findByRole("button", {
        name: "repositoryBrowser.nextCommits",
      }),
    ).toBeDisabled();
  });

  it("retries a failed older commit page or returns to the loaded range", async () => {
    vi.stubGlobal("innerHeight", 1680);
    mocks.commits.mockReturnValue({
      ...result(undefined, mocks.refetchCommits),
      error: new Error("offline"),
    });
    setup("/repositories/demo?tab=commits&commitOffset=25");

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "repositoryBrowser.commitsLoadError",
    );
    fireEvent.click(screen.getByRole("button", { name: "common.retry" }));
    await waitFor(() => expect(mocks.commits).toHaveBeenCalledTimes(2));
    fireEvent.click(
      screen.getByRole("button", { name: "repositoryBrowser.previousCommits" }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent("?tab=commits");
    expect(screen.getByTestId("location")).not.toHaveTextContent(
      "commitOffset",
    );
  });

  it("opens the last release page by its number", async () => {
    vi.stubGlobal("innerHeight", 720);
    mocks.releases.mockReturnValue(result(Array.from({ length: 17 }, (_, index) => ({
      ...release(),
      id: "release-" + index,
      tag_name: "v" + index,
      name: "Release " + index,
    }))));
    setup("/repositories/demo?tab=releases");
    expect(await screen.findByText("Release 0")).toBeInTheDocument();
    const navigation = screen.getByRole("navigation", { name: "releases.pages" });
    fireEvent.click(within(navigation).getByRole("button", { name: "baseUi.page 3" }));
    expect(await screen.findByText("Release 16")).toBeInTheDocument();
    expect(screen.queryByText("Release 0")).not.toBeInTheDocument();
    expect(mocks.releases).toHaveBeenLastCalledWith("demo", 7, 14, expect.anything());
  });

  it("preserves the form when the server detects a duplicate outside the loaded list", async () => {
    mocks.releases.mockReturnValue(result([{ ...release(), tag_name: "v3.0.0" }]));
    mocks.tags.mockReturnValue(
      result({ items: [{ name: "v1.0.0", sha: "abc123456", message: "" }], total: 1 }),
    );
    setup("/repositories/demo?tab=releases");
    expect(mocks.tags).toHaveBeenLastCalledWith("demo", {
      limit: 50,
      search: "",
    });
    const action = screen.getByRole("button", { name: "releases.create" });
    await waitFor(() => expect(action).toBeEnabled());
    fireEvent.click(action);
    const form = screen.getByRole("form", { name: "releases.create" });
    const tag = screen.getByLabelText("releases.tag");

    fireEvent.change(tag, { target: { value: "   " } });
    fireEvent.submit(form);
    expect(screen.getByText("releases.tagRequired")).toBeInTheDocument();
    fireEvent.change(tag, { target: { value: " v1.0.0 " } });
    fireEvent.submit(form);
    expect(mocks.create.mock.calls[0][0].tag_name).toBe("v1.0.0");
    act(() => mocks.create.mock.calls[0][1].onError(
      new ApiError({ kind: "api", status: 409, message: "release_tag_already_exists" }),
    ));
    expect(screen.getByText("releases.alreadyExists")).toBeInTheDocument();

    fireEvent.change(tag, { target: { value: " v2.0.0 " } });
    fireEvent.submit(form);
    expect(mocks.create).toHaveBeenCalledWith(
      {
        tag_name: "v2.0.0",
        name: "v2.0.0",
        description: "",
        prerelease: false,
      },
      { onSuccess: expect.any(Function), onError: expect.any(Function) },
    );
    act(() => mocks.create.mock.calls[1][1].onError(new Error("Unavailable")));
    expect(form).toBeInTheDocument();
    expect(toast.error).toHaveBeenCalledWith("Unavailable");
    act(() => mocks.create.mock.calls[1][1].onSuccess());
    expect(
      screen.queryByRole("form", { name: "releases.create" }),
    ).not.toBeInTheDocument();
    expect(toast.success).toHaveBeenCalledWith("releases.created");
  });

  it("edits existing release metadata without changing its tag", async () => {
    mocks.releases.mockReturnValue(result([release()]));
    setup("/repositories/demo?tab=releases");
    fireEvent.click(
      await screen.findByRole("button", { name: "releases.edit v1.0.0" }),
    );
    const form = screen.getByRole("form", { name: "releases.edit" });
    expect(screen.getByLabelText("releases.tag")).toHaveAttribute("readonly");
    expect(mocks.createRelease).toHaveBeenLastCalledWith("demo", "v1.0.0");
    expect(screen.getByLabelText("releases.name")).toHaveValue("Version 1");
    fireEvent.change(screen.getByLabelText("releases.name"), {
      target: { value: "Version 1 updated" },
    });
    fireEvent.submit(form);
    expect(mocks.create).toHaveBeenCalledWith(
      {
        tag_name: "v1.0.0",
        name: "Version 1 updated",
        description: "First release",
        prerelease: false,
      },
      { onSuccess: expect.any(Function), onError: expect.any(Function) },
    );
    act(() => mocks.create.mock.calls[0][1].onSuccess());
    expect(toast.success).toHaveBeenCalledWith("releases.updated");
  });

  it("keeps delete confirmation open on failure and closes it after success", async () => {
    mocks.releases.mockReturnValue(result([release()]));
    setup("/repositories/demo?tab=releases");
    fireEvent.click(
      await screen.findByRole("button", { name: "releases.deleteAction v1.0.0" }),
    );
    expect(screen.getByRole("alertdialog")).toHaveTextContent("v1.0.0");
    fireEvent.click(screen.getByRole("button", { name: "common.delete" }));
    expect(mocks.remove).toHaveBeenCalledWith("v1.0.0", {
      onSuccess: expect.any(Function),
      onError: expect.any(Function),
    });
    act(() => mocks.remove.mock.calls[0][1].onError(new Error("Unavailable")));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(toast.error).toHaveBeenCalledWith("Unavailable");
    act(() => mocks.remove.mock.calls[0][1].onSuccess());
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(toast.success).toHaveBeenCalledWith("releases.deleted");
  });

  it("blocks creation while the release list is unavailable", async () => {
    mocks.releases.mockReturnValue({
      data: undefined,
      isLoading: false,
      error: new Error("offline"),
    });
    setup("/repositories/demo?tab=releases");
    expect(
      screen.getByRole("button", { name: "releases.create" }),
    ).toBeDisabled();
    expect(
      await screen.findByText("repositoryBrowser.releasesLoadError"),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "common.retry" }));
    await waitFor(() => expect(mocks.releases).toHaveBeenCalledTimes(2));
    expect(mocks.create).not.toHaveBeenCalled();
  });
});
