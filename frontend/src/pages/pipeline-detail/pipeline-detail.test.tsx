import { QueryClient, QueryClientProvider, type InfiniteData } from "@tanstack/react-query";
import {
  fireEvent,
  act,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import { sessionRevision } from "@/api/auth";
import { PipelineDetailPage } from "./index";

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, fallback?: string) => fallback ?? key,
  }),
}));

vi.mock("@pdlc/ui/ui", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@pdlc/ui/ui")>()),
  ...(await (() => ({
    toast: { error: vi.fn(), success: vi.fn() },
  }))()),
}));

const pipelineId = "11111111-1111-4111-8111-111111111111";
const projectId = "22222222-2222-4222-8222-222222222222";
const stageId = "33333333-3333-4333-8333-333333333333";
const jobId = "44444444-4444-4444-8444-444444444444";
const attemptId = "55555555-5555-4555-8555-555555555555";
const now = "2026-08-31T12:00:00Z";

function renderPipelineDetail(
  requests: string[],
  options: {
    jobStatus?: "running" | "failed";
    historical?: boolean;
    attemptErrorTail?: string | null;
    failFirstDetail?: boolean;
    failFirstLogs?: boolean;
    failFirstOlderLogs?: boolean;
    newLogOnRefresh?: boolean;
    olderLogsResponse?: () => Promise<Response>;
    searchResponse?: (signal: AbortSignal | null | undefined) => Promise<Response>;
    cancelResponse?: () => Promise<Response>;
  } = {},
) {
  const jobStatus = options.jobStatus ?? "running";
  const attemptErrorTail = options.attemptErrorTail ?? null;
  let detailCalls = 0;
  let logCalls = 0;
  let tailCalls = 0;
  let olderLogCalls = 0;
  vi.stubGlobal(
    "fetch",
    vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      requests.push(url);
      if (url === `/api/v1/delivery-configurations/${projectId}`) {
        return json({
          id: projectId,
          name: "Build",
          repository_id: null,
          default_branch: "main",
        });
      }
      if (url === `/api/v1/pipelines/${pipelineId}`) {
        if (options.failFirstDetail && detailCalls++ === 0) {
          return Promise.resolve(new Response("unavailable", { status: 503 }));
        }
        return json({
          pipeline: {
            id: pipelineId,
            project_id: projectId,
            git_ref: "main",
            status: jobStatus,
            created_at: now,
            started_at: now,
            finished_at: jobStatus === "failed" ? now : null,
          },
          plan: options.historical ? null : {
            pipeline_id: pipelineId,
            config_source: "repository",
            parser_version: "forge-dsl/1.0.0",
            git_ref: "main",
            resolved_commit_sha: "c".repeat(40),
            config_sha256: "a".repeat(64),
            plan_sha256: "b".repeat(64),
            raw_config: "version: 1\njobs:\n  prepare:\n    commands: [echo prepare]\n  compile:\n    commands: [echo test]\n    needs: [prepare]\n",
            plan: {
              format: "v1-dag",
              version: 1,
              dependencies: [{ from: "prepare", to: "compile" }],
            },
            created_at: now,
          },
          stages: [
            {
              id: stageId,
              pipeline_id: pipelineId,
              name: "build",
              position: 0,
              status: jobStatus,
              jobs: [
                {
                  id: jobId,
                  stage_id: stageId,
                  name: "compile",
                  image: "alpine:3.21",
                  command: "echo test",
                  required_tags: ["docker", "linux"],
                  required_secrets: ["DEPLOY_TOKEN"],
                  artifact_paths: ["target/release/app.tar.gz"],
                  position: 0,
                  status: jobStatus,
                  started_at: now,
                  finished_at: jobStatus === "failed" ? now : null,
                },
              ],
            },
          ],
        });
      }
      if (url.startsWith(`/api/v1/jobs/${jobId}/attempts?`)) {
        const latest = {
          id: attemptId,
          job_id: jobId,
          attempt_no: 1,
          status: jobStatus,
          trigger: "initial",
          exit_code: null,
          error_tail: attemptErrorTail,
          created_at: now,
          started_at: now,
          finished_at: jobStatus === "failed" ? now : null,
        };
        return json({ items: [latest], total: 1, latest, latest_diagnostic: attemptErrorTail });
      }
      if (url.startsWith(`/api/v1/jobs/${jobId}/test-report?`)) {
        return json({
          items: [], total: 0,
          summary: { tests_total: 0, tests_passed: 0, tests_failed: 0, tests_skipped: 0 },
        });
      }
      if (url === `/api/v1/pipelines/${pipelineId}/cancel`) {
        return options.cancelResponse
          ? options.cancelResponse()
          : json({ canceled: pipelineId });
      }
      if (url === `/api/v1/pipelines/${pipelineId}/retry`) {
        return json({ retried: pipelineId });
      }
      if (
        url.startsWith(`/api/v1/jobs/${jobId}/attempts/${attemptId}/logs/page?`)
      ) {
        if (options.failFirstLogs && logCalls++ === 0) {
          return Promise.resolve(new Response("unavailable", { status: 503 }));
        }
        const params = new URLSearchParams(url.split("?")[1]);
        if (params.get("q") === "error") {
          if (options.searchResponse) return options.searchResponse(init?.signal);
          return json({
            items: [logRow(2, "unit error: expected status")],
            next_after: null,
            total: 1,
            has_more_before: false,
          });
        }
        if (params.get("before") === "201") {
          if (options.olderLogsResponse) return options.olderLogsResponse();
          if (options.failFirstOlderLogs && olderLogCalls++ === 0) {
            return Promise.resolve(
              new Response("unavailable", { status: 503 }),
            );
          }
          return json({
            items: [
              logRow(199, "compile sources"),
              logRow(200, "package artifacts"),
            ],
            next_after: null,
            total: 200,
            has_more_before: false,
          });
        }
        if (
          params.get("before") === "2147483647" &&
          options.newLogOnRefresh &&
          tailCalls++ > 0
        ) {
          return json({
            items: [
              logRow(202, "deploy complete"),
              logRow(203, "cleanup complete"),
            ],
            next_after: 202,
            total: 203,
            has_more_before: true,
          });
        }
        return json({
          items: [
            logRow(201, "upload artifacts"),
            logRow(202, "deploy complete"),
          ],
          next_after: 201,
          total: 202,
          has_more_before: true,
        });
      }
      return Promise.resolve(new Response("not found", { status: 404 }));
    }),
  );

  const client = new QueryClient({
    defaultOptions: {
      queries: { retry: false },
      mutations: { retry: false },
    },
  });

  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[`/pipelines/${pipelineId}`]}>
        <Routes>
          <Route
            path="/pipelines/:pipelineId"
            element={<PipelineDetailPage />}
          />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  return client;
}

function logRow(sequence: number, message: string) {
  return {
    id: sequence,
    job_id: jobId,
    attempt_id: attemptId,
    sequence,
    message,
    created_at: now,
  };
}

function json(value: unknown): Promise<Response> {
  return Promise.resolve(
    new Response(JSON.stringify(value), {
      status: 200,
      headers: { "Content-Type": "application/json" },
    }),
  );
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("PipelineDetailPage logs", () => {
  it("shows immutable pipeline plan evidence", async () => {
    const requests: string[] = [];
    renderPipelineDetail(requests);

    expect(await screen.findByText("pipelines.planTitle")).toBeInTheDocument();
    const planToggle = screen
      .getByText("pipelines.planTitle")
      .closest("summary");
    expect(planToggle?.closest("details")).not.toHaveAttribute("open");
    fireEvent.click(planToggle!);
    expect(planToggle?.closest("details")).toHaveAttribute("open");
    expect(screen.getByText("repository")).toBeInTheDocument();
    expect(screen.getByText("forge-dsl/1.0.0")).toBeInTheDocument();
    expect(screen.getByText("a".repeat(64))).toBeInTheDocument();
    expect(screen.getByText("b".repeat(64))).toBeInTheDocument();
    expect(screen.getByText("1")).toBeInTheDocument();
    expect(screen.getByText("jobs.runnerTags:")).toBeInTheDocument();
    expect(screen.getByText("docker")).toBeInTheDocument();
    expect(screen.getByText("linux")).toBeInTheDocument();
    expect(screen.getByText("jobs.secrets:")).toBeInTheDocument();
    expect(screen.getByText("DEPLOY_TOKEN")).toBeInTheDocument();
    expect(screen.getByText("jobs.artifacts:")).toBeInTheDocument();
    expect(screen.getByText("target/release/app.tar.gz")).toBeInTheDocument();
  });

  it("opens at the latest logs, loads older rows in order, and searches forward", async () => {
    const requests: string[] = [];
    renderPipelineDetail(requests);

    fireEvent.click(await screen.findByRole("button", { name: /jobs\.logs/ }));

    await waitFor(() => expect(logOutput()).toContain("201  upload artifacts"));
    expect(screen.getByRole("log")).toHaveAttribute("tabindex", "0");
    expect(logOutput()).toContain("202  deploy complete");
    expect(
      requests.some(
        (url) => url.includes("before=2147483647") && !url.includes("after="),
      ),
    ).toBe(true);

    fireEvent.click(
      screen.getByRole("button", { name: "jobs.loadEarlierLogs" }),
    );
    await waitFor(() => expect(logOutput()).toContain("199  compile sources"));
    expect(requests.some((url) => url.includes("before=201"))).toBe(true);
    expect(logOutput().indexOf("199  compile sources")).toBeLessThan(
      logOutput().indexOf("201  upload artifacts"),
    );

    fireEvent.change(screen.getByPlaceholderText("jobs.searchLogs"), {
      target: { value: "error" },
    });

    await waitFor(() => {
      expect(requests.some((url) => url.includes("q=error"))).toBe(true);
      expect(
        requests.some(
          (url) => url.includes("q=error") && url.includes("after=0"),
        ),
      ).toBe(true);
      expect(logOutput()).toContain("002  unit error: expected status");
      expect(logOutput()).not.toContain("201  upload artifacts");
    });
  });

  it("cancels an obsolete search when the reader returns to the log tail", async () => {
    const searchResponse = vi.fn<(signal: RequestInit["signal"]) => Promise<Response>>(
      () => new Promise<Response>(() => {}),
    );
    renderPipelineDetail([], { searchResponse });
    fireEvent.click(await screen.findByRole("button", { name: /jobs\.logs/ }));
    await waitFor(() => expect(logOutput()).toContain("202  deploy complete"));

    const search = screen.getByPlaceholderText("jobs.searchLogs");
    fireEvent.change(search, { target: { value: "error" } });
    await waitFor(() => expect(searchResponse).toHaveBeenCalledTimes(1));
    const signal = searchResponse.mock.calls[0][0];
    expect(signal?.aborted).toBe(false);

    fireEvent.change(search, { target: { value: "" } });
    await waitFor(() => expect(signal?.aborted).toBe(true));
    expect(logOutput()).toContain("202  deploy complete");
  });

  it("shows latest attempt diagnostic on failed job cards", async () => {
    const requests: string[] = [];
    renderPipelineDetail(requests, {
      jobStatus: "failed",
      attemptErrorTail: "no compatible runner before queue timeout",
    });

    expect(
      await screen.findByText("no compatible runner before queue timeout"),
    ).toBeInTheDocument();
    expect(requests).toContain(`/api/v1/jobs/${jobId}/attempts?limit=1&offset=0`);
  });

  it("keeps a reader in place when new live output arrives", async () => {
    const requests: string[] = [];
    renderPipelineDetail(requests, { newLogOnRefresh: true });

    fireEvent.click(await screen.findByRole("button", { name: /jobs\.logs/ }));
    const output = await screen.findByRole("log");
    await waitFor(() =>
      expect(output.textContent).toContain("202  deploy complete"),
    );
    Object.defineProperties(output, {
      scrollHeight: { configurable: true, value: 1_000 },
      clientHeight: { configurable: true, value: 300 },
      scrollTop: { configurable: true, writable: true, value: 100 },
    });

    fireEvent.scroll(output);
    fireEvent.click(screen.getByRole("button", { name: "jobs.refreshLogs" }));

    await waitFor(() =>
      expect(output.textContent).toContain("203  cleanup complete"),
    );
    expect(output.scrollTop).toBe(100);
    fireEvent.click(screen.getByRole("button", { name: "jobs.latestLogs" }));
    expect(output.scrollTop).toBe(1_000);
    expect(
      screen.queryByRole("button", { name: "jobs.latestLogs" }),
    ).not.toBeInTheDocument();
  });

  it("waits for an older page commit before restoring the reader after a live append", async () => {
    let resolveOlder!: (response: Response) => void;
    const older = new Promise<Response>((resolve) => { resolveOlder = resolve; });
    const requests: string[] = [];
    const client = renderPipelineDetail(requests, { olderLogsResponse: () => older });
    fireEvent.click(await screen.findByRole("button", { name: /jobs\.logs/ }));
    const output = await screen.findByRole("log");
    await waitFor(() => expect(output.textContent).toContain("202  deploy complete"));
    Object.defineProperties(output, {
      scrollHeight: {
        configurable: true,
        get: () => 1_000 + (output.textContent?.includes("199  compile") ? 200 : 0)
          + (output.textContent?.includes("203  cleanup") ? 150 : 0),
      },
      clientHeight: { configurable: true, value: 300 },
      scrollTop: { configurable: true, writable: true, value: 100 },
    });
    const anchor = output.querySelector<HTMLElement>("[data-scroll-anchor]") ?? output;
    vi.spyOn(anchor, "getBoundingClientRect").mockImplementation(() => {
      const top = 200 + (output.textContent?.includes("199  compile") ? 200 : 0) - output.scrollTop;
      return { top, bottom: top + 20, left: 0, right: 100, width: 100, height: 20, x: 0, y: top, toJSON() {} };
    });
    fireEvent.scroll(output);
    fireEvent.click(screen.getByRole("button", { name: "jobs.loadEarlierLogs" }));
    await waitFor(() => expect(requests.some((url) => url.includes("before=201"))).toBe(true));

    // The live transport updates the same cache while the older request is unresolved.
    type Page = { items: ReturnType<typeof logRow>[]; next_after: number | null; total: number; has_more_before: boolean };
    act(() => client.setQueryData<InfiniteData<Page>>(
      ["logs", jobId, attemptId, "page", "", sessionRevision()],
      (current) => current && {
        ...current,
        pages: current.pages.map((page, index) => index === 0
          ? { ...page, items: [...page.items, logRow(203, "cleanup complete")] }
          : page),
      },
    ));
    await waitFor(() => expect(output.textContent).toContain("203  cleanup complete"));
    expect(output.scrollTop).toBe(100);

    await act(async () => resolveOlder(await json({
      items: [logRow(199, "compile sources"), logRow(200, "run tests")],
      next_after: null, total: 200, has_more_before: false,
    })));
    await waitFor(() => expect(output.textContent).toContain("199  compile sources"));
    await waitFor(() => expect(output.scrollTop).toBe(300));
    expect(anchor.getBoundingClientRect().top).toBe(100);
  });

  it("keeps loaded logs visible and retries a failed older page", async () => {
    const requests: string[] = [];
    renderPipelineDetail(requests, { failFirstOlderLogs: true });

    fireEvent.click(await screen.findByRole("button", { name: /jobs\.logs/ }));
    await waitFor(() => expect(logOutput()).toContain("202  deploy complete"));
    fireEvent.click(
      screen.getByRole("button", { name: "jobs.loadEarlierLogs" }),
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "jobs.logsPageError",
    );
    expect(logOutput()).toContain("202  deploy complete");
    fireEvent.click(
      within(screen.getByRole("alert")).getByRole("button", {
        name: "common.retry",
      }),
    );
    await waitFor(() => expect(logOutput()).toContain("199  compile sources"));
  });

  it("shows a recoverable error instead of an endless loading state", async () => {
    const requests: string[] = [];
    renderPipelineDetail(requests, { failFirstDetail: true });

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "pipelines.loadError",
    );
    fireEvent.click(screen.getByRole("button", { name: "common.retry" }));
    expect(await screen.findByText("pipelines.planTitle")).toBeInTheDocument();
    expect(
      requests.filter((url) => url === `/api/v1/pipelines/${pipelineId}`),
    ).toHaveLength(2);
  });

  it("requires confirmation before canceling a running pipeline", async () => {
    const requests: string[] = [];
    renderPipelineDetail(requests);
    fireEvent.click(
      await screen.findByRole("button", { name: "pipelines.cancel" }),
    );
    const dialog = screen.getByRole("alertdialog");
    expect(requests).not.toContain(`/api/v1/pipelines/${pipelineId}/cancel`);
    fireEvent.click(
      within(dialog).getByRole("button", { name: "pipelines.keepRunning" }),
    );
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "pipelines.cancel" }));
    fireEvent.click(
      within(screen.getByRole("alertdialog")).getByRole("button", {
        name: "pipelines.confirmCancel",
      }),
    );
    await waitFor(() =>
      expect(requests).toContain(`/api/v1/pipelines/${pipelineId}/cancel`),
    );
    await waitFor(() =>
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument(),
    );
    await waitFor(() =>
      expect(
        requests.filter((url) => url === `/api/v1/pipelines/${pipelineId}`),
      ).toHaveLength(2),
    );
  });

  it("keeps cancellation pending inside the shared dialog and sends exactly one request", async () => {
    const requests: string[] = [];
    let resolveCancel!: (response: Response) => void;
    const pending = new Promise<Response>((resolve) => {
      resolveCancel = resolve;
    });
    renderPipelineDetail(requests, { cancelResponse: () => pending });
    const trigger = await screen.findByRole("button", {
      name: "pipelines.cancel",
    });
    trigger.focus();
    fireEvent.click(trigger);
    const dialog = screen.getByRole("alertdialog");
    const confirm = within(dialog).getByRole("button", {
      name: "pipelines.confirmCancel",
    });
    fireEvent.click(confirm);
    await waitFor(() => expect(confirm).toBeDisabled());
    fireEvent.click(confirm);
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(dialog).toBeInTheDocument();
    expect(
      within(dialog).getByRole("button", { name: "pipelines.keepRunning" }),
    ).toBeDisabled();
    expect(
      requests.filter(
        (url) => url === `/api/v1/pipelines/${pipelineId}/cancel`,
      ),
    ).toHaveLength(1);
    resolveCancel(
      new Response(JSON.stringify({ canceled: pipelineId }), {
        headers: { "Content-Type": "application/json" },
      }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument(),
    );
    await waitFor(() => expect(trigger).toHaveFocus());
  });

  it("refreshes a failed pipeline after retry", async () => {
    const requests: string[] = [];
    renderPipelineDetail(requests, { jobStatus: "failed" });
    fireEvent.click(
      await screen.findByRole("button", { name: "pipelines.retry" }),
    );
    await waitFor(() =>
      expect(requests).toContain(`/api/v1/pipelines/${pipelineId}/retry`),
    );
    await waitFor(() =>
      expect(
        requests.filter((url) => url === `/api/v1/pipelines/${pipelineId}`),
      ).toHaveLength(2),
    );
  });

  it("keeps historical job details available without offering a retry", async () => {
    renderPipelineDetail([], { jobStatus: "failed", historical: true });
    expect(await screen.findByText("compile")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "pipelines.retry" }),
    ).not.toBeInTheDocument();
  });

  it("keeps manual job transitions out of the primary actions", async () => {
    const requests: string[] = [];
    renderPipelineDetail(requests);
    const summary = await screen.findByText("jobs.manualStatus");
    expect(summary.closest("details")).not.toHaveAttribute("open");
    fireEvent.click(summary);
    expect(summary.closest("details")).toHaveAttribute("open");
    expect(
      screen.getByRole("button", { name: "jobs.pass" }),
    ).toBeInTheDocument();
  });

  it("shows log errors with a retry action", async () => {
    const requests: string[] = [];
    renderPipelineDetail(requests, { failFirstLogs: true });
    fireEvent.click(await screen.findByRole("button", { name: /jobs\.logs/ }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "jobs.logsError",
    );
    fireEvent.click(
      within(screen.getByRole("alert")).getByRole("button", {
        name: "common.retry",
      }),
    );
    await waitFor(() => expect(logOutput()).toContain("201  upload artifacts"));
  });
});

function logOutput(): string {
  const block = document.querySelector("pre");
  if (!block) throw new Error("log output was not rendered");
  return block.textContent ?? "";
}
