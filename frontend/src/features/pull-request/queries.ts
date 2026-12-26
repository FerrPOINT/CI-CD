import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { api, apiRetry } from '@/api/client'
import type { components } from '@/api/schema'
import type { PullRequest, PullRequestAction, PullRequestStatus, ResourcePage } from '@/api/types'

export const pullRequestKey = (repositoryId: string | undefined) => ['catalog-pulls', repositoryId ?? ''] as const
const pullRequestsEndpoint = (repositoryId: string | undefined) => `/catalog/repositories/${encodeURIComponent(repositoryId ?? '')}/pulls`

export function listPullRequests(
  repositoryId: string,
  options: { limit: number; offset: number; status?: PullRequestStatus; search?: string },
  signal: AbortSignal,
) {
  const params = new URLSearchParams({ limit: String(options.limit), offset: String(options.offset) })
  if (options.status) params.set('status', options.status)
  if (options.search?.trim()) params.set('search', options.search.trim())
  return api<ResourcePage<PullRequest>>(`${pullRequestsEndpoint(repositoryId)}?${params}`, { signal })
}

export function usePullRequest(repositoryId: string | undefined, number: number | undefined, namespaceKey?: string) {
  return useQuery({
    queryKey: [...pullRequestKey(repositoryId), 'detail', number, namespaceKey],
    queryFn: ({signal}) => api<PullRequest>(`${pullRequestsEndpoint(repositoryId)}/${number}`, {signal}),
    enabled: Boolean(repositoryId && number),
    retry: apiRetry,
  })
}

export function usePullReviewContext(
  repositoryId: string | null | undefined,
  number: number | undefined,
  refreshOnMount = false,
) {
  return useQuery({
    queryKey: ['pull-review-context', repositoryId, number],
    queryFn: ({ signal }) => api<components['schemas']['PullReviewContext']>(
      `/catalog/repositories/${repositoryId}/pulls/${number}/review-context`,
      { signal },
    ),
    enabled: Boolean(repositoryId && number),
    staleTime: Infinity,
    refetchOnMount: refreshOnMount ? 'always' : true,
    refetchOnWindowFocus: false,
    retry: apiRetry,
  })
}

export function useCreatePullRequest(repositoryId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: components['schemas']['CreatePull']) =>
      api<PullRequest>(pullRequestsEndpoint(repositoryId), {
        method: 'POST',
        body: JSON.stringify(input),
      }),
    onSuccess: () => qc.invalidateQueries({ queryKey: pullRequestKey(repositoryId) }),
  })
}

export function usePullRequestAction(repositoryId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: ({ number, action }: { number: number; action: PullRequestAction }) =>
      api<PullRequest>(`${pullRequestsEndpoint(repositoryId)}/${number}/action`, {
        method: 'POST',
        body: JSON.stringify({ action }),
      }),
    onSuccess: (_, { number }) => Promise.all([
      qc.invalidateQueries({ queryKey: pullRequestKey(repositoryId) }),
      qc.invalidateQueries({ queryKey: ['pull-review-context', repositoryId, number] }),
    ]),
  })
}
