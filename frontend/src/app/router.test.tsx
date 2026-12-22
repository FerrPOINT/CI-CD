import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createMemoryRouter, RouterProvider } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ThemeProvider } from "@pdlc/ui/lib";
import { appRoutes } from "./router";
import { acceptSso, clearSession, currentSession } from "@/api/auth";
import type { components } from "@/api/schema";
import { ssoConfig } from "@/shared/auth/auth-provider";
import { browserToken } from "@/test/application-access";

vi.mock("@pdlc/ui/sso", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@pdlc/ui/sso")>()),
  beginSso: vi.fn().mockResolvedValue(undefined),
}));

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    i18n: { language: "ru" },
    t: (key: string, fallback?: string | { defaultValue?: string }) =>
      typeof fallback === "string" ? fallback : (fallback?.defaultValue ?? key),
  }),
}));

vi.mock("@pdlc/ui/ui", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@pdlc/ui/ui")>()),
  ...(await (() => ({
    toast: { error: vi.fn(), success: vi.fn() },
  }))()),
}));

let humanRole: "user" | "admin" = "admin";
let humanApplications = ["ci-cd"];
let architectureSnapshot = false;
const projectId = "22222222-2222-4222-8222-222222222222";
const pipelineId = "11111111-1111-4111-8111-111111111111";
const stageId = "33333333-3333-4333-8333-333333333333";
const jobId = "44444444-4444-4444-8444-444444444444";
const attemptId = "55555555-5555-4555-8555-555555555555";
const environmentId = "66666666-6666-4666-8666-666666666666";
const userId = "88888888-8888-4888-8888-888888888888";
const repositoryId = "77777777-7777-4777-8777-777777777777";
const repoName = "forge-api";
const now = "2026-08-31T12:00:00Z";

const project = {
  id: projectId,
  name: "forge-api",
  repository_url: "https://git.example.com/platform/forge-api.git",
  default_branch: "main",
  created_at: now,
};

const pipeline = {
  id: pipelineId,
  project_id: projectId,
  git_ref: "feature/route-smoke",
  commit_sha: "abcdef1234567890abcdef1234567890abcdef12",
  status: "running",
  created_at: now,
  updated_at: now,
};

const job = {
  id: jobId,
  stage_id: stageId,
  name: "build-linux",
  image: "rust:1.86-bookworm",
  command: "cargo test --all-targets",
  status: "running",
  required_tags: ["linux"],
  required_secrets: ["DEPLOY_TOKEN"],
  artifact_paths: ["target/release/app.tar.gz"],
};

const comparison = {
  head: "b".repeat(40),
  merge_base: "a".repeat(40),
  total: 1,
  has_text: true,
  additions: 12,
  deletions: 3,
  patch:
    "diff --git a/src/main.rs b/src/main.rs\n@@ -1 +1 @@\n-route smoke old\n+route smoke new\n",
  patch_truncated: false,
};

const pullRequest = {
  id: "99999999-9999-4999-8999-999999999999",
  repository_id: repositoryId,
  repository_name: "private-storage-id",
  number: 7,
  title: "Add route smoke",
  description: "Exercise every dashboard route in CI.",
  source_branch: "feature/route-smoke",
  target_branch: "main",
  status: "open",
  created_by: "admin",
  created_at: now,
  updated_at: now,
  merged_at: null,
  merge_commit_sha: null,
};

const reviewContext = {
  pull_request_id: pullRequest.id,
  base_sha: "a".repeat(40),
  head_sha: "b".repeat(40),
  merge_base: comparison.merge_base,
};

const routeCases = [
  { entry: "/", marker: "forge-api" },
  { entry: "/spaces", marker: "forge-api" },
  { entry: `/delivery-configs/${projectId}/pipelines`, marker: "feature/route-smoke" },
  { entry: `/pipelines/${pipelineId}`, marker: "build-linux" },
  { entry: "/repositories", marker: "forge-api" },
  { entry: `/catalog/repositories/${repositoryId}`, marker: "main.rs" },
  {
    entry: `/catalog/repositories/${repositoryId}?tab=compare&compareView=files&from=main&to=feature/route-smoke`,
    marker: "src/main.rs",
  },
  { entry: `/catalog/repositories/${repositoryId}?tab=pulls`, marker: "Add route smoke" },
  {
    entry: `/catalog/repositories/${repositoryId}/pulls/7`,
    marker: "Exercise every dashboard route in CI.",
  },
  { entry: "/settings", marker: "CICD_RUNNER_REGISTRATION_TOKEN" },
  { entry: "/runners", marker: "linux-runner-1" },
  { entry: `/delivery-configs/${projectId}/secrets`, marker: "DEPLOY_TOKEN" },
  { entry: `/jobs/${jobId}/artifacts`, marker: "app.tar.gz" },
  {
    entry: `/delivery-configs/${projectId}/environments`,
    marker: "https://prod.example.com",
  },
  { entry: `/delivery-configs/${projectId}/schedules`, marker: "0 4 * * 1" },
  { entry: `/delivery-configs/${projectId}/webhooks`, marker: "pipeline.failed" },
  { entry: `/delivery-configs/${projectId}/reports`, marker: "75" },
  { entry: "/audit-log", marker: "project.created" },
  { entry: "/users", marker: "Открыть пользователей" },
  { entry: "/login", marker: "Войти через SSO" },
] as const;

afterEach(() => {
  cleanup();
  humanRole = "admin";
  humanApplications = ["ci-cd"];
  architectureSnapshot = false;
  clearSession();
  window.localStorage.clear();
  vi.unstubAllGlobals();
  vi.unstubAllEnvs();
});

describe("app router smoke", () => {
  it.each([
    { search: "", selection: { view_spaces: "all" } },
    {
      search: "?view_spaces=all&view_projects=none",
      selection: { view_spaces: "all", view_projects: "none" },
    },
  ])("keeps the catalog PR route and selection through the diff ($search)", async ({ search, selection }) => {
    const path = `/catalog/repositories/${repositoryId}/pulls/7`;
    const router = renderRoute(path + search);
    const diffLink = await screen.findByRole("link", { name: "Изменённые файлы" });
    const target = new URL(diffLink.getAttribute("href")!, window.location.origin);
    expect(target.pathname).toBe(path);
    expect(Object.fromEntries(target.searchParams)).toEqual({ ...selection, view: "files" });

    fireEvent.click(diffLink);
    expect(await screen.findByText(comparison.merge_base)).toBeVisible();
    expect(router.state.location.pathname).toBe(path);
    expect(Object.fromEntries(new URLSearchParams(router.state.location.search)))
      .toEqual({ ...selection, view: "files" });
    expect(fetch).toHaveBeenCalledWith(
      expect.stringContaining(`/repos/${repoName}/compare?from=${reviewContext.base_sha}&to=${reviewContext.head_sha}`),
      expect.anything(),
    );

    fireEvent.click(screen.getByRole("link", { name: "Обзор" }));
    expect(await screen.findByText(pullRequest.description)).toBeVisible();
    expect(router.state.location.pathname).toBe(path);
    expect(Object.fromEntries(new URLSearchParams(router.state.location.search))).toEqual(selection);
  });
  it.each(["pipelines", "secrets", "environments", "schedules", "webhooks", "reports"])(
    "rejects the retired project configuration route %s",
    async (section) => {
      const router = renderRoute(`/projects/${projectId}/${section}`);
      expect(await screen.findByText("Страница не найдена.")).toBeInTheDocument();
      expect(router.state.location.pathname).toBe(`/projects/${projectId}/${section}`);
      expect(screen.queryByText("forge-api")).not.toBeInTheDocument();
    },
  );

  it.each(routeCases)("renders $entry", async ({ entry, marker }) => {
    renderRoute(entry);
    await expectText(marker);
  });

  it("opens architecture reports for an ordinary Forge user without reading admin settings", async () => {
    humanRole = "user";
    renderRoute(`/delivery-configs/${projectId}/pipelines`);
    fireEvent.click(await screen.findByRole("link", { name: "Отчёты" }));
    const architecture = await screen.findByRole("link", { name: "reports.architecture.title" });
    fireEvent.click(architecture);
    expect(await screen.findByText("reports.architecture.noSnapshot")).toBeVisible();
    expect(fetch).not.toHaveBeenCalledWith(
      expect.stringContaining("/delivery-configurations/"),
      expect.anything(),
    );
    expect(fetch).not.toHaveBeenCalledWith(
      expect.stringContaining("/catalog/repositories?"),
      expect.anything(),
    );
  });

  it.each(["admin", "user"] as const)("reads the repository once and honors report denial as %s", async (role) => {
    humanRole = role;
    architectureSnapshot = true;
    renderRoute(`/delivery-configs/${projectId}/reports/architecture`);

    fireEvent.click(await screen.findByRole("button", { name: repoName }));
    expect(await screen.findByRole("button", { name: "Войти через SSO" })).toBeVisible();
    expect(currentSession()).toBeNull();
    expect(vi.mocked(fetch).mock.calls.filter(([url]) =>
      String(url).endsWith(`/catalog/repositories/${repositoryId}`),
    )).toHaveLength(1);
  });

  it.each(["published", "queued", "failed", "missing"] as const)(
    "reads only the selected snapshot for a %s scan",
    async (state) => {
      humanRole = "user";
      architectureSnapshot = true;
      let respondToStatus!: (response: Response) => void;
      const progress = new Promise<Response>((resolve) => { respondToStatus = resolve; });
      const overview = `/projects/${projectId}/reports/architecture`;
      const status = `${overview}/scans/${attemptId}`;
      renderRoute(`/delivery-configs/${projectId}/reports/architecture?scan=${attemptId}`, (url, init) =>
        String(url).endsWith(status) ? progress : mockFetch(url, init),
      );
      const request = vi.mocked(fetch);

      const snapshotRequests = () => request.mock.calls
        .map(([url]) => String(url)).filter((url) => url.endsWith(overview) || url.includes(`${overview}?`));
      await waitFor(() => expect(request).toHaveBeenCalledWith(expect.stringContaining(status), expect.anything()));
      expect(snapshotRequests()).toEqual([]);

      respondToStatus(state === "missing" ? new Response(null, { status: 404 }) : await json({ state }));
      if (state === "published") {
        expect(await screen.findByRole("button", { name: repoName })).toBeVisible();
        expect(snapshotRequests()).toEqual([expect.stringContaining(`${overview}?scan_id=${attemptId}`)]);
      } else {
        const label = state === "missing" ? "reports.architecture.loadFailed" : `reports.architecture.progress.${state}`;
        expect(await screen.findByText(label)).toBeVisible();
        expect(snapshotRequests()).toEqual([]);
        fireEvent.click(screen.getByRole("link", { name: "reports.architecture.latest" }));
        expect(await screen.findByRole("button", { name: repoName })).toBeVisible();
        expect(snapshotRequests()).toEqual([expect.stringMatching(new RegExp(`${overview}$`))]);
      }
    },
  );


  it("rejects direct management navigation for a current ordinary Forge user", async () => {
    humanRole = "user";
    renderRoute("/runners");
    expect(await screen.findByText("Нет доступа")).toBeInTheDocument();
    expect(screen.getByText(/администратор/i)).toBeInTheDocument();
    expect(screen.queryByText("linux-runner-1")).not.toBeInTheDocument();
  });

  it("keeps the session and destination while showing denied application access", async () => {
    humanRole = "user";
    humanApplications = [];
    const router = renderRoute("/spaces");
    expect(await screen.findByText("Нет доступа")).toBeInTheDocument();
    expect(router.state.location.pathname).toBe("/spaces");
    expect(currentSession()).not.toBeNull();
    expect(screen.queryByText("forge-api")).not.toBeInTheDocument();
  });

  it("allows management navigation for a current administrator", async () => {
    renderRoute("/runners");
    await expectText("linux-runner-1");
    expect(screen.queryByText("Нет доступа")).not.toBeInTheDocument();
  });

  it.each(["/projects", `/projects/${projectId}/members`, "/namespace"])(
    "rejects retired route %s",
    async (path) => {
      renderRoute(path);
      await expectText("Страница не найдена.");
    },
  );
});

function renderRoute(entry: string, fetcher = mockFetch) {
  installLocalStorage();
  if (entry === "/login") clearSession();
  else {
    const expiresAt = Date.now() + 900_000;
    acceptSso(
      browserToken({ issuer: ssoConfig.issuer, subject: userId, role: humanRole, applications: humanApplications, expiresAt }),
      expiresAt,
      "Fixture",
      userId,
    );
  }
  vi.stubGlobal("fetch", vi.fn(fetcher));

  const client = new QueryClient({
    defaultOptions: {
      queries: { retry: false },
      mutations: { retry: false },
    },
  });
  const router = createMemoryRouter(appRoutes, { initialEntries: [entry] });

  render(
    <QueryClientProvider client={client}>
      <ThemeProvider>
        <RouterProvider router={router} />
      </ThemeProvider>
    </QueryClientProvider>,
  );
  return router;
}

function installLocalStorage() {
  const store = new Map<string, string>();
  const storage = {
    get length() {
      return store.size;
    },
    clear: vi.fn(() => store.clear()),
    getItem: vi.fn((key: string) => store.get(key) ?? null),
    key: vi.fn((index: number) => Array.from(store.keys())[index] ?? null),
    removeItem: vi.fn((key: string) => {
      store.delete(key);
    }),
    setItem: vi.fn((key: string, value: string) => {
      store.set(key, value);
    }),
  } satisfies Storage;
  Object.defineProperty(window, "localStorage", {
    configurable: true,
    value: storage,
  });
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: storage,
  });
}

async function expectText(text: string) {
  await waitFor(
    () => {
      expect(
        screen.getAllByText(
          (_, element) => element?.textContent?.includes(text) ?? false,
        ).length,
      ).toBeGreaterThan(0);
    },
    { timeout: 5000 },
  );
}

function mockFetch(
  input: RequestInfo | URL,
  init?: RequestInit,
): Promise<Response> {
  const url = new URL(
    typeof input === "string" ? input : input.toString(),
    "http://localhost",
  );
  const path = url.pathname.replace(/^\/api\/v1/, "");
  const method = init?.method ?? "GET";

  if (method !== "GET") return json({});

  if (path.startsWith("/delivery-configurations/"))
    return json({ ...project, repository_id: architectureSnapshot ? repositoryId : null });
  if (path === `/catalog/repositories/${repositoryId}`) {
    return json({ id: repositoryId, public_name: repoName, storage_name: "private-storage-id", kind: "hosted", ready: true, state: "active", availability: null, namespace: null });
  }
  if (path === "/workspace-spaces")
    return json({
      items: [
        {
          ...project,
          registry_instance_id: userId,
          space_id: projectId,
          slug: "FORGE",
          state: "active",
          group_id: userId,
          group_slug: "platform",
          repositories: 1,
        },
      ],
      total: 1,
    });
  if (path === "/workspace-summary")
    return json({
      spaces: 1,
      repositories: 1,
      configurations: 1,
      queued: 0,
      running: 1,
      failed: 0,
    });
  if (path === "/workspace-pipelines")
    return json({
      items: [
        {
          ...pipeline,
          repository_id: projectId,
          repository_name: repoName,
          configuration_id: projectId,
          configuration_name: project.name,
          pipeline_id: pipelineId,
        },
      ],
      total: 1,
    });
  if (path === "/delivery-configurations") return json({ items: [], total: 0 });
  if (path === "/catalog/repositories")
    return json({
      items: [
        {
          id: projectId,
          public_name: repoName,
          kind: "external",
          ready: true,
          namespace: null,
        },
      ],
    });
  if (path === "/projects") return json([project]);
  if (path === `/projects/${projectId}/pipelines`) return json({ items: [pipeline], total: 1 });
  if (path === `/projects/${projectId}`) return json(project);
  if (path === `/pipelines/${pipelineId}`) {
    return json({
      pipeline,
      plan: {
        id: "plan-1",
        pipeline_id: pipelineId,
        config_source: "repository",
        parser_version: "forge-ci-v1",
        resolved_commit_sha: pipeline.commit_sha,
        config_sha256: "c".repeat(64),
        plan_sha256: "p".repeat(64),
        plan: { dependencies: [["build-linux", "deploy-prod"]] },
        created_at: now,
      },
      stages: [
        {
          id: stageId,
          pipeline_id: pipelineId,
          name: "build",
          status: "running",
          jobs: [job],
        },
      ],
    });
  }
  if (path === `/jobs/${jobId}/attempts`) {
    const latest = {
      id: attemptId,
      job_id: jobId,
      attempt_no: 1,
      status: "running",
      trigger: "initial",
      exit_code: null,
      error_tail: null,
      created_at: now,
      started_at: now,
      finished_at: null,
    };
    return json({ items: [latest], total: 1, latest, latest_diagnostic: null });
  }
  if (path === `/jobs/${jobId}/attempts/${attemptId}/logs/page`) {
    return json({
      items: [
        {
          id: 1,
          job_id: jobId,
          attempt_id: attemptId,
          sequence: 1,
          message: "cargo test started",
          created_at: now,
        },
      ],
      next_after: null,
    });
  }
  if (path === `/jobs/${jobId}/test-report`) {
    const summary = { tests_total: 24, tests_passed: 24, tests_failed: 0, tests_skipped: 0 };
    return json({
      items: [{
        id: "test-report-1",
        job_id: jobId,
        suite_name: "unit",
        ...summary,
        duration_ms: 1200,
        created_at: now,
      }],
      total: 1,
      summary,
    });
  }
  if (path === "/repositories") {
    return json([{ id: "repo-1", name: repoName, created_at: now }]);
  }
  if (path === `/repos/${repoName}/refs`) {
    return json({ items: [
      {
        name: "main",
        kind: "branch",
        sha: "abcdef1234567890",
        target: "refs/heads/main",
      },
      {
        name: "feature/route-smoke",
        kind: "branch",
        sha: "fedcba0987654321",
        target: "refs/heads/feature/route-smoke",
      },
    ], total: 2 });
  }
  if (path === `/repos/${repoName}/commits`) {
    return json({ items: [
      {
        sha: "abcdef1234567890abcdef1234567890abcdef12",
        short_sha: "abcdef1",
        author: "admin",
        email: "admin@example.com",
        message: "Add route smoke",
        date: now,
      },
    ], total: 1 });
  }
  if (path === `/repos/${repoName}/compare`) return json(comparison);
  if (path === `/repos/${repoName}/compare/files`) {
    return json({
      items: [{ path: "src/main.rs", status: "modified", additions: 12, deletions: 3, binary: false }],
      total: 1,
    });
  }
  if (path === `/catalog/repositories/${repositoryId}/pulls`) {
    return json({ items: [pullRequest], total: 1 });
  }
  if (path === `/catalog/repositories/${repositoryId}/pulls/7`) return json(pullRequest);
  if (path === `/catalog/repositories/${repositoryId}/pulls/7/review-context`) return json(reviewContext);
  if (
    path === `/catalog/repositories/${repositoryId}/pulls/7/comments` ||
    path === `/catalog/repositories/${repositoryId}/pulls/7/checks`
  ) return json({ items: [], total: 0 });
  if (path === `/catalog/repositories/${repositoryId}/pulls/7/tasks`) return json([]);
  if (path === `/repos/${repoName}/revision`) return json({ default_branch: "main", commit: { sha: "b".repeat(40), short_sha: "bbbbbbb", author: "admin", email: "admin@example.com", message: "Latest commit", date: now } });
  if (path === `/repos/${repoName}/tree`) {
    return json({ items: [
      {
        path: "src/main.rs",
        name: "main.rs",
        kind: "blob",
        size: 42,
        sha: "abcdef1234567890",
      },
    ], total: 1 });
  }
  if (path === `/repos/${repoName}/blob`) {
    return json({
      path: "src/main.rs",
      sha: "abcdef1234567890",
      size: 42,
      content: "fn main() {}",
      binary: false,
      truncated: false,
    });
  }
  if (path === `/repos/${repoName}/tags`) {
    return json({ items: [
      { name: "v0.1.0", sha: "abcdef1234567890", message: "Initial release" },
    ], total: 1 });
  }
  if (path === `/repos/${repoName}/releases`) {
    return json({ items: [
      {
        id: "release-1",
        repository_name: repoName,
        tag_name: "v0.1.0",
        name: "Forge 0.1.0",
        description: "Initial release",
        prerelease: false,
        created_by: userId,
        created_at: now,
      },
    ], total: 1 });
  }
  if (path === "/runners") {
    return json({ items: [
      {
        id: "runner-1",
        name: "linux-runner-1",
        tags: ["linux", "docker"],
        status: "online",
        last_seen_at: now,
        created_at: now,
      },
    ], total: 1 });
  }
  if (path === `/projects/${projectId}/secrets`) {
    return json({ items: [
      {
        id: "secret-1",
        project_id: projectId,
        key: "DEPLOY_TOKEN",
        created_at: now,
        updated_at: now,
      },
    ], total: 1 });
  }
  if (path === "/users") {
    return json([
      {
        id: userId,
        username: "admin",
        role: "admin",
        enabled: true,
        created_at: now,
      },
    ]);
  }
  if (path === `/projects/${projectId}/memberships`) {
    return json([
      {
        project_id: projectId,
        user_id: userId,
        username: "admin",
        role: "maintainer",
        user_enabled: true,
        updated_at: now,
      },
    ]);
  }
  if (path === `/jobs/${jobId}/artifacts`) {
    return json({ items: [
      {
        id: "66666666-6666-4666-8666-666666666666",
        job_id: jobId,
        attempt_id: attemptId,
        name: "app.tar.gz",
        content_type: "application/gzip",
        sha256: "a".repeat(64),
        size_bytes: 4096,
        created_at: now,
        expires_at: "2026-09-30T12:00:00Z",
        purged_at: null,
      },
    ], total: 1 });
  }
  if (path === `/projects/${projectId}/environments`) {
    return json({ items: [
      {
        id: environmentId,
        project_id: projectId,
        name: "production",
        url: "https://prod.example.com",
        status: "available",
        protected: true,
        required_approvals: 1,
        created_at: now,
      },
    ], total: 1 });
  }
  if (path === `/environments/${environmentId}/deployments`) {
    return json({ items: [
      {
        id: "deploy-1",
        environment_id: environmentId,
        pipeline_id: pipelineId,
        rollback_of_id: null,
        git_ref: "main",
        status: "success",
        approval_required: true,
        approval_state: "approved",
        approval_count: 1,
        required_approvals: 1,
        created_at: now,
      },
    ], total: 1 });
  }
  if (path === `/projects/${projectId}/schedules`) {
    return json({ items: [
      {
        id: "schedule-1",
        project_id: projectId,
        cron: "0 4 * * 1",
        git_ref: "main",
        enabled: true,
        next_fire_at: "2026-09-07T04:00:00Z",
        last_fired_at: now,
        last_fire_error: null,
        created_at: now,
      },
    ], total: 1 });
  }
  if (path === `/projects/${projectId}/webhooks`) {
    return json({
      items: [{
        id: "webhook-1",
        project_id: projectId,
        url: "https://hooks.example.com/ci",
        events: ["pipeline.failed"],
        enabled: true,
        created_at: now,
      }],
      total: 1,
    });
  }
  if (path === `/projects/${projectId}/outbox-deliveries`) {
    return json({ items: [
      {
        id: "delivery-1",
        project_id: projectId,
        event_id: "event-1",
        replay_of_id: null,
        generation: 0,
        subscription_id: "notification:external",
        channel: "notification",
        destination: `project:${projectId}`,
        event_type: "pipeline.failed",
        aggregate_type: "pipeline",
        aggregate_id: pipelineId,
        status: "failed",
        attempts: 3,
        next_attempt_at: null,
        delivered_at: null,
        failed_at: now,
        last_error: "receiver returned 500",
        created_at: now,
      },
    ], total: 1 });
  }
  if (path === `/projects/${projectId}/notifications`) {
    return json([
      {
        id: "notification-1",
        channel: "in_app",
        target: "dashboard",
        enabled: true,
      },
    ]);
  }
  if (path === `/projects/${projectId}/notification-events`) {
    return json({ items: [
      {
        id: "notification-event-1",
        event_id: "event-1",
        subscription_id: "notification:in_app",
        channel: "in_app",
        target: "dashboard",
        event_type: "pipeline.failed",
        pipeline_id: pipelineId,
        status: "failed",
        message: "Pipeline failed",
        attempts: 1,
        delivered_at: now,
        last_error: null,
        created_at: now,
      },
    ], total: 1 });
  }
  if (path === `/projects/${projectId}/reports/summary`) {
    return json({
      total_pipelines: 4,
      successful_pipelines: 3,
      failed_pipelines: 1,
      success_rate: 0.75,
      average_duration_seconds: 90,
    });
  }
  if (path === `/projects/${projectId}/reports/architecture`) {
    return json(architectureSnapshot ? {
      receipt: { scan_id: attemptId, published_at: now, content_sha256: "b".repeat(64) },
      inputs: [{ repository_id: repositoryId, commit: pipeline.commit_sha }],
      c4_inputs: [{ repository_id: repositoryId, declaration: null }],
    } satisfies components["schemas"]["Snapshot"] : null);
  }
  if (architectureSnapshot && path === `/projects/${projectId}/reports/architecture/scans/${attemptId}/repositories/${repositoryId}`) {
    return Promise.resolve(new Response(null, { status: 403 }));
  }
  if (path === "/audit-log/page") {
    return json({
      items: [
        {
          id: 1,
          action: "project.created",
          resource_type: "project",
          resource_id: projectId,
          actor: "admin",
          created_at: now,
        },
      ],
      total: 1,
      limit: 20,
      offset: 0,
      actions: ["project.created"],
    });
  }
  if (path === "/api-tokens") {
    return json([
      {
        id: "token-1",
        name: "admin-token",
        token_hint: "fgp_...abcd",
        user_id: userId,
        project_id: projectId,
        scopes: ["api:read", "api:write"],
        expires_at: "2026-09-30T12:00:00Z",
        revoked_at: null,
        created_at: now,
        last_used_at: now,
      },
    ]);
  }

  return Promise.resolve(new Response("not found", { status: 404 }));
}

function json(value: unknown): Promise<Response> {
  return Promise.resolve(
    new Response(JSON.stringify(value), {
      status: 200,
      headers: { "Content-Type": "application/json" },
    }),
  );
}
