import { act, cleanup, render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ProtectedRoute } from "./protected-route";
import { browserToken } from "@/test/application-access";

const state = vi.hoisted(() => ({
  retire: vi.fn(),
  replace: vi.fn(() => true),
  clear: vi.fn(),
  token: "",
}));
vi.mock("./auth-provider", () => ({
  ssoConfig: { issuer: "https://auth.fixture.test", clientId: "ci-cd" },
  useAuth: () => ({
    status: "authenticated",
    error: null,
    invalidate: state.retire,
    session: { access_token: state.token, expires_at: Date.now() / 1000 + 300 },
    replaceSession: state.replace,
  }),
}));
vi.mock("@/api/auth", () => ({
  clearSession: state.clear,
  currentSession: () => ({ access_token: state.token }),
}));
vi.mock("@pdlc/ui/platform", async (original) => ({
  ...await original<typeof import("@pdlc/ui/platform")>(),
  getPlatformProduct: () => undefined,
}));

function AdmittedContent() {
  return <><p>admitted-content</p><output>{useLocation().search}</output></>;
}

function renderProtectedRoute(path = "/repository-syncs") {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route element={<ProtectedRoute />}>
          <Route path="/repository-syncs" element={<AdmittedContent />} />
        </Route>
        <Route path="/login" element={<p>login-required</p>} />
      </Routes>
    </MemoryRouter>,
  );
}
const bearer = (applications = ["ci-cd"], expiresAt = Date.now() + 900_000) =>
  browserToken({
    issuer: "https://auth.fixture.test",
    subject: "fixture-central-human",
    applications,
    expiresAt,
  });

beforeEach(() => {
  state.token = bearer();
  state.retire.mockClear();
  state.clear.mockClear();
  vi.stubGlobal("fetch", vi.fn());
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("opens the selected Forge view without a separate admission request", () => {
  renderProtectedRoute("/repository-syncs?view_spaces=all&view_projects=none");
  expect(screen.getByText("admitted-content")).toBeVisible();
  expect(screen.getByRole("status")).toHaveTextContent("?view_spaces=all&view_projects=none");
  expect(fetch).not.toHaveBeenCalled();
});

it("keeps the destination and requests no profile when Forge is absent from the token", () => {
  state.token = bearer([]);
  renderProtectedRoute();
  expect(screen.getByText("Нет доступа")).toBeVisible();
  expect(screen.queryByText("admitted-content")).toBeNull();
  expect(screen.queryByText("login-required")).toBeNull();
  expect(fetch).not.toHaveBeenCalled();
});

it("hides private data while a token that expired during SSO renewal is replaced", () => {
  vi.useFakeTimers({ toFake: ["Date", "performance", "setTimeout", "clearTimeout"] });
  state.token = bearer(["ci-cd"], Math.floor(Date.now() / 1000 + 10) * 1000);
  renderProtectedRoute();
  expect(screen.getByText("admitted-content")).toBeVisible();
  act(() => vi.advanceTimersByTime(10_000));
  expect(screen.getByText("admitted-content")).not.toBeVisible();
  expect(state.clear).not.toHaveBeenCalled();
  expect(state.retire).not.toHaveBeenCalled();
  expect(fetch).not.toHaveBeenCalled();
});
