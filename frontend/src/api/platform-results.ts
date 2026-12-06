import { useOffsetResults } from '@/shared/lib/offset-results'
import { api } from './client'
import type { ResourcePage } from './types'

export type ResourceListOptions = {
  search: string;
  status?: string;
  anchor: number;
  onOffsetChange: (offset: number) => void;
  parameters?: Record<string, string>;
  fitViewport?: boolean;
};

export function usePlatformResults<T extends { id: string }>(
  key: readonly unknown[],
  path: string,
  options: ResourceListOptions,
  rowHeight: number,
  enabled = true,
  refetchInterval?: number,
) {
  const { search, status, anchor, onOffsetChange, parameters, fitViewport } = options;
  const q = search.trim();
  return useOffsetResults({
    key: [...key, q, status, parameters],
    anchor,
    rowHeight,
    fitViewport,
    enabled,
    onOffsetChange,
    refetchInterval,
    load: (size, offset, signal) => {
      const query = new URLSearchParams({ limit: String(size), offset: String(offset), q, ...parameters });
      if (status && status !== 'all') query.set('status', status);
      return api<ResourcePage<T>>(`${path}?${query}`, { signal });
    },
  });
}
