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
import { CatalogRepositoryPage } from "@/pages/catalog-repository";
const revisionSha = "a".repeat(40);
const catalogRepository = (id: string, name = "demo") => ({id, public_name: name, kind: "hosted", storage_name: "storage", ready: true, state: "active", availability: null, namespace: null});

const mocks = vi.hoisted(() => ({
  refs: vi.fn(),
  revision: vi.fn(),
  commit: vi.fn(),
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
vi.mock("@/api/hooks", () => ({
  useRepositoryRefs: mocks.refs,
  useRepositoryRevision: mocks.revision,
  useRepositoryCommit: mocks.commit,
  listRepositoryCommits: (...args: unknown[]) => readMock(mocks.commits, args),
  listRepositoryTree: (...args: unknown[]) => readPageMock(mocks.tree, args, args[3]),
  listRepositoryRefs: (...args: unknown[]) =>
    readPageMock(mocks.refs, args),
  listRepositoryTags: (...args: unknown[]) => readMock(mocks.tags, args),
  useRepositoryBlob: mocks.blob,
  useRepositoryTags: mocks.tags,
}))
vi.mock('./releases-query', async () => {
  const { useOffsetResults } = await import('@/shared/lib/offset-results');
  return {
    useReleasePages: (repo: string, anchor: number, onOffsetChange: (offset: number) => void) =>
      useOffsetResults({
        key: ['releases', repo],
        anchor,
        onOffsetChange,
        rowHeight: 84,
        load: async (limit, offset, signal) => {
          const rows = await readMock(mocks.releases, [repo, limit, offset, signal]);
          return { items: rows.slice(offset, offset + limit), total: rows.length };
        },
      }),
    useSaveRelease: mocks.createRelease,
    useDeleteRelease: mocks.deleteRelease,
  };
});
vi.mock("@/api/client", async (original) => ({
  ...(await original<typeof import("@/api/client")>()),
  apiRetry: () => false,
  api: vi.fn(async (path: string) => path === "/catalog/repositories/repository-id" ? catalogRepository("repository-id", "immutable-storage-name") : path === "/catalog/repositories/demo-id" ? catalogRepository("demo-id") : {items: [], total: 0}),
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
  const client = new QueryClient({defaultOptions:{queries:{retry:false}}});
  client.setQueryData(["catalog-repository", undefined, undefined, "demo-id"], catalogRepository("demo-id"));
  client.setQueryData(["catalog-repository", undefined, undefined, "repository-id"], catalogRepository("repository-id", "immutable-storage-name"));
  return render(
    <QueryClientProvider client={client}>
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

function setup(path = "/catalog/repositories/demo-id") {
  renderWithQueries(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route
          path="/catalog/repositories/:id"
          element={
            <>
              <CatalogRepositoryPage />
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
  mocks.revision.mockImplementation(() => result({default_branch: "main", commit: {sha: revisionSha, short_sha: revisionSha.slice(0,7), message: "Latest commit", author: "Test", date: "2026-09-19T00:00:00Z"}}));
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

describe("Repository browser", () => {
  it("keeps the catalog tab and stable storage identity when browsing embedded history", async () => {
    vi.stubGlobal("innerHeight", 1680);
    renderWithQueries(
      <MemoryRouter
        initialEntries={[
          "/catalog/repositories/repository-id?view_projects=none",
        ]}
      >
        <Routes><Route path="/catalog/repositories/:id" element={<><CatalogRepositoryPage /><Location /></>} /></Routes>
      </MemoryRouter>,
    );
    await waitFor(() =>
      expect(mocks.tree).toHaveBeenCalledWith(
        "immutable-storage-name",
        revisionSha,
        "",
        { limit: 20, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
    expect(
      screen.queryByRole("link", { name: "navigation.repositories" }),
    ).not.toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("link", { name: "Коммиты" }),
      { button: 0, ctrlKey: false },
    );
    expect(screen.getByTestId("location")).toHaveTextContent("tab=commits");
    expect(screen.getByTestId("location")).not.toHaveTextContent("git_tab");
    expect(screen.getByTestId("location")).toHaveTextContent(
      "view_projects=none",
    );
    await waitFor(() =>
      expect(mocks.commits).toHaveBeenCalledWith(
        "immutable-storage-name",
        revisionSha,
        20,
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
      screen.getByRole("link", { name: "Код" }),
    ).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("link", {name: "Репозитории проекта"})).toBeInTheDocument();
    expect(screen.getByRole("link", {name: "Сравнение"})).toBeInTheDocument();
    expect(screen.getByRole("link", {name: "Pull requests"})).toBeInTheDocument();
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
        revisionSha,
        "src",
        { limit: 20, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
    fireEvent.click(await screen.findByRole("button", { name: "index.tsx" }));
    expect(screen.getByTestId("location")).toHaveTextContent(
      "file=src%2Findex.tsx",
    );
    await screen.findByRole("button", { name: "repositoryBrowser.backToTree" }, { timeout: 5000 });
    expect(mocks.blob).toHaveBeenCalledWith("demo", revisionSha, "src/index.tsx");
    expect(
      screen.getByRole("button", { name: "repositoryBrowser.backToTree" }),
    ).toBeInTheDocument();
  });

  it("opens the last numbered page in the selected folder and resets it for a new search", async () => {
    mocks.tree.mockReturnValue(
      result({
        items: Array.from({ length: 41 }, (_, index) => ({
          path: `src/release-${String(index + 1).padStart(4, "0")}.txt`,
          name: `release-${String(index + 1).padStart(4, "0")}.txt`,
          kind: "blob",
          sha: `sha-${index}`,
          size: index,
        })),
        total: 41,
      }),
    );
    setup("/catalog/repositories/demo-id?dir=src&treeOffset=20&treeSearch=release");

    await waitFor(() =>
      expect(mocks.tree).toHaveBeenLastCalledWith(
        "demo",
        revisionSha,
        "src",
        { limit: 20, offset: 20, search: "release" },
        expect.any(AbortSignal),
      ),
    );
    expect(await screen.findByText("release-0021.txt")).toBeInTheDocument();
    expect(screen.queryByText("release-0041.txt")).not.toBeInTheDocument();

    fireEvent.click(
      await screen.findByRole("button", {
        name: "baseUi.page 3",
      }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent("treeOffset=40");
    expect(screen.getByTestId("location")).toHaveTextContent("dir=src");
    await waitFor(() =>
      expect(mocks.tree).toHaveBeenLastCalledWith(
        "demo",
        revisionSha,
        "src",
        { limit: 20, offset: 40, search: "release" },
        expect.any(AbortSignal),
      ),
    );
    expect(await screen.findByText("release-0041.txt")).toBeVisible();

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
        revisionSha,
        "src",
        { limit: 20, offset: 0, search: "hotfix" },
        expect.any(AbortSignal),
      ),
    );
  });

  it("keeps repeated directory names distinct and resets only tree state on explicit breadcrumb actions", async () => {
    setup(
      "/catalog/repositories/demo-id?dir=shared%2Fshared&ref=release&treeOffset=40&treeSearch=needle&source=keep",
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
        revisionSha,
        "shared",
        { limit: 20, offset: 0, search: "" },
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
        revisionSha,
        "",
        { limit: 20, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
    expect(screen.getByTestId("location")).toHaveTextContent("source=keep");
    expect(screen.getByTestId("location")).toHaveTextContent("ref=release");
    expect(screen.getByTestId("location")).not.toHaveTextContent("dir=");
  });

  it("opens a deep-linked empty file without a tree request or endless loading state", async () => {
    setup("/catalog/repositories/demo-id?file=src%2Fempty.txt&ref=refs%2Fheads%2Fmain");

    await screen.findByText("repositoryBrowser.emptyFile");
    expect(mocks.tree).not.toHaveBeenCalled();
    expect(mocks.blob).toHaveBeenCalledWith(
      "demo",
      revisionSha,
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

  it("shows the access denial and does not request repository contents", async () => {
    mocks.revision.mockReturnValue({
      ...result(undefined),
      error: new ApiError({ kind: "api", status: 403, message: "Forbidden" }),
    });
    setup();
    expect(await screen.findByRole("heading", { name: "errors.forbidden.title" })).toBeVisible();
    expect(mocks.tree).not.toHaveBeenCalled();
    expect(mocks.blob).not.toHaveBeenCalled();
  });

  it("keeps code usable when refs fail, and retries a file error in place", async () => {
    mocks.refs.mockReturnValue({
      ...result(undefined, mocks.refetchRefs),
      error: new Error("offline"),
    });
    mocks.blob.mockReturnValue({
      ...result(undefined, mocks.refetchBlob),
      error: new Error("missing"),
    });
    setup("/catalog/repositories/demo-id?file=README.md");

    await screen.findByText("repositoryBrowser.fileLoadError");
    expect(screen.getAllByRole("alert")[0]).toHaveTextContent(
      "repositoryBrowser.refsUnavailable",
    );
    expect(
      screen.getByText("repositoryBrowser.fileLoadError"),
    ).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole("button", { name: "common.retry" })[1]);
    expect(mocks.refetchBlob).toHaveBeenCalledOnce();
  });

  it("distinguishes binary and truncated file previews", async () => {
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
    setup("/catalog/repositories/demo-id?file=image.png");
    expect(
      await screen.findByText("repositoryBrowser.binaryFile"),
    ).toBeInTheDocument();
  });

  it("opens a commit with its exact code link and parent history", () => {
    const parent = "b".repeat(40);
    mocks.commit.mockReturnValue(result({
      metadata: {
        commit: { sha: revisionSha, short_sha: revisionSha.slice(0, 7), message: "Merge feature", author: "Test", email: "test@example.test", date: "2026-09-19T00:00:00Z" },
        parents: [parent, "c".repeat(40)],
        body: "Detailed commit message",
        body_truncated: false,
      },
      diff: { head: revisionSha, merge_base: parent, total: 0, patch: "", patch_truncated: false, additions: 0, deletions: 0, has_text: false },
    }));
    setup(`/catalog/repositories/demo-id?tab=commits&commit=${revisionSha}`);
    expect(screen.getByText("Detailed commit message")).toBeVisible();
    expect(screen.getByRole("link", { name: "repositoryBrowser.browseCommit" })).toHaveAttribute("href", `/catalog/repositories/demo-id?ref=${revisionSha}`);
    expect(screen.getByRole("link", { name: "bbbbbbb" })).toHaveAttribute("href", `/catalog/repositories/demo-id?tab=commits&commit=${parent}`);
    expect(mocks.commit).toHaveBeenCalledWith("demo", revisionSha);
  });

  it("renders Markdown safely and pins relative links to the resolved commit", async () => {
    mocks.blob.mockReturnValue(result({
      path: "docs/README.md",
      sha: revisionSha,
      size: 130,
      content: "# Guide\n\n[Read instructions](../guide.md)\n\n<img src=x onerror=alert(1)>\n\n![Remote image](https://example.com/image.png)",
      binary: false,
      truncated: false,
    }));
    setup("/catalog/repositories/demo-id?ref=main&file=docs%2FREADME.md");
    expect(await screen.findByRole("heading", { name: "Guide" }, { timeout: 5000 })).toBeVisible();
    const link = screen.getByRole("link", { name: "Read instructions" });
    expect(link.getAttribute("href")).toContain(`ref=${revisionSha}`);
    expect(link.getAttribute("href")).toContain("file=guide.md");
    expect(screen.queryByRole("img")).not.toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Remote image" })).toHaveAttribute("href", "https://example.com/image.png");
    expect(mocks.blob).toHaveBeenCalledWith("demo", revisionSha, "docs/README.md");
  });

  it("opens a source line directly and keeps the selected line in the URL", async () => {
    mocks.blob.mockReturnValue(result({
      path: "example.txt",
      sha: revisionSha,
      size: 20,
      content: "first\nsecond\nthird",
      binary: false,
      truncated: false,
    }));
    setup("/catalog/repositories/demo-id?ref=main&file=example.txt&line=2");
    const second = await screen.findByRole("link", { name: "repositoryBrowser.line 2" });
    expect(second).toBeVisible();
    fireEvent.click(screen.getByRole("link", { name: "repositoryBrowser.line 3" }));
    expect(screen.getByTestId("location")).toHaveTextContent("line=3");
  });

  it("warns when the displayed text is truncated", async () => {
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
    setup("/catalog/repositories/demo-id?file=large.txt");
    expect(
      (await screen.findByText("repositoryBrowser.truncatedFile"))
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
      screen.getByRole("link", { name: "Ветки" }),
    ).toBeInTheDocument();
  });

  it("shows only branches in the branch tab and opens the selected ref", async () => {
    setup("/catalog/repositories/demo-id?tab=branches");

    await waitFor(() =>
      expect(mocks.refs).toHaveBeenLastCalledWith(
        "demo",
        { kind: "branch", limit: 20, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
    expect(
      await screen.findByRole("button", { name: "main repositoryBrowser.defaultBranch" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "v1" }),
    ).not.toBeInTheDocument();
    fireEvent.click(await screen.findByRole("button", { name: "main repositoryBrowser.defaultBranch" }));
    expect(screen.getByTestId("location")).toHaveTextContent(
      "ref=refs%2Fheads%2Fmain",
    );
    expect(
      screen.getByRole("link", { name: "Код" }),
    ).toHaveAttribute("aria-current", "page");
    await waitFor(() =>
      expect(mocks.tree).toHaveBeenLastCalledWith(
        "demo",
        revisionSha,
        "",
        { limit: 20, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
  });

  it("opens the last branch page by number and resets the page for a new search", async () => {
    mocks.refs.mockReturnValue(
      result({
        items: Array.from({ length: 41 }, (_, index) => ({
          name: `release/${String(index + 1).padStart(3, "0")}`,
          kind: "branch",
          sha: `sha-${index}`,
          target: "",
        })),
        total: 41,
      }),
    );
    setup("/catalog/repositories/demo-id?tab=branches&refOffset=20&refSearch=release");

    await waitFor(() =>
      expect(mocks.refs).toHaveBeenLastCalledWith(
        "demo",
        { kind: "branch", limit: 20, offset: 20, search: "release" },
        expect.any(AbortSignal),
      ),
    );
    expect(
      await screen.findByRole("button", { name: "release/021" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "release/041" }),
    ).not.toBeInTheDocument();
    fireEvent.click(
      await screen.findByRole("button", {
        name: "baseUi.page 3",
      }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent("refOffset=40");
    await waitFor(() =>
      expect(mocks.refs).toHaveBeenLastCalledWith(
        "demo",
        { kind: "branch", limit: 20, offset: 40, search: "release" },
        expect.any(AbortSignal),
      ),
    );
    expect(await screen.findByRole("button", { name: "release/041" })).toBeVisible();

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
    setup("/catalog/repositories/demo-id?tab=tags");
    await waitFor(() =>
      expect(mocks.tags).toHaveBeenLastCalledWith(
        "demo",
        { limit: 20, offset: 0, search: "" },
        expect.any(AbortSignal),
      ),
    );
    fireEvent.click(await screen.findByRole("button", { name: "v2.0.0" }));
    expect(screen.getByTestId("location")).toHaveTextContent(
      "ref=refs%2Ftags%2Fv2.0.0",
    );
    expect(
      screen.getByRole("link", { name: "Код" }),
    ).toHaveAttribute("aria-current", "page");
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

    fireEvent.click(
      screen.getByRole("link", { name: "Коммиты" }),
      { button: 0 },
    );
    expect(screen.getByTestId("location")).toHaveTextContent("tab=commits");
    expect(
      screen.getByRole("link", { name: "Коммиты" }),
    ).toHaveAttribute("aria-current", "page");
    expect(
      await screen.findByText("repositoryBrowser.commitsLoadError"),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(mocks.commits).toHaveBeenCalledWith(
        "demo",
        revisionSha,
        20,
        0,
        expect.any(AbortSignal),
      ),
    );
    fireEvent.click(
      screen.getByRole("link", { name: "Теги" }),
      { button: 0 },
    );
    expect(
      await screen.findByText("repositoryBrowser.tagsLoadError"),
    ).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("link", { name: "Код" }),
      { button: 0 },
    );
    expect(
      await screen.findByText("repositoryBrowser.emptyTree"),
    ).toBeInTheDocument();
  });

  it("falls back to the first commit page when the URL offset exceeds the API range", async () => {
    vi.stubGlobal("innerHeight", 1680);
    mocks.commits.mockReturnValue(result({ items: [], total: 0 }, mocks.refetchCommits));
    setup("/catalog/repositories/demo-id?tab=commits&commitOffset=9007199254740991");

    await waitFor(() =>
      expect(mocks.commits).toHaveBeenLastCalledWith(
        "demo",
        revisionSha,
        20,
        0,
        expect.any(AbortSignal),
      ),
    );
  });

  it("opens commit history beyond the first 40 rows and keeps the page in the URL", async () => {
    vi.stubGlobal("innerHeight", 1680);
    const commits = Array.from({ length: 41 }, (_, index) => ({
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
    setup("/catalog/repositories/demo-id?tab=commits");

    expect(await screen.findByText("Commit 1")).toBeInTheDocument();
    expect(screen.queryByText("Commit 41")).not.toBeInTheDocument();
    fireEvent.click(
      await screen.findByRole("button", {
        name: "repositoryBrowser.nextCommits",
      }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent(
      "tab=commits&commitOffset=20",
    );
    await waitFor(() =>
      expect(mocks.commits).toHaveBeenLastCalledWith(
        "demo",
        revisionSha,
        20,
        20,
        expect.any(AbortSignal),
      ),
    );
    expect(await screen.findByText("Commit 40")).toBeInTheDocument();
    fireEvent.click(
      await screen.findByRole("button", {
        name: "baseUi.page 3",
      }),
    );
    expect(screen.getByTestId("location")).toHaveTextContent(
      "tab=commits&commitOffset=40",
    );
    await waitFor(() =>
      expect(mocks.commits).toHaveBeenLastCalledWith(
        "demo",
        revisionSha,
        20,
        40,
        expect.any(AbortSignal),
      ),
    );
    expect(await screen.findByText("Commit 41")).toBeInTheDocument();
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
    setup("/catalog/repositories/demo-id?tab=commits&commitOffset=20");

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
    mocks.releases.mockReturnValue(result(Array.from({ length: 41 }, (_, index) => ({
      ...release(),
      id: "release-" + index,
      tag_name: "v" + index,
      name: "Release " + index,
    }))));
    setup("/catalog/repositories/demo-id?tab=releases");
    expect(await screen.findByText("Release 0")).toBeInTheDocument();
    const navigation = screen.getByRole("navigation", { name: "releases.pages" });
    fireEvent.click(within(navigation).getByRole("button", { name: "baseUi.page 3" }));
    expect(await screen.findByText("Release 40")).toBeInTheDocument();
    expect(screen.queryByText("Release 0")).not.toBeInTheDocument();
    expect(mocks.releases).toHaveBeenLastCalledWith("demo", 20, 40, expect.anything());
  });

  it("preserves the form when the server detects a duplicate outside the loaded list", async () => {
    mocks.releases.mockReturnValue(result([{ ...release(), tag_name: "v3.0.0" }]));
    mocks.tags.mockReturnValue(
      result({ items: [{ name: "v1.0.0", sha: "abc123456", message: "" }], total: 1 }),
    );
    setup("/catalog/repositories/demo-id?tab=releases");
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
    setup("/catalog/repositories/demo-id?tab=releases");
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
    setup("/catalog/repositories/demo-id?tab=releases");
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
    setup("/catalog/repositories/demo-id?tab=releases");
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
