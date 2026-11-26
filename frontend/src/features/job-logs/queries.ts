import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { api } from '@/api/client'
import type { components } from '@/api/schema'

type JobAttempt = components['schemas']['JobAttempt']
type JobLog = components['schemas']['JobLog']
type JobLogPage = components['schemas']['JobLogPage']
type JobLogPageCursor = { after: number } | { before: number }

const LOG_PAGE_SIZE = 200
// The API's exclusive `before` cursor is an int32 sequence.
const LOG_TAIL_CURSOR = 2_147_483_647
const attemptsKey = (jobId: string) => ['attempts', jobId] as const
const logsKey = (jobId: string) => ['logs', jobId] as const

export function useJobAttempts(jobId: string | undefined, live = false) {
  return useQuery({
    queryKey: attemptsKey(jobId ?? ''),
    queryFn: ({ signal }) => api<JobAttempt[]>(`/jobs/${jobId}/attempts`, { signal }),
    enabled: Boolean(jobId),
    refetchInterval: live ? 3000 : false,
  })
}

export function useJobLogPages(
  jobId: string,
  attemptId: string | undefined,
  search: string,
  live: boolean,
) {
  const tailMode = search.length === 0
  const initialPageParam: JobLogPageCursor = tailMode ? { before: LOG_TAIL_CURSOR } : { after: 0 }
  return useInfiniteQuery({
    queryKey: [...logsKey(jobId), attemptId ?? '', 'page', search],
    initialPageParam,
    queryFn: ({ pageParam, signal }) => {
      const params = new URLSearchParams({ limit: String(LOG_PAGE_SIZE) })
      if ('before' in pageParam) params.set('before', String(pageParam.before))
      else params.set('after', String(pageParam.after))
      if (search) params.set('q', search)
      return api<JobLogPage>(`/jobs/${jobId}/attempts/${attemptId}/logs/page?${params}`, { signal })
    },
    getNextPageParam: (lastPage): JobLogPageCursor | undefined => {
      if (lastPage.next_after == null) return undefined
      if (!tailMode) return { after: lastPage.next_after }
      return lastPage.has_more_before ? { before: lastPage.next_after } : undefined
    },
    enabled: Boolean(jobId && attemptId),
    refetchInterval: live ? 5000 : false,
  })
}

export function useAppendLog() {
  const client = useQueryClient()
  return useMutation({
    mutationFn: ({ jobId, message }: { jobId: string; message: string }) =>
      api<JobLog>(`/jobs/${jobId}/logs`, { method: 'POST', body: JSON.stringify({ message }) }),
    onSuccess: (_log, { jobId }) => {
      void client.invalidateQueries({ queryKey: logsKey(jobId) })
      void client.invalidateQueries({ queryKey: attemptsKey(jobId) })
    },
  })
}
