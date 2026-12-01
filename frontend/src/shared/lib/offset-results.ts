import {
  useInfiniteQuery,
  useQueryClient,
  type InfiniteData,
  type QueryKey,
} from "@tanstack/react-query";
import { useEffect, useMemo } from "react";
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
  anchor,
  rowHeight,
  measureRows = false,
  load,
  enabled = true,
  refetchInterval,
  rowLimit = 100,
  isActive,
  retainOnRefreshFailure = false,
  restartOnTotalChange = false,
  onOffsetChange,
}: {
  key: QueryKey;
  anchor: number;
  rowHeight: number;
  measureRows?: boolean;
  load: (limit: number, offset: number, signal: AbortSignal) => Promise<Page>;
  enabled?: boolean;
  refetchInterval?: number;
  rowLimit?: number;
  isActive?: (row: Page["items"][number]) => boolean;
  retainOnRefreshFailure?: boolean;
  restartOnTotalChange?: boolean;
  onOffsetChange: (offset: number, replace?: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const revision = sessionRevision();
  const { ref, size, height, ready, mobile } = usePageCapacity(
    rowHeight,
    rowLimit,
    { measureRows, measurementKey: JSON.stringify([key, revision]) },
  );
  const offset = alignPageOffset(anchor, size);
  const queryKey = useMemo(
    () => [...key, revision, mobile, mobile ? 0 : offset, mobile ? 0 : size],
    [key, revision, mobile, offset, size],
  );
  const query = useInfiniteQuery<
    Page,
    Error,
    InfiniteData<Page, number>,
    QueryKey,
    number
  >({
    queryKey,
    enabled: ready && enabled,
    retry: false,
    refetchInterval: isActive
      ? (query) =>
          query.state.data?.pages.some((page) => page.items.some(isActive))
            ? 3000
            : false
      : refetchInterval,
    initialPageParam: mobile ? 0 : offset,
    queryFn: ({ pageParam, signal }) => load(size, pageParam, signal),
    getNextPageParam: ({ items, total, hasNext }, _pages, at) =>
      items.length > 0 &&
      (hasNext ?? (total !== undefined && at + items.length < total))
        ? at + items.length
        : undefined,
  });
  const received = query.data?.pages ?? [];
  const totalChanged = mobile && restartOnTotalChange &&
    received.some((page) => page.total !== received[0]?.total);
  useEffect(() => {
    if (enabled && totalChanged) void queryClient.resetQueries({ queryKey, exact: true });
  }, [enabled, queryClient, queryKey, totalChanged]);
  const transient =
    query.error instanceof ApiError &&
    (query.error.kind === "network" || query.error.status >= 500);
  const loadMoreError = query.isFetchNextPageError && transient;
  const refreshError = retainOnRefreshFailure && query.isRefetchError && transient && !loadMoreError;
  const pending = enabled && (totalChanged || query.isPending || (!mobile && query.isFetching && !query.data));
  const unavailable = query.isError && !loadMoreError && !refreshError;
  const pages =
    !enabled || unavailable || pending ? [] : received;
  const total = pages[0]?.total;
  const { pageCount, lastOffset } = total === undefined ? {} : countedPageBounds(total, size);
  useEffect(() => {
    if (!mobile && total !== undefined && lastOffset !== undefined && offset > lastOffset) {
      // Keep the last record visible when the measured page size changes.
      onOffsetChange(Math.max(0, total - 1), true);
    }
  }, [lastOffset, mobile, offset, onOffsetChange, total]);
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
    error: unavailable ? query.error : null,
    size,
    offset,
    pending,
    unavailable,
    refreshError,
    retry: () => void query.refetch(),
    navigation: {
      mobile,
      page: mobile ? Math.max(1, pages.length) : offset / size + 1,
      ...(mobile || pageCount === undefined
        ? { hasNext: !totalChanged && !unavailable && query.hasNextPage }
        : { pageCount, numbered: true }),
      pending: query.isFetching,
      loadMore: () => void query.fetchNextPage(),
      loadMoreError,
      onPageChange: (page: number) => onOffsetChange((page - 1) * size),
    },
  };
}
