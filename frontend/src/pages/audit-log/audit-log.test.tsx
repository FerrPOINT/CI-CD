import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { chooseValue } from "../../test/choice";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AuditLogPage } from "./index";

const mocks = vi.hoisted(() => ({
  refetch: vi.fn(),
  listAuditLog: vi.fn(),
}));

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    i18n: { language: "ru" },
    t: (key: string, options?: { defaultValue?: string }) =>
      options?.defaultValue ?? key,
  }),
}));

vi.mock("@/api/client", async (original) => ({
  ...(await original<typeof import("@/api/client")>()),
  apiRetry: () => false,
}));

vi.mock("./query", () => ({
  listAuditLog: mocks.listAuditLog,
}));

type AuditFilters = {
  action?: string;
  q?: string;
  limit?: number;
  offset?: number;
};

function auditResult(
  filters: AuditFilters,
  total = filters.q === "missing" ? 0 : 45,
) {
  const offset = filters.offset ?? 0;
  const itemCount = Math.min(filters.limit ?? 20, Math.max(0, total - offset));
  return {
    data: {
      items: Array.from({ length: itemCount }, (_, index) => ({
        id: offset + index + 1,
        action:
          filters.action ||
          (index % 2 === 0 ? "auth.login_success" : "auth.login_failed"),
        resource_type: "user",
        resource_id: `00000000-0000-4000-8000-${String(offset + index + 1).padStart(12, "0")}`,
        actor: `qa-${offset + index + 1}`,
        created_at: "2026-09-19T10:00:00Z",
      })),
      total,
      limit: 20,
      offset,
      actions: ["auth.login_failed", "auth.login_success"],
      next_cursor: null,
    },
    isLoading: false,
    isFetching: false,
    isPlaceholderData: false,
    error: null,
    refetch: mocks.refetch,
  };
}

function renderPage(entry = "/audit-log") {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[entry]}>
        <Routes>
          <Route path="/audit-log" element={<AuditLogPage />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  vi.stubGlobal("innerHeight", 1320);
  mocks.refetch.mockReset();
  mocks.listAuditLog.mockReset();
  mocks.listAuditLog.mockImplementation(
    async (filters: AuditFilters) => auditResult(filters).data,
  );
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("AuditLogPage", () => {
  it("restores server filters from the URL and resets the page when they change", async () => {
    renderPage("/audit-log?offset=20&action=auth.login_failed&q=qa");

    expect(await screen.findByText("Страница 2 из 3")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Страница 2" })).toHaveAttribute("aria-current", "page");
    expect(mocks.listAuditLog).toHaveBeenLastCalledWith(
      {
        action: "auth.login_failed",
        limit: 20,
        offset: 20,
        q: "qa",
      },
      expect.any(AbortSignal),
    );

    fireEvent.click(screen.getByRole("button", { name: "Страница 3" }));
    await waitFor(() =>
      expect(mocks.listAuditLog).toHaveBeenLastCalledWith(
        {
          action: "auth.login_failed",
          limit: 20,
          offset: 40,
          q: "qa",
        },
        expect.any(AbortSignal),
      ),
    );

    await screen.findByText("Страница 3 из 3");
    await chooseValue(
      screen.getByRole("combobox", { name: "auditLog.actionFilter" }),
      "auth.login_success",
    );
    await waitFor(() =>
      expect(mocks.listAuditLog).toHaveBeenLastCalledWith(
        {
          action: "auth.login_success",
          limit: 20,
          offset: 0,
          q: "qa",
        },
        expect.any(AbortSignal),
      ),
    );
  });

  it("submits and clears server search while distinguishing no matches", async () => {
    renderPage();
    const search = screen.getByRole("searchbox", { name: "auditLog.search" });

    fireEvent.change(search, { target: { value: " missing " } });
    fireEvent.click(
      screen.getByRole("button", { name: "auditLog.searchButton" }),
    );
    await waitFor(() =>
      expect(mocks.listAuditLog).toHaveBeenLastCalledWith(
        {
          action: "",
          limit: 20,
          offset: 0,
          q: "missing",
        },
        expect.any(AbortSignal),
      ),
    );
    expect(await screen.findByText("auditLog.noMatches")).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: "auditLog.clearSearch" }),
    );
    await waitFor(() =>
      expect(mocks.listAuditLog).toHaveBeenLastCalledWith(
        {
          action: "",
          limit: 20,
          offset: 0,
          q: "",
        },
        expect.any(AbortSignal),
      ),
    );
  });

  it("clamps an empty page to the last page returned by the server", async () => {
    mocks.listAuditLog.mockImplementation(
      async (filters: AuditFilters) => auditResult(filters, 21).data,
    );
    renderPage("/audit-log?offset=80");

    await waitFor(() =>
      expect(mocks.listAuditLog).toHaveBeenLastCalledWith(
        {
          action: "",
          limit: 20,
          offset: 20,
          q: "",
        },
        expect.any(AbortSignal),
      ),
    );
    expect(await screen.findByText("Страница 2 из 2")).toBeInTheDocument();
  });

  it("keeps a cleared search when a previously rendered page button is clicked", async () => {
    renderPage("/audit-log?q=qa&offset=20");
    const thirdPage = await screen.findByRole("button", { name: "Страница 3" });
    const clear = screen.getByRole("button", { name: "auditLog.clearSearch" });

    act(() => {
      fireEvent.click(clear);
      fireEvent.click(thirdPage);
    });

    expect(await screen.findByText("Страница 1 из 3")).toBeInTheDocument();
    expect(mocks.listAuditLog).toHaveBeenLastCalledWith(
      { action: "", q: "", limit: 20, offset: 0 },
      expect.any(AbortSignal),
    );
  });

  it("guards unsafe offsets and exposes terminal retry", async () => {
    mocks.listAuditLog.mockRejectedValue(new Error("offline"));
    renderPage("/audit-log?offset=999999999999");

    expect(await screen.findByText("auditLog.loadFailed")).toBeInTheDocument();
    expect(mocks.listAuditLog).toHaveBeenLastCalledWith(
      {
        action: "",
        limit: 20,
        offset: 0,
        q: "",
      },
      expect.any(AbortSignal),
    );
    fireEvent.click(screen.getByRole("button", { name: "Повторить" }));
    await waitFor(() => expect(mocks.listAuditLog).toHaveBeenCalledTimes(2));
  });
});
