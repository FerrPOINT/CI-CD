import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook } from "@testing-library/react";
import type { PropsWithChildren } from "react";
import { expect, it, vi } from "vitest";
import { api } from "@/api/client";
import { useDeleteRelease } from "./releases-query";

vi.mock("@/api/client", () => ({ api: vi.fn() }));

it("escapes repository and tag and refreshes only the affected release list after success", async () => {
  const client = new QueryClient();
  client.setQueryData(["releases", "group/repo"], []);
  client.setQueryData(["releases", "group/other"], []);
  const wrapper = ({ children }: PropsWithChildren) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  );
  const { result } = renderHook(() => useDeleteRelease("group/repo"), { wrapper });
  vi.mocked(api).mockRejectedValueOnce(new Error("403"));
  await act(async () => {
    await expect(result.current.mutateAsync("release/v1")).rejects.toThrow("403");
  });
  expect(client.getQueryState(["releases", "group/repo"])?.isInvalidated).toBe(false);

  vi.mocked(api).mockResolvedValueOnce({ deleted: "release-1" });
  await act(async () => {
    await result.current.mutateAsync("release/v1");
  });
  expect(api).toHaveBeenLastCalledWith(
    "/repos/group%2Frepo/releases/release%2Fv1",
    { method: "DELETE" },
  );
  expect(client.getQueryState(["releases", "group/repo"])?.isInvalidated).toBe(true);
  expect(client.getQueryState(["releases", "group/other"])?.isInvalidated).toBe(false);
  client.clear();
});
