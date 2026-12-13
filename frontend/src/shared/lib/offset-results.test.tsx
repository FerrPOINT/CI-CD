import { focusManager, onlineManager, QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook, waitFor } from "@testing-library/react";
import { type PropsWithChildren } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { useOffsetResults } from "./offset-results";

afterEach(() => {
  focusManager.setFocused(undefined);
  onlineManager.setOnline(true);
  vi.unstubAllGlobals();
});

it("keeps the pagination controls usable during a background refresh", async () => {
  type Page = { items: { id: string; status: string }[]; total: number };
  const first: Page = { items: [{ id: "run", status: "running" }], total: 25 };
  const updated: Page = { items: [{ id: "run", status: "success" }], total: 25 };
  let finishRefresh: (page: Page) => void = () => {};
  const load = vi.fn<() => Promise<Page>>()
    .mockResolvedValueOnce(first)
    .mockImplementationOnce(() => new Promise(resolve => { finishRefresh = resolve; }));
  const client = new QueryClient();
  const { result } = renderHook(() => useOffsetResults({
    key: ["background-refresh"],
    anchor: 0,
    rowHeight: 65,
    load,
    onOffsetChange: vi.fn(),
  }), {
    wrapper: ({ children }: PropsWithChildren) => <QueryClientProvider client={client}>{children}</QueryClientProvider>,
  });
  act(() => result.current.ref(document.createElement("div")));
  await waitFor(() => expect(result.current.items).toEqual(first.items));
  act(() => { void client.invalidateQueries({ queryKey: ["background-refresh"] }); });
  await waitFor(() => expect(load).toHaveBeenCalledTimes(2));
  expect(result.current.items).toEqual(first.items);
  expect(result.current.navigation.pending).toBe(false);
  act(() => finishRefresh(updated));
  await waitFor(() => expect(result.current.items).toEqual(updated.items));
});

it("keeps the previous desktop page inside the filter scope", async () => {
  vi.stubGlobal("innerHeight", 420);
  type Page = { items: { id: string }[]; total: number };
  let resolvePage: (page: Page) => void = () => {};
  const load = vi.fn<(limit: number, offset: number) => Promise<Page>>()
    .mockResolvedValueOnce({ items: [{ id: "first" }], total: 25 })
    .mockImplementationOnce(() => new Promise(resolve => { resolvePage = resolve; }))
    .mockResolvedValueOnce({ items: [{ id: "filtered" }], total: 1 });
  const client = new QueryClient();
  const changeOffset = vi.fn();
  const { result, rerender } = renderHook(({ anchor, filter }) => useOffsetResults({
    key: ["view", filter],
    anchor,
    rowHeight: 65,
    load,
    onOffsetChange: changeOffset,
  }), {
    initialProps: { anchor: 0, filter: "all" },
    wrapper: ({ children }: PropsWithChildren) => <QueryClientProvider client={client}>{children}</QueryClientProvider>,
  });
  act(() => result.current.ref(document.createElement("div")));
  await waitFor(() => expect(result.current.items).toEqual([{ id: "first" }]));
  rerender({ anchor: result.current.size, filter: "all" });
  expect(result.current.items).toEqual([{ id: "first" }]);
  expect(result.current.pending).toBe(false);
  expect(result.current.navigation.pending).toBe(true);
  expect(result.current.navigation.page).toBe(1);
  act(() => resolvePage({ items: [{ id: "second" }], total: 25 }));
  await waitFor(() => expect(result.current.items).toEqual([{ id: "second" }]));
  expect(result.current.navigation.page).toBe(2);
  rerender({ anchor: 0, filter: "failed" });
  expect(result.current.items).toEqual([]);
  await waitFor(() => expect(result.current.items).toEqual([{ id: "filtered" }]));
});

it("keeps an offset page when the viewport switches between desktop and mobile", async () => {
  let mobile = false;
  vi.stubGlobal("matchMedia", () => ({
    get matches() { return mobile; },
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  }));
  const rows = Array.from({ length: 21 }, (_, id) => ({ id }));
  const load = vi.fn(async (limit: number, offset: number) => ({
    items: rows.slice(offset, offset + limit), total: rows.length,
  }));
  const client = new QueryClient();
  const { result } = renderHook(() => useOffsetResults({
    key: ["repository-catalog"],
    search: "",
    anchor: 0,
    rowHeight: 72,
    load,
    onOffsetChange: vi.fn(),
  }), {
    wrapper: ({ children }: PropsWithChildren) => <QueryClientProvider client={client}>{children}</QueryClientProvider>,
  });
  const resize = async (narrow: boolean) => {
    mobile = narrow;
    act(() => window.dispatchEvent(new Event("resize")));
    await waitFor(() => expect(result.current.navigation.mobile).toBe(narrow));
  };

  act(() => result.current.ref(document.createElement("div")));
  await waitFor(() => expect(result.current.items).toEqual(rows.slice(0, 20)));
  await resize(true);
  expect(result.current.items).toEqual(rows.slice(0, 20));
  expect(load.mock.calls).toEqual([[20, 0, expect.any(AbortSignal)]]);

  vi.stubGlobal("innerHeight", 560);
  await act(async () => {
    window.dispatchEvent(new Event("resize"));
    await new Promise(requestAnimationFrame);
  });
  expect(result.current.items).toEqual(rows.slice(0, 20));
  expect(load.mock.calls).toEqual([[20, 0, expect.any(AbortSignal)]]);

  act(() => result.current.navigation.loadMore());
  await waitFor(() => expect(result.current.items).toEqual(rows));
  expect(result.current.navigation).toMatchObject({ mobile: true, hasNext: false });
  expect(load.mock.calls).toEqual([[20, 0, expect.any(AbortSignal)], [20, 20, expect.any(AbortSignal)]]);

  await resize(false);
  expect(result.current.items).toEqual(rows.slice(0, 20));
  expect(result.current.navigation).toMatchObject({ numbered: true, pageCount: 2 });
  await resize(true);
  expect(result.current.items).toEqual(rows);
  expect(load).toHaveBeenCalledTimes(2);
});

it("continues the same mobile audit view when events are written before every scroll", async () => {
  let mobile = true;
  vi.stubGlobal("matchMedia", () => ({
    get matches() { return mobile; },
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  }));
  const original = Array.from({ length: 65 }, (_, index) => ({ id: 65 - index }));
  const rows = [...original];
  const load = vi.fn(async (limit: number, offset: number, signal: AbortSignal, cursor?: string) => {
    signal.throwIfAborted();
    const [through, before] = cursor?.split(":").map(Number) ?? [rows[0].id, Infinity];
    const matching = rows.filter(({ id }) => id <= through);
    const earlier = matching.filter(({ id }) => id < before);
    const items = earlier.slice(offset, offset + limit);
    return {
      items,
      ...(!cursor && { total: matching.length }),
      next_cursor: offset + limit < earlier.length ? `${through}:${items.at(-1)!.id}` : null,
    };
  });
  const client = new QueryClient();
  const { result } = renderHook(
    () =>
      useOffsetResults({
        key: ["audit-log"],
        anchor: 0,
        rowHeight: 62,
        load,
        selectNextCursor: (page) => page.next_cursor,
        onOffsetChange: vi.fn(),
      }),
    {
      wrapper: ({ children }: PropsWithChildren) => (
        <QueryClientProvider client={client}>{children}</QueryClientProvider>
      ),
    },
  );
  act(() => result.current.ref(document.createElement("div")));
  await waitFor(() => expect(result.current.items.length).toBeGreaterThan(0));
  const size = result.current.size;
  expect(result.current.items).toEqual(original.slice(0, size));
  expect(result.current.navigation).toMatchObject({ mobile: true, hasNext: true });

  const cursors: (string | undefined)[] = [undefined];
  for (let start = size; start < original.length; start += size) {
    cursors.push(`${original[0].id}:${original[start - 1].id}`);
    rows.unshift({ id: rows[0].id + 1 });
    act(() => result.current.navigation.loadMore());
    await waitFor(() => expect(result.current.items).toEqual(original.slice(0, start + size)));
  }
  expect(result.current.navigation).toMatchObject({ mobile: true, hasNext: false });
  expect(load.mock.calls.map(([, offset, , cursor]) => [offset, cursor])).toEqual(
    cursors.map((cursor) => [0, cursor]),
  );
  expect(result.current.total).toBe(original.length);

  rows.unshift({ id: rows[0].id + 1 });
  await act(async () => {
    focusManager.setFocused(false);
    focusManager.setFocused(true);
  });
  expect(load).toHaveBeenCalledTimes(cursors.length);
  await act(async () => {
    onlineManager.setOnline(false);
    onlineManager.setOnline(true);
  });
  expect(load).toHaveBeenCalledTimes(cursors.length);
  expect(result.current.items).toEqual(original);

  act(() => result.current.retry());
  await waitFor(() => expect(result.current.items[0]).toEqual(rows[0]));

  const readsBeforeResize = load.mock.calls.length;
  mobile = false;
  act(() => window.dispatchEvent(new Event("resize")));
  await waitFor(() => expect(result.current.navigation.mobile).toBe(false));
  await waitFor(() => expect(result.current.items).toEqual(rows.slice(0, size)));
  expect(load.mock.calls.slice(readsBeforeResize)).toEqual([[size, 0, expect.any(AbortSignal)]]);
});

it("keeps mobile search rows during replacement without loading more of the old search", async () => {
  vi.stubGlobal("matchMedia", () => ({
    matches: true,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  }));
  type Page = { items: { id: string }[]; hasNext: boolean; total: number };
  let resolveSearch: (page: Page) => void = () => {};
  const load = vi.fn<(search: string, offset: number) => Promise<Page>>()
    .mockResolvedValueOnce({ items: [{ id: "first" }], hasNext: true, total: 2 })
    .mockResolvedValueOnce({ items: [{ id: "second" }], hasNext: false, total: 2 })
    .mockImplementationOnce(() => new Promise(resolve => { resolveSearch = resolve; }));
  const client = new QueryClient();
  const { result, rerender } = renderHook(({ search }) => useOffsetResults({
    key: ["catalog"],
    search,
    anchor: 0,
    rowHeight: 72,
    load: (_limit, offset) => load(search, offset),
    onOffsetChange: vi.fn(),
  }), {
    initialProps: { search: "" },
    wrapper: ({ children }: PropsWithChildren) => <QueryClientProvider client={client}>{children}</QueryClientProvider>,
  });
  act(() => result.current.ref(document.createElement("div")));
  await waitFor(() => expect(result.current.items).toEqual([{ id: "first" }]));
  act(() => result.current.navigation.loadMore());
  await waitFor(() => expect(result.current.items).toEqual([{ id: "first" }, { id: "second" }]));
  rerender({ search: "match" });
  expect(result.current.items).toEqual([{ id: "first" }, { id: "second" }]);
  expect(result.current.navigation.pending).toBe(true);
  act(() => result.current.navigation.loadMore());
  expect(load.mock.calls).toEqual([["", 0], ["", 1], ["match", 0]]);
  act(() => resolveSearch({ items: [{ id: "match" }], hasNext: false, total: 1 }));
  await waitFor(() => expect(result.current.items).toEqual([{ id: "match" }]));
});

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

it("does not show previously loaded sync pages after access is revoked", async () => {
  type Page = { items: { id: string }[]; total: number };
  const key = ["repository-syncs", "project=private"];
  const client = new QueryClient();
  const allowed = { items: [{ id: "another-project" }], total: 1 };
  client.setQueryData(["repository-syncs", "project=public"], allowed);
  let rejectRefresh: (error: Error) => void = () => {};
  const load = vi.fn<(limit: number, offset: number) => Promise<Page>>()
    .mockResolvedValueOnce({ items: [{ id: "private-first" }], total: 42 })
    .mockResolvedValueOnce({ items: [{ id: "private-second" }], total: 42 })
    .mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectRefresh = reject; }))
    .mockImplementation(() => new Promise(() => {}));
  const { result, rerender, unmount } = renderHook(({ anchor }) => useOffsetResults({
    key,
    anchor,
    rowHeight: 72,
    load,
    onOffsetChange: vi.fn(),
    retainOnRefreshFailure: true,
  }), {
    initialProps: { anchor: 0 },
    wrapper: ({ children }: PropsWithChildren) => <QueryClientProvider client={client}>{children}</QueryClientProvider>,
  });
  try {
    act(() => result.current.ref(document.createElement("div")));
    await waitFor(() => expect(result.current.items).toEqual([{ id: "private-first" }]));
    const size = result.current.size;
    rerender({ anchor: size });
    await waitFor(() => expect(result.current.items).toEqual([{ id: "private-second" }]));
    act(() => { void client.invalidateQueries({ queryKey: key }); });
    await waitFor(() => expect(load).toHaveBeenCalledTimes(3));
    await act(async () => rejectRefresh(new ApiError({ kind: "api", status: 403, message: "Forbidden" })));
    await waitFor(() => expect(result.current.unavailable).toBe(true));
    expect(result.current.items).toEqual([]);
    rerender({ anchor: 0 });
    expect(result.current.items).toEqual([]);
    expect(client.getQueryData(["repository-syncs", "project=public"])).toEqual(allowed);
    load.mockRejectedValueOnce(new ApiError({ kind: "api", status: 503, message: "Unavailable" }));
    rerender({ anchor: size });
    await waitFor(() => expect(result.current.error).toMatchObject({ status: 503 }));
    expect(result.current.items).toEqual([]);
  } finally {
    unmount();
    client.clear();
  }
});

it("keeps a mobile continuation's access error until the user retries", async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: true, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  type Page = { items: { id: string }[]; total: number; hasNext: boolean };
  const key = ["repository-syncs", "project=private"];
  const client = new QueryClient();
  const publicKey = ["repository-syncs", "project=public"];
  const publicPage = { items: [{ id: "public" }], total: 1, hasNext: false };
  client.setQueryData(publicKey, publicPage);
  let denyContinuation: (error: Error) => void = () => {};
  const load = vi.fn<(limit: number, offset: number) => Promise<Page>>()
    .mockResolvedValueOnce({ items: [{ id: "private-first" }], total: 42, hasNext: true })
    .mockImplementationOnce(() => new Promise((_resolve, reject) => { denyContinuation = reject; }))
    .mockImplementation(() => new Promise(() => {}));
  const { result, unmount } = renderHook(() => useOffsetResults({
    key,
    anchor: 0,
    rowHeight: 72,
    load,
    onOffsetChange: vi.fn(),
  }), {
    wrapper: ({ children }: PropsWithChildren) => <QueryClientProvider client={client}>{children}</QueryClientProvider>,
  });
  try {
    act(() => result.current.ref(document.createElement("div")));
    await waitFor(() => expect(result.current.items).toEqual([{ id: "private-first" }]));
    expect(result.current.navigation).toMatchObject({ mobile: true, hasNext: true });
    act(() => result.current.navigation.loadMore());
    await waitFor(() => expect(load).toHaveBeenCalledTimes(2));
    await act(async () => denyContinuation(new ApiError({ kind: "api", status: 403, message: "Forbidden" })));
    await waitFor(() => expect(result.current.error).toMatchObject({ status: 403 }));
    expect(result.current.items).toEqual([]);
    expect(result.current.navigation).toMatchObject({ mobile: true, hasNext: false });
    expect(load.mock.calls.map(([, offset]) => offset)).toEqual([0, 1]);
    expect(client.getQueriesData({ queryKey: key }).every(([, data]) => data === undefined)).toBe(true);
    expect(client.getQueryData(publicKey)).toEqual(publicPage);

    load.mockResolvedValueOnce({ items: [{ id: "private-after-restore" }], total: 1, hasNext: false });
    act(() => result.current.retry());
    await waitFor(() => expect(result.current.items).toEqual([{ id: "private-after-restore" }]));
    expect(result.current.error).toBeNull();
    expect(load.mock.calls.map(([, offset]) => offset)).toEqual([0, 1, 0]);
  } finally {
    unmount();
    client.clear();
  }
});
