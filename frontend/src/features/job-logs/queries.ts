import { useInfiniteQuery, useMutation, useQuery, useQueryClient, type InfiniteData } from '@tanstack/react-query'
import { useEffect, useRef } from 'react'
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

function readLogPage(
  jobId: string,
  attemptId: string | undefined,
  search: string,
  cursor: JobLogPageCursor,
  signal: AbortSignal,
) {
  const params = new URLSearchParams({ limit: String(LOG_PAGE_SIZE) })
  if ('before' in cursor) params.set('before', String(cursor.before))
  else params.set('after', String(cursor.after))
  if (search) params.set('q', search)
  return api<JobLogPage>(`/jobs/${jobId}/attempts/${attemptId}/logs/page?${params}`, { signal })
}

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
  const client = useQueryClient()
  const tailMode = search.length === 0
  const queryKey = [...logsKey(jobId), attemptId ?? '', 'page', search] as const
  const initialPageParam: JobLogPageCursor = tailMode ? { before: LOG_TAIL_CURSOR } : { after: 0 }
  const pages = useInfiniteQuery({
    queryKey,
    initialPageParam,
    queryFn: ({ pageParam, signal }) => readLogPage(jobId, attemptId, search, pageParam, signal),
    getNextPageParam: (lastPage): JobLogPageCursor | undefined => {
      if (lastPage.next_after == null) return undefined
      if (!tailMode) return { after: lastPage.next_after }
      return lastPage.has_more_before ? { before: lastPage.next_after } : undefined
    },
    enabled: Boolean(jobId && attemptId),
    staleTime: live ? Infinity : 0,
  })
  const updates = useQuery({
    queryKey: [...queryKey, 'updates'],
    enabled: live && pages.isSuccess && (tailMode || !pages.hasNextPage),
    refetchInterval: live ? 5000 : false,
    queryFn: async ({ signal }) => {
      type LogPages = InfiniteData<JobLogPage, JobLogPageCursor>
      const history = client.getQueryData<LogPages>(queryKey)
      const page = tailMode ? history?.pages[0] : history?.pages.at(-1)
      if (!page || (!tailMode && page.next_after != null)) return null
      const after = page.items.at(-1)?.sequence ?? 0
      const latest = await readLogPage(jobId, attemptId, search, { after }, signal)
      if (!signal.aborted && latest.items.length > 0) {
        client.setQueryData<LogPages>(queryKey, (current) => {
          if (!current || client.getQueryState(queryKey)?.fetchStatus !== 'idle') return current
          const index = tailMode ? 0 : current.pages.length - 1
          const tail = current.pages[index]
          if (!tail || (!tailMode && tail.next_after != null)) return current
          const last = tail.items.at(-1)?.sequence ?? 0
          const added = latest.items.filter((line) => line.sequence > last)
          if (added.length === 0) return current
          const updated = current.pages.slice()
          updated[index] = {
            ...tail,
            items: [...tail.items, ...added],
            next_after: tailMode ? tail.next_after : latest.next_after,
          }
          return { ...current, pages: updated }
        })
      }
      return null
    },
  })
  const liveAttempt = useRef<string | undefined>(undefined)
  const liveKey = attemptId ? JSON.stringify([jobId, attemptId, search]) : undefined
  const refresh = updates.refetch
  useEffect(() => {
    if (!live && liveKey && liveAttempt.current === liveKey) void refresh({ cancelRefetch: false })
    liveAttempt.current = live ? liveKey : undefined
  }, [live, liveKey, refresh])
  return { ...pages, isRefetchError: pages.isRefetchError || (live && updates.isError) }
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
