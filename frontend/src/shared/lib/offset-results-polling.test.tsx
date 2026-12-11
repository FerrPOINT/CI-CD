import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook } from "@testing-library/react";
import type { PropsWithChildren } from "react";
import { expect, it, vi } from "vitest";
import { useOffsetResults } from "./offset-results";

const layout = vi.hoisted(() => ({ mobile: true }));
vi.mock("@pdlc/ui/ui", async (original) => ({
  ...await original<typeof import("@pdlc/ui/ui")>(),
  usePageCapacity: () => ({ ref: () => {}, mobile: layout.mobile, ready: true, size: 20, height: 600 }),
}));

it("polls only the visible page and retains the mobile continuation", async () => {
  vi.useFakeTimers();
  const rows = Array.from({ length: 60 }, (_, index) => ({ id: index }));
  const load = vi.fn(async (limit: number, offset: number, signal: AbortSignal) => {
    signal.throwIfAborted();
    return { items: rows.slice(offset, offset + limit), total: rows.length };
  });
  const client = new QueryClient();
  const wrapper = ({ children }: PropsWithChildren) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
  const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
  const { result, rerender, unmount } = renderHook(() => useOffsetResults({
    key: ["repository-syncs", "state=enabled"],
    anchor: 0,
    rowHeight: 84,
    load,
    refetchInterval: 5000,
    retainOnRefreshFailure: true,
    onOffsetChange: () => {},
  }), { wrapper });
  try {
    await advance(10);
    for (let page = 1; page <= 2; page++) {
      act(() => result.current.navigation.loadMore());
      await advance(10);
    }
    expect(result.current.items).toEqual(rows);
    expect(load.mock.calls.map((call) => call[1])).toEqual([0, 20, 40]);

    layout.mobile = false;
    rerender();
    expect(result.current.items).toEqual(rows.slice(0, 20));
    expect(load).toHaveBeenCalledTimes(3);
    await advance(10_000);
    expect(load.mock.calls.slice(3).map((call) => call[1])).toEqual([0, 0]);

    layout.mobile = true;
    rerender();
    await advance(10);
    expect(result.current.items).toEqual(rows);
    expect(load).toHaveBeenCalledTimes(5);
  } finally {
    unmount();
    client.clear();
    vi.useRealTimers();
  }
});
