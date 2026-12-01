import { useMutation, useQueryClient } from "@tanstack/react-query";
import { api } from "@/api/client";
import type { components } from "@/api/schema";
import { useOffsetResults } from "@/shared/lib/offset-results";

export type Release = components['schemas']['Release'];
const releaseKey = (repo: string) => ['releases', repo] as const;

export function useReleasePages(
  repo: string,
  anchor: number,
  onOffsetChange: (offset: number) => void,
) {
  return useOffsetResults({
    key: releaseKey(repo),
    anchor,
    onOffsetChange,
    rowHeight: 84,
    measureRows: true,
    load: (limit, offset, signal) =>
      api<components['schemas']['ReleasePage']>(
        `/repos/${encodeURIComponent(repo)}/releases?limit=${limit}&offset=${offset}`,
        { signal },
      ),
  })
}

export function useSaveRelease(repo: string, editingTag: string | null) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: ({ tag_name, ...metadata }: components['schemas']['CreateRelease']) => {
      const path = `/repos/${encodeURIComponent(repo)}/releases`
      return editingTag === null
        ? api<Release>(path, { method: 'POST', body: JSON.stringify({ tag_name, ...metadata }) })
        : api<Release>(`${path}/${encodeURIComponent(editingTag)}`, {
            method: 'PUT',
            body: JSON.stringify(metadata),
          })
    },
    onSuccess: () => qc.invalidateQueries({ queryKey: releaseKey(repo) }),
  })
}

export function useDeleteRelease(repo: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (tag: string) =>
      api<{ deleted: string }>(`/repos/${encodeURIComponent(repo ?? '')}/releases/${encodeURIComponent(tag)}`, { method: 'DELETE' }),
    onSuccess: () => qc.invalidateQueries({ queryKey: releaseKey(repo ?? '') }),
  })
}
