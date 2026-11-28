import { useEffect } from 'react'
import { useOffsetResults } from '@/shared/lib/offset-results'
import { api } from './client'

export type ResourceListOptions = {
  search: string;
  status?: string;
  anchor: number;
  onOffsetChange: (offset: number) => void;
  parameters?: Record<string, string>;
};

export function readPlatformResults<T>(path: string, signal: AbortSignal, params?: URLSearchParams) {
  const query = params?.toString()
  return api<T[]>(query ? `${path}?${query}` : path, { signal })
}

export function usePlatformResults<T extends { id: string }>(
  key: readonly unknown[],
  path: string,
  options: ResourceListOptions,
  rowHeight: number,
  enabled = true,
  refetchInterval?: number,
) {
  const { search, status, anchor, onOffsetChange, parameters } = options;
  const q = search.trim();
  const { ref, minHeight, ...results } = useOffsetResults({
    key: [...key, q, status, parameters],
    anchor,
    rowHeight,
    enabled,
    retry: false,
    onOffsetChange,
    refetchInterval,
    load: async (size, offset, signal) => {
      const query = new URLSearchParams({ limit: String(size + 1), offset: String(offset), q, ...parameters });
      if (status && status !== 'all') query.set('status', status);
      const items = await readPlatformResults<T>(path, signal, query);
      return { items: items.slice(0, size), hasNext: items.length > size };
    },
  });

  useEffect(() => {
    if (!results.navigation.mobile && results.first && results.first.items.length === 0 && results.offset > 0) {
      onOffsetChange(Math.max(0, results.offset - results.size));
    }
  }, [onOffsetChange, results.first, results.navigation.mobile, results.offset, results.size]);

  return { ref, minHeight, ...results };
}
