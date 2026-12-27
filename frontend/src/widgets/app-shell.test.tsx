import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { applicationAccessFixture } from "@/test/application-access";
const accessActor = vi.hoisted(() => ({
  role: "admin" as "user" | "admin",
  applications: ["ci-cd"],
}));
vi.mock("@pdlc/ui/auth", async (original) => ({
  ...(await original<object>()),
  useApplicationAccess: () => applicationAccessFixture(accessActor),
}));
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { ThemeProvider } from "@pdlc/ui/lib";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const authState = vi.hoisted(() => ({
  logout: vi.fn(),
  session: {
    access_token: "access-token",
    expires_at: 2_000_000_000,
    username: "admin",
  },
}));

const workspaceRequest = vi.hoisted(() => vi.fn());
vi.mock("@/api/client", () => ({ api: workspaceRequest }));

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, options?: { defaultValue?: string }) =>
      options?.defaultValue ?? key,
  }),
}));

vi.mock("@/shared/auth/auth-provider", () => ({
  ssoConfig: { issuer: "https://auth.forge.test" },
  useAuth: () => ({
    status: "authenticated",
    session: authState.session,
    logout: authState.logout,
    acceptSso: vi.fn(),
    invalidate: vi.fn(),
  }),
}));

vi.mock("@pdlc/ui/ui", async () => {
  const actual =
    await vi.importActual<typeof import("@pdlc/ui/ui")>("@pdlc/ui/ui");
  return {
    ...actual,
    PlatformMark: () => <span aria-hidden>mark</span>,
    ServiceSwitcher: () => <button type="button">services</button>,
    ThemeToggle: () => <button type="button">theme</button>,
  };
});

import { AppShell } from "./app-shell";

function renderShell(path = "/") {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: 0 } },
  });
  return render(
    <QueryClientProvider client={client}>
    <ThemeProvider>
      <MemoryRouter initialEntries={[path]}>
        <Routes>
          <Route element={<AppShell />}>
            <Route path="*" element={<div>outlet</div>} />
          </Route>
        </Routes>
      </MemoryRouter>
    </ThemeProvider>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  workspaceRequest.mockReset();
  workspaceRequest.mockImplementation(async (path: string) => {
    if (path.startsWith("/view-spaces?")) return { spaces: [], total: 0 };
    if (path.startsWith("/view-projects?") || path.startsWith("/workspace-spaces?")) {
      return { items: [], total: 0 };
    }
    throw new Error("Unexpected catalog request: " + path);
  });
  authState.logout.mockReset();
  authState.logout.mockResolvedValue(undefined);
  authState.session.username = "admin";
  vi.stubGlobal("fetch", vi.fn(async (url: URL | string) =>
    String(url) === "https://auth.forge.test/auth/v2/account/presentation"
      ? Response.json({ id: 'forge-operator', display_name: authState.session.username, avatar_png: null })
      : new Response(null, { status: 404 }),
  ));
});

afterEach(() => {
  vi.unstubAllEnvs();
  cleanup();
  vi.unstubAllGlobals();
});

describe("AppShell navigation", () => {
  it("keeps the home link neutral when the dashboard is current", () => {
    renderShell("/repository-syncs?view_spaces=all");

    const home = screen.getByRole("link", { name: "app.name" });
    const dashboard = screen.getByRole("link", { name: "navigation.dashboard" });
    expect(home).toHaveAttribute("href", "/?view_spaces=all");
    expect(dashboard).not.toHaveAttribute("aria-current");

    fireEvent.click(dashboard);

    expect(dashboard).toHaveAttribute("aria-current", "page");
    expect(home).not.toHaveAttribute("aria-current");
  });

  it("shares the utility disclosure between desktop and mobile", async () => {
    renderShell();
    fireEvent.click(screen.getByRole("button", { name: "Служебное" }));
    fireEvent.click(screen.getByRole("button", { name: "Открыть навигацию" }));
    const dialog = await screen.findByRole("dialog");
    const utility = within(dialog).getByRole("button", { name: "Служебное" });
    expect(utility).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(utility);
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
    expect(screen.getByRole("button", { name: "Служебное" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );
  });

  it("marks the parent section active on a direct nested route", () => {
    renderShell("/catalog/repositories/platform-core?tab=compare");

    expect(
      screen.getByRole("link", { name: "Все репозитории" }),
    ).toHaveAttribute("aria-current", "page");
    expect(
      screen.getByRole("link", { name: "navigation.dashboard" }),
    ).not.toHaveAttribute("aria-current");
    expect(screen.getByText("outlet").parentElement).toHaveAttribute(
      "data-page-layout",
      "wide",
    );
  });

  it("uses the shared readable work-area mode for settings", () => {
    renderShell("/settings");

    expect(screen.getByText("outlet").parentElement).toHaveAttribute(
      "data-page-layout",
      "reading",
    );
  });

  it.each([
    ["/pipelines/pipeline-1", "wide"],
    ["/catalog/repositories/platform/pulls/1", "detail-with-aside"],
    ["/catalog/repositories/platform/pulls/1?view=files", "wide"],
    ["/catalog/repositories/platform/pulls/1?view=overview", "detail-with-aside"],
    ["/catalog/repositories/platform?tab=pulls", "wide"],
    ["/delivery-configs/project-1/pipelines", "wide"],
  ])("uses the semantic mode %s -> %s", (path, mode) => {
    renderShell(path);

    expect(screen.getByText("outlet").parentElement).toHaveAttribute(
      "data-page-layout",
      mode,
    );
  });

  it("uses an accessible focus-managed mobile drawer", async () => {
    renderShell();
    const trigger = screen.getByRole("button", {
      name: "Открыть навигацию",
    });

    fireEvent.click(trigger);

    const dialog = await screen.findByRole("dialog", {
      name: "app.name",
    });
    expect(
      within(dialog).getByRole("navigation", { name: "navigation.main" }),
    ).toBeInTheDocument();
    expect(dialog.contains(document.activeElement)).toBe(true);

    fireEvent.keyDown(document, { key: "Escape" });

    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "app.name" }),
      ).not.toBeInTheDocument(),
    );
    await waitFor(() => expect(trigger).toHaveFocus());
  });

  it("[REQ-AUTH-001] exposes the current user once in the account menu and signs out", async () => {
    renderShell();
    expect(screen.queryByText("admin")).not.toBeInTheDocument();
    fireEvent.keyDown(
      screen.getByRole("button", { name: "Аккаунт" }),
      {
        key: "ArrowDown",
      },
    );
    const menu = screen.getByRole("menu", { hidden: true });
    expect(menu).toHaveAttribute("data-state", "open");
    expect(await within(menu).findAllByText("admin")).toHaveLength(1);
    fireEvent.click(
      within(menu).getByRole("menuitem", { name: "Выйти" }),
    );
    expect(authState.logout).toHaveBeenCalledOnce();
  });

  it("closes the drawer after following a navigation link", async () => {
    renderShell();
    const trigger = screen.getByRole("button", {
      name: "Открыть навигацию",
    });
    fireEvent.click(trigger);
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("link", { name: "Пространства" }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
    const spaces = screen.getByRole("link", { name: "Пространства" });
    expect(spaces).toHaveAttribute("href", "/spaces");
    expect(spaces).toHaveAttribute("aria-current", "page");
    expect(trigger).toHaveFocus();
  });

  it("closes the drawer on desktop resize and removes its media listener on unmount", async () => {
    const media = {
      matches: false,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    };
    vi.stubGlobal(
      "matchMedia",
      vi.fn(() => media),
    );
    const { unmount } = renderShell();
    fireEvent.click(screen.getByRole("button", { name: "Открыть навигацию" }));
    await screen.findByRole("dialog");
    const listener = media.addEventListener.mock.calls.at(-1)![1] as () => void;
    media.matches = true;
    act(() => listener());
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
    expect(document.body).not.toHaveStyle({ pointerEvents: "none" });
    unmount();
    expect(media.removeEventListener).toHaveBeenCalledWith("change", listener);
  });

  it("loads the platform catalog and the workspace navigation page", async () => {
    const { container } = renderShell();
    const header = screen.getByRole("banner");
    expect(container.querySelectorAll("[data-platform-header]")).toHaveLength(
      1,
    );
    expect(
      [...header.querySelectorAll("[data-platform-header-slot]")].map((slot) =>
        slot.getAttribute("data-platform-header-slot"),
      ),
    ).toEqual(["leading", "services", "context", "actions"]);
    expect(header.parentElement).toBe(container.firstElementChild);
    expect(
      within(header).getByRole("button", {
        name: "Открыть список сервисов: CI/CD",
      }),
    ).toBeInTheDocument();
    expect(
      within(header).getByRole("link", { name: "app.name" }),
    ).toHaveAttribute("href", "/");
    expect(container.querySelector("aside")).not.toContainElement(header);
    expect(container.querySelector("aside")).not.toHaveTextContent("admin");
    expect(await screen.findByRole("navigation", { name: "Проекты" })).toBeInTheDocument();
    expect(workspaceRequest).toHaveBeenCalledWith(
      expect.stringMatching(/^\/view-spaces\?limit=10&offset=0&q=$/),
      { signal: expect.any(AbortSignal) },
    );
    expect(workspaceRequest).toHaveBeenCalledWith(
      expect.stringMatching(/^\/view-projects\?limit=10&offset=0&q=$/),
      { signal: expect.any(AbortSignal) },
    );
    for (const endpoint of ["/view-spaces?", "/view-projects?"]) {
      expect(workspaceRequest.mock.calls.filter(([path]) => path.startsWith(endpoint))).toHaveLength(1);
    }
    expect(workspaceRequest.mock.calls.some(([path]) => path.startsWith("/workspace-spaces?"))).toBe(false);
  });

  it("keeps a long identity outside header layout and closes the account menu with Escape", async () => {
    authState.session.username =
      "long-account-name-that-must-not-expand-the-platform-header@example.test";
    renderShell();
    fireEvent.keyDown(
      screen.getByRole("button", { name: "Аккаунт" }),
      {
        key: "ArrowDown",
      },
    );
    expect(
      await within(screen.getByRole("menu", { hidden: true })).findByText(
        authState.session.username,
      ),
    ).toBeInTheDocument();
    fireEvent.keyDown(document, { key: "Escape" });
    expect(
      screen.queryByRole("menu", { hidden: true }),
    ).not.toBeInTheDocument();
  });
});

it("uses the shared Base sidebar and compact-state contract", () => {
  renderShell();
  const shell = document.querySelector("[data-base-shell]")!;
  expect(document.querySelectorAll("aside")).toHaveLength(1);
  expect(shell.getAttribute("data-sidebar-mode")).toBe("expanded");
  fireEvent.click(screen.getByRole("button", { name: "Свернуть меню" }));
  expect(shell.getAttribute("data-sidebar-mode")).toBe("compact");
  fireEvent.click(screen.getByRole("button", { name: "Развернуть меню" }));
  expect(shell.getAttribute("data-sidebar-mode")).toBe("expanded");
});
