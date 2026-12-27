import {
  queryOptions,
  useQueries,
  useQuery,
  useQueryClient,
  hashKey,
  type QueryKey,
} from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { alignPageOffset, countedPageBounds, usePageCapacity } from "@pdlc/ui/ui";
import { ApiError } from "@/api/client";
import { sessionRevision } from "@/api/auth";

interface OffsetPage<T> {
  items: T[];
  total?: number;
  hasNext?: boolean;
}

type PagePosition = number | string;
type LoadedPage<Page> = { page: Page; position: PagePosition; key: QueryKey };

function isTransient(error: unknown) {
  return error instanceof ApiError && (error.kind === "network" || error.status >= 500);
}

export function parseOffset(value: string | null) {
  const offset = Number(value);
  return Number.isSafeInteger(offset) && offset >= 0 && offset <= 0xffffffff
    ? offset
    : 0;
}

export function useOffsetResults<
  Page extends OffsetPage<{ id: string | number }>,
>({
  key,
  search,
  anchor,
  rowHeight,
  load,
  enabled = true,
  requestReady = true,
  refetchInterval,
  rowLimit = 100,
  isActive,
  retainOnRefreshFailure = false,
  selectNextCursor,
  onOffsetChange,
}: {
  key: QueryKey;
  search?: string;
  anchor: number;
  rowHeight: number;
  load: (limit: number, offset: number, signal: AbortSignal, cursor?: string) => Promise<Page>;
  enabled?: boolean;
  requestReady?: boolean;
  refetchInterval?: number;
  rowLimit?: number;
  isActive?: (row: Page["items"][number]) => boolean;
  retainOnRefreshFailure?: boolean;
  selectNextCursor?: (page: Page) => string | null;
  onOffsetChange: (offset: number, replace?: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const [continuation, setContinuation] = useState<{ list: string; position: PagePosition }>();
  const revision = sessionRevision();
  const { ref, size, height, ready, mobile } = usePageCapacity(rowHeight, rowLimit, { serverPage: true });
  const offset = alignPageOffset(anchor, size);
  const firstOffset = mobile ? 0 : offset;
  const nextCursor = mobile ? selectNextCursor : undefined;
  const authority = [...key, revision];
  const scope = [...authority, Boolean(nextCursor)];
  const request = search === undefined ? scope : [...scope, search];
  const pageKey = (position: PagePosition) => [...request, size, position];
  const options = (position: PagePosition) => queryOptions<LoadedPage<Page>>({
    queryKey: pageKey(position),
    enabled: ready && enabled && requestReady,
    retry: false,
    ...(nextCursor && { refetchOnWindowFocus: false, refetchOnReconnect: false }),
    refetchInterval: isActive
      ? current => current.state.data?.page.items.some(isActive) ? 3000 : false
      : refetchInterval,
    queryFn: async ({ queryKey, signal }): Promise<LoadedPage<Page>> => {
      try {
        const page = await (typeof position === "string"
          ? load(size, 0, signal, position)
          : load(size, position, signal));
        return { page, position, key: pageKey(position) };
      } catch (error) {
        if (!signal.aborted && error instanceof ApiError && (error.status === 401 || error.status === 403)) {
          const deniedHash = hashKey(queryKey);
          const cache = queryClient.getQueryCache();
          void queryClient.cancelQueries({ queryKey: authority, predicate: query => query.queryHash !== deniedHash });
          // The first page must retain the denial after its continuations disappear.
          for (const query of cache.findAll({ queryKey: authority })) {
            query.setState({ data: undefined, dataUpdatedAt: 0, error, status: "error" });
          }
        }
        throw error;
      }
    },
  });
  const first = useQuery<LoadedPage<Page>>({
    ...options(firstOffset),
    ...((!mobile || search !== undefined) && {
      placeholderData: (previous, previousQuery) => {
        if (!previousQuery) return undefined;
        const previousScope = previousQuery.queryKey.slice(0, search === undefined ? -2 : -3);
        if (hashKey(previousScope) !== hashKey(scope)) return undefined;
        if (queryClient.getQueryState(previousQuery.queryKey) !== previousQuery.state) return undefined;
        if (search !== undefined && previousQuery.state.status !== "success") return undefined;
        return previous;
      },
    }),
  });
  const list = hashKey(pageKey(firstOffset));
  const requested = continuation?.list === list && !first.isPlaceholderData ? continuation.position : undefined;
  const append = mobile || Boolean(first.data && first.data.page.total === undefined);
  const nextPosition = (loaded: LoadedPage<Page> | undefined) => {
    if (!loaded) return undefined;
    const { page, position } = loaded;
    if (nextCursor) return nextCursor(page) ?? undefined;
    const { items, total, hasNext } = page;
    if (typeof position !== "number" || !items.length) return undefined;
    const next = position + items.length;
    return (hasNext ?? (total !== undefined && next < total)) ? next : undefined;
  };
  const positions: PagePosition[] = [];
  const previousPages: Page[] = [];
  const cachePrefix = first.data?.key.slice(0, -1) ?? pageKey(firstOffset).slice(0, -1);
  const visited = new Set<PagePosition>([first.data?.position ?? firstOffset]);
  if (append) {
    let position = nextPosition(first.data);
    while (position !== undefined && !visited.has(position)) {
      const cached = queryClient.getQueryData<LoadedPage<Page>>([...cachePrefix, position]);
      if (!cached && position !== requested) break;
      positions.push(position);
      visited.add(position);
      if (cached && first.isPlaceholderData) previousPages.push(cached.page);
      position = nextPosition(cached);
    }
  }
  const continuationQueries = useQueries({
    queries: first.isPlaceholderData ? [] : positions.map(position => queryOptions<LoadedPage<Page>>({
      ...options(position),
      refetchOnMount: current => current.state.isInvalidated,
    })),
  });
  const queries = [first, ...continuationQueries];
  const last = queries.at(-1);
  const loadMoreError = Boolean(continuationQueries.length && last?.isLoadingError && isTransient(last.error));
  const retain = (decision: typeof first) =>
    retainOnRefreshFailure && decision.isRefetchError && isTransient(decision.error);
  const refreshError = queries.some(retain);
  const error = queries.find(
    decision => decision.error && !retain(decision) && !(decision === last && loadMoreError),
  )?.error ?? null;
  const pending = enabled && (!requestReady || first.isPending || (!mobile && !first.data && first.isFetching));
  const unavailable = error !== null;
  const pages = !enabled || unavailable || pending ? []
    : first.isPlaceholderData && first.data ? [first.data.page, ...previousPages]
    : queries.flatMap(decision => decision.data ? [decision.data.page] : []);
  const confirmedOffset = pages.length ? first.data?.position : undefined;
  const visibleOffset = !mobile && typeof confirmedOffset === "number" ? confirmedOffset : offset;
  const total = pages[0]?.total;
  const { pageCount, lastOffset } = total === undefined ? {} : countedPageBounds(total, size);
  useEffect(() => {
    if (!mobile && !first.isPlaceholderData && total !== undefined && lastOffset !== undefined && offset > lastOffset) {
      // Keep the last record visible when the measured page size changes.
      onOffsetChange(Math.max(0, total - 1), true);
    }
  }, [lastOffset, mobile, offset, onOffsetChange, first.isPlaceholderData, total]);
  const next = nextPosition(last?.data);
  const items: Page["items"] = Array.from(
    new Map(
      pages.flatMap((page) => page.items).map((item) => [item.id, item]),
    ).values(),
  ) as Page["items"];
  return {
    ref,
    minHeight: mobile ? undefined : height,
    items,
    total: total ?? 0,
    first: pages[0],
    error,
    size,
    offset: visibleOffset,
    pending,
    unavailable,
    refreshError,
    retry: () => {
      for (const decision of queries) void decision.refetch({ cancelRefetch: false });
    },
    navigation: {
      mobile,
      page: mobile ? Math.max(1, pages.length) : alignPageOffset(visibleOffset, size) / size + 1,
      ...(mobile || pageCount === undefined
        ? { hasNext: !unavailable && ((positions.length > 0 && !last?.data) || next !== undefined && !visited.has(next)) }
        : { pageCount, numbered: true }),
      // Pagination stays interactive while the already visible page refreshes.
      pending: pending || first.isPlaceholderData ||
        Boolean(continuationQueries.length && last?.isPending && last.isFetching),
      loadMore: () => {
        if (pending || first.isPlaceholderData) return;
        if (loadMoreError) void last?.refetch({ cancelRefetch: false });
        else if (next !== undefined && !visited.has(next)) setContinuation({ list, position: next });
      },
      loadMoreError,
      onPageChange: (page: number) => onOffsetChange((page - 1) * size),
    },
  };
}
