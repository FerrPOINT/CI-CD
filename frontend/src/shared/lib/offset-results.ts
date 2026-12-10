import {
  useInfiniteQuery,
  useQueryClient,
  hashKey,
  type InfiniteData,
  type QueryKey,
} from "@tanstack/react-query";
import { useEffect } from "react";
import { alignPageOffset, countedPageBounds, usePageCapacity } from "@pdlc/ui/ui";
import { ApiError } from "@/api/client";
import { sessionRevision } from "@/api/auth";

interface OffsetPage<T> {
  items: T[];
  total?: number;
  hasNext?: boolean;
}

export function useOffsetResults<
  Page extends OffsetPage<{ id: string | number }>,
>({
  key,
  search,
  anchor,
  rowHeight,
  fitViewport = false,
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
  fitViewport?: boolean;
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
  const revision = sessionRevision();
  const { ref, size, height, ready, mobile } = usePageCapacity(
    rowHeight,
    rowLimit,
    fitViewport ? { measureRows: true, measurementKey: JSON.stringify(key) } : { serverPage: true },
  );
  const offset = alignPageOffset(anchor, size);
  const firstOffset = mobile ? 0 : offset;
  const nextCursor = mobile ? selectNextCursor : undefined;
  const authority = [...key, revision];
  const scope = [...authority, Boolean(nextCursor)];
  const request = search === undefined ? scope : [...scope, search];
  const query = useInfiniteQuery<
    Page,
    Error,
    InfiniteData<Page, number | string>,
    QueryKey,
    number | string
  >({
    queryKey: [...request, size, firstOffset],
    enabled: ready && enabled && requestReady,
    retry: false,
    ...((!mobile || search !== undefined) && {
      placeholderData: (previous, previousQuery) => {
        if (!previousQuery) return undefined;
        const previousScope = previousQuery.queryKey.slice(0, search === undefined ? -2 : -3);
        if (hashKey(previousScope) !== hashKey(scope)) return undefined;
        if (search !== undefined && (
          previousQuery.state.status !== "success" ||
          queryClient.getQueryState(previousQuery.queryKey) !== previousQuery.state
        )) return undefined;
        return previous;
      },
    }),
    ...(nextCursor && {
      refetchOnWindowFocus: false,
      refetchOnReconnect: false,
    }),
    refetchInterval: isActive
      ? (query) =>
          query.state.data?.pages.some((page) => page.items.some(isActive))
            ? 3000
            : false
      : refetchInterval,
    initialPageParam: firstOffset,
    queryFn: async ({ pageParam, signal }) => {
      try {
        return await (typeof pageParam === "string"
          ? load(size, 0, signal, pageParam)
          : load(size, pageParam, signal));
      } catch (error) {
        if (search !== undefined && !signal.aborted && error instanceof ApiError &&
          (error.status === 401 || error.status === 403)) {
          // A denied search also invalidates the previously visible catalog pages.
          queryClient.removeQueries({ queryKey: authority, type: "inactive" });
        }
        throw error;
      }
    },
    getNextPageParam: (page, _pages, at) => {
      if (nextCursor) return nextCursor(page) ?? undefined;
      const { items, total, hasNext } = page;
      return typeof at === "number" && items.length > 0 &&
        (hasNext ?? (total !== undefined && at + items.length < total))
        ? at + items.length
        : undefined;
    },
  });
  const transient =
    query.error instanceof ApiError &&
    (query.error.kind === "network" || query.error.status >= 500);
  const loadMoreError = query.isFetchNextPageError && transient;
  const refreshError = retainOnRefreshFailure && query.isRefetchError && transient && !loadMoreError;
  const pending = enabled && (!requestReady || query.isPending || (!mobile && !query.data && query.isFetching));
  const unavailable = query.isError && !loadMoreError && !refreshError;
  const pages =
    !enabled || unavailable || pending ? [] : (query.data?.pages ?? []);
  const confirmedOffset = pages.length ? query.data?.pageParams[0] : undefined;
  const visibleOffset = !mobile && typeof confirmedOffset === "number" ? confirmedOffset : offset;
  const total = pages[0]?.total;
  const { pageCount, lastOffset } = total === undefined ? {} : countedPageBounds(total, size);
  useEffect(() => {
    if (!mobile && !query.isPlaceholderData && total !== undefined && lastOffset !== undefined && offset > lastOffset) {
      // Keep the last record visible when the measured page size changes.
      onOffsetChange(Math.max(0, total - 1), true);
    }
  }, [lastOffset, mobile, offset, onOffsetChange, query.isPlaceholderData, total]);
  const visiblePages = mobile ? pages : pages.slice(0, 1);
  const items: Page["items"] = Array.from(
    new Map(
      visiblePages.flatMap((page) => page.items).map((item) => [item.id, item]),
    ).values(),
  ) as Page["items"];
  return {
    ref,
    minHeight: mobile ? undefined : height,
    items,
    total: total ?? 0,
    first: pages[0],
    error: unavailable ? query.error : null,
    size,
    offset: visibleOffset,
    pending,
    unavailable,
    refreshError,
    retry: () => void query.refetch({ cancelRefetch: false }),
    navigation: {
      mobile,
      page: mobile ? Math.max(1, pages.length) : alignPageOffset(visibleOffset, size) / size + 1,
      ...(mobile || pageCount === undefined
        ? { hasNext: !unavailable && query.hasNextPage }
        : { pageCount, numbered: true }),
      // Pagination stays interactive while the already visible page refreshes.
      pending: pending || query.isPlaceholderData || query.isFetchingNextPage,
      loadMore: () => {
        if (!pending && !query.isPlaceholderData) void query.fetchNextPage();
      },
      loadMoreError,
      onPageChange: (page: number) => onOffsetChange((page - 1) * size),
    },
  };
}
