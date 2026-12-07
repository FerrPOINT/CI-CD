import { fireEvent, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router";
import { expect, it, vi } from "vitest";
import { api } from "@/api/client";
import { SnapshotExplorer } from "./snapshot";

vi.mock("@/api/client", async (importOriginal) => ({
  ...await importOriginal<object>(),
  api: vi.fn(),
}));

it("reads details only for the selected repository of the displayed snapshot", async () => {
  const project = "33333333-3333-4333-8333-333333333333";
  const scan = "44444444-4444-4444-8444-444444444444";
  const repository = "55555555-5555-4555-8555-555555555555";
  const secondRepository = "66666666-6666-4666-8666-666666666666";
  const commit = "a".repeat(40);
  const selectedReport = `/projects/${project}/reports/architecture/scans/${scan}/repositories/${repository}`;
  const request = vi.mocked(api);
  request.mockImplementation(async (path) => {
    if (path === `/catalog/repositories/${repository}`) return { id: repository, public_name: "wiki" };
    if (path === `/catalog/repositories/${secondRepository}`) {
      return { id: secondRepository, public_name: "ai-hub" };
    }
    if (path === selectedReport) return {
      schema_version: 1,
      scanner_version: "0.1.0",
      input: { repository_id: repository, commit },
      files: [],
      rust_rules: { revision: "rust-rule", results: [] },
      react_rules: { revision: "react-rule", results: [] },
    };
    throw new Error(`Unexpected request for ${path}`);
  });

  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <SnapshotExplorer
          projectId={project}
          overview={{
            receipt: {
              scan_id: scan,
              content_sha256: "b".repeat(64),
              published_at: "2026-12-07T04:00:00Z",
            },
            inputs: [
              { repository_id: repository, commit },
              { repository_id: secondRepository, commit: "c".repeat(40) },
            ],
          }}
        />
      </MemoryRouter>
    </QueryClientProvider>,
  );
  const option = await screen.findByRole("button", { name: "wiki" });
  expect(request.mock.calls.filter(([path]) => path.includes("/reports/"))).toEqual([]);
  fireEvent.click(option);
  expect(await screen.findByRole("heading", { name: "wiki" })).toBeVisible();
  expect(request.mock.calls.map(([path]) => path).filter((path) => path.includes("/reports/")))
    .toEqual([selectedReport]);
});
