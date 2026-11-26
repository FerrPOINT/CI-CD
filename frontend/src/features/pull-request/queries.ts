import { keepPreviousData, useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { api, apiRetry } from '@/api/client'
import type { components } from '@/api/schema'
import type { PullRequest, PullRequestAction, PullRequestStatus } from '@/api/types'

type PullRequestPage = Omit<components['schemas']['PullRequestPage'], 'items'> & {
  items: PullRequest[]
}

const pullRequestKey = (repo: string | undefined) => ['pull-requests', repo ?? ''] as const
const pullRequestsEndpoint = (repo: string | undefined) => `/repos/${encodeURIComponent(repo ?? '')}/pulls`

export function usePullRequests(
  repo: string | undefined,
  options: { limit?: number; offset?: number; status?: PullRequestStatus; search?: string } = {},
) {
  const limit = options.limit ?? 20
  const offset = options.offset ?? 0
  const status = options.status ?? ''
  const search = options.search?.trim() ?? ''
  return useQuery({
    queryKey: [...pullRequestKey(repo), 'list', limit, offset, status, search],
    queryFn: () => {
      const params = new URLSearchParams({ limit: String(limit), offset: String(offset) })
      if (status) params.set('status', status)
      if (search) params.set('search', search)
      return api<PullRequestPage>(`${pullRequestsEndpoint(repo)}/page?${params}`)
    },
    enabled: Boolean(repo),
    retry: apiRetry,
    placeholderData: keepPreviousData,
  })
}

export function usePullRequest(repo: string | undefined, number: number | undefined) {
  return useQuery({
    queryKey: [...pullRequestKey(repo), 'detail', number ?? 0],
    queryFn: () => api<PullRequest>(`${pullRequestsEndpoint(repo)}/${number}`),
    enabled: Boolean(repo && number),
    retry: apiRetry,
  })
}

export function usePullReviewContext(
  repositoryId: string | null | undefined,
  number: number | undefined,
) {
  return useQuery({
    queryKey: ['pull-review-context', repositoryId, number],
    queryFn: ({ signal }) => api<components['schemas']['PullReviewContext']>(
      `/catalog/repositories/${repositoryId}/pulls/${number}/review-context`,
      { signal },
    ),
    enabled: Boolean(repositoryId && number),
    staleTime: Infinity,
    refetchOnWindowFocus: false,
    retry: apiRetry,
  })
}

export function useCreatePullRequest(repo: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: components['schemas']['CreatePullRequest']) =>
      api<PullRequest>(pullRequestsEndpoint(repo), {
        method: 'POST',
        body: JSON.stringify(input),
      }),
    onSuccess: () => qc.invalidateQueries({ queryKey: pullRequestKey(repo) }),
  })
}

export function usePullRequestAction(repo: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: ({ number, action }: { number: number; action: PullRequestAction }) =>
      api<PullRequest>(`${pullRequestsEndpoint(repo)}/${number}/action`, {
        method: 'POST',
        body: JSON.stringify({ action }),
      }),
    onSuccess: () => qc.invalidateQueries({ queryKey: pullRequestKey(repo) }),
  })
}
