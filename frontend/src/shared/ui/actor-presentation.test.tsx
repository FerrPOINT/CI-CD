import { render, screen, waitFor } from "@testing-library/react";
import { ApplicationAccessProvider } from "@pdlc/ui/auth";
import { afterEach, expect, it, vi } from "vitest";
import { browserToken } from "@/test/application-access";
import { ActorPresentation } from "./actor-presentation";

afterEach(() => vi.unstubAllGlobals());

it("presents native central actors and owner-mapped local identities without changing recorded labels", async () => {
  const native = "01a24b0f-7cbf-72cb-8051-282e0fefa1fd";
  const local = "01a24b17-40fc-7373-8961-3caea7b12b99";
  const issuer = "https://auth.test";
  const token = browserToken({ issuer, subject: "forge-viewer" });
  const fetch = vi.fn<(url: URL) => Promise<Response>>().mockImplementation(async (url) => {
    const identities: Record<string, unknown> = {
      [native]: { display_name: "Разработчик", kind: "agent", avatar_png: null,
        agent_theme: { icon: "code", color: "#2563EB", path: "M3 3v18h18" } },
      [local]: { display_name: "Ревьюер", kind: "agent", avatar_png: null,
        agent_theme: { icon: "shield", color: "#2563EB", path: "M3 3v18h18" } },
    };
    return Response.json(Object.fromEntries(url.searchParams.get("subjects")!.split(",").map(id => [id, identities[id]])));
  });
  vi.stubGlobal("fetch", fetch);
  render(<ApplicationAccessProvider issuer={issuer} token={token}>
    <ActorPresentation name={`central:${native}`} subject={null} />
    <ActorPresentation name="recorded-reviewer" subject={local} />
    <ActorPresentation name="External tool" />
  </ApplicationAccessProvider>);
  await waitFor(() => {
    expect(screen.getByText("Разработчик")).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Разработчик" })).toHaveAttribute("data-workflow-icon", "code");
    expect(screen.getByRole("img", { name: "Ревьюер" })).toHaveAttribute("data-workflow-icon", "shield");
  });
  expect(screen.queryByText(`central:${native}`)).not.toBeInTheDocument();
  expect(screen.getByText("External tool")).toBeInTheDocument();
  expect(fetch.mock.calls.map(([url]) => url.searchParams.get("subjects")!.split(",")).flat().sort()).toEqual([native, local].sort());
});
