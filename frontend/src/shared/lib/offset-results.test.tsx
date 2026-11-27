import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook, waitFor } from "@testing-library/react";
import { type PropsWithChildren } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { useOffsetResults } from "./offset-results";

afterEach(() => vi.unstubAllGlobals());

it("keeps loaded records and waits for an explicit retry after a failed mobile page", async () => {
  vi.stubGlobal("matchMedia", () => ({
    matches: true,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  }));
  const first = { items: [{ id: "first" }], total: 2 };
  const second = { items: [{ id: "second" }], total: 2 };
  const load = vi
    .fn<(limit: number, offset: number) => Promise<typeof second>>()
    .mockResolvedValue(second)
    .mockResolvedValueOnce(first)
    .mockRejectedValueOnce(
      new ApiError({ kind: "api", status: 503, message: "Unavailable" }),
    );
  const client = new QueryClient();
  const { result } = renderHook(
    () =>
      useOffsetResults({
        key: ["fixture"],
        anchor: 0,
        rowHeight: 72,
        load,
        onOffsetChange: vi.fn(),
      }),
    {
      wrapper: ({ children }: PropsWithChildren) => (
        <QueryClientProvider client={client}>{children}</QueryClientProvider>
      ),
    },
  );
  act(() => result.current.ref(document.createElement("div")));
  await waitFor(() => expect(result.current.items).toEqual(first.items));
  act(() => result.current.navigation.loadMore());

  await waitFor(() => expect(result.current.navigation.loadMoreError).toBe(true));
  expect(result.current.items).toEqual(first.items);
  expect(load.mock.calls.map(([, offset]) => offset)).toEqual([0, 1]);

  act(() => result.current.navigation.loadMore());
  await waitFor(() =>
    expect(result.current.items).toEqual([...first.items, ...second.items]),
  );
  expect(load.mock.calls.map(([, offset]) => offset)).toEqual([0, 1, 1]);
  expect(result.current.navigation).toMatchObject({ mobile: true, hasNext: false });
});
