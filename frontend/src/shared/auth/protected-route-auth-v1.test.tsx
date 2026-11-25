import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ProtectedRoute } from "./protected-route";
import { applicationPolicyRequired } from "./application-policy";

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
vi.mock("./space-admission-boundary", () => ({
  SpaceAdmissionBoundary: ({ children }: { children: React.ReactNode }) => children,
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
beforeEach(() => {
  state.token = "header." + btoa(JSON.stringify({
    sub: "fixture-central-human",
    exp: Math.floor(Date.now() / 1000) + 300,
  })) + ".signature";
  state.retire.mockClear();
  state.clear.mockClear();
});
afterEach(() => {
  cleanup();
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("keeps Auth-v1 SSO admission without calling the absent application-access API", () => {
  vi.stubEnv("VITE_AUTH_APPLICATION_ACCESS_REQUIRED", undefined);
  const fetch = vi.fn();
  vi.stubGlobal("fetch", fetch);
  expect(applicationPolicyRequired()).toBe(false);
  renderProtectedRoute();
  expect(screen.getByText("admitted-content")).toBeTruthy();
  expect(screen.getByRole("status")).toHaveTextContent(/^\?view_spaces=all$/);
  expect(fetch).not.toHaveBeenCalled();
});

it("keeps an explicitly disabled deployment in the same legacy serving cohort", () => {
  vi.stubEnv("VITE_AUTH_APPLICATION_ACCESS_REQUIRED", "false");
  expect(applicationPolicyRequired()).toBe(false);
  renderProtectedRoute("/repository-syncs?view_spaces=all&view_projects=none");
  expect(screen.getByText("admitted-content")).toBeTruthy();
  expect(screen.getByRole("status")).toHaveTextContent("?view_spaces=all&view_projects=none");
});

it("uses the shared token deadline when application policy is disabled", () => {
  vi.useFakeTimers({ toFake: ["Date", "performance", "setTimeout", "clearTimeout"] });
  vi.setSystemTime(1_700_000_000_000);
  vi.stubEnv("VITE_AUTH_APPLICATION_ACCESS_REQUIRED", "false");
  const fetch = vi.fn();
  vi.stubGlobal("fetch", fetch);
  renderProtectedRoute("/repository-syncs?view_spaces=all&view_projects=all");

  act(() => vi.advanceTimersByTime(300_000 - 1));
  expect(state.clear).not.toHaveBeenCalled();
  expect(screen.getByText("admitted-content")).toBeVisible();
  act(() => vi.advanceTimersByTime(1));
  expect(screen.getByText("admitted-content")).not.toBeVisible();
  expect(state.clear).toHaveBeenCalledOnce();
  expect(state.retire).toHaveBeenCalledOnce();
  expect(fetch).not.toHaveBeenCalled();
});

it("does not fall back to legacy admission after a required-policy endpoint failure", async () => {
  vi.stubEnv("VITE_AUTH_APPLICATION_ACCESS_REQUIRED", "true");
  const fetch = vi.fn().mockResolvedValue(new Response("", { status: 404 }));
  vi.stubGlobal("fetch", fetch);
  renderProtectedRoute();
  await waitFor(() => expect(fetch).toHaveBeenCalled());
  await waitFor(() => expect(screen.getByRole("alert")).toBeTruthy());
  expect(screen.queryByText("admitted-content")).toBeNull();
  expect(fetch.mock.calls[0]![0]).toBe("https://auth.fixture.test/auth/access");
});

it("rejects an invalid deployment policy instead of selecting a permissive default", () => {
  vi.stubEnv("VITE_AUTH_APPLICATION_ACCESS_REQUIRED", "not-a-policy");
  expect(() => applicationPolicyRequired()).toThrow("Invalid application access requirement");
});
