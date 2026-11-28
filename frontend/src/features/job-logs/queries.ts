import { useInfiniteQuery, useMutation, useQuery, useQueryClient, type InfiniteData } from '@tanstack/react-query'
import { useEffect, useRef } from 'react'
import { api } from '@/api/client'
import { sessionRevision } from '@/api/auth'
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

export function useJobAttempts(
  jobId: string | undefined,
  { live = false, limit = 1, offset = 0, search = '' } = {},
) {
  const revision = sessionRevision()
  return useQuery({
    queryKey: [...attemptsKey(jobId ?? ''), revision, limit, offset, search],
    queryFn: ({ signal }) => {
      const params = new URLSearchParams({ limit: String(limit), offset: String(offset) })
      if (search.trim()) params.set('q', search.trim())
      return api<components['schemas']['JobAttemptPage']>(`/jobs/${jobId}/attempts?${params}`, { signal })
    },
    placeholderData: (previous, query) =>
      query && query.queryKey[1] === jobId && query.queryKey[2] === revision ? previous : undefined,
    enabled: !!jobId,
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
  const revision = sessionRevision()
  const queryKey = [...logsKey(jobId), attemptId ?? '', 'page', search, revision] as const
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
      const pageAtCursor = (history: LogPages | undefined) =>
        tailMode ? history?.pages[0] : history?.pages.at(-1)
      if (client.getQueryState(queryKey)?.fetchStatus !== 'idle') return 'deferred'
      const page = pageAtCursor(client.getQueryData<LogPages>(queryKey))
      if (!page || (!tailMode && page.next_after != null)) return null
      const after = page.items.at(-1)?.sequence ?? 0
      const latest = await readLogPage(jobId, attemptId, search, { after }, signal)
      if (signal.aborted || latest.items.length === 0) return null
      if (client.getQueryState(queryKey)?.fetchStatus !== 'idle') return 'deferred'
      const current = client.getQueryData<LogPages>(queryKey)
      const tail = pageAtCursor(current)
      if (!current || !tail || (!tailMode && tail.next_after != null)) return null
      const last = tail.items.at(-1)?.sequence ?? 0
      const added = latest.items.filter((line) => line.sequence > last)
      if (added.length === 0) return null
      const updated = current.pages.slice()
      updated[tailMode ? 0 : updated.length - 1] = {
        ...tail,
        items: [...tail.items, ...added],
      }
      client.setQueryData<LogPages>(queryKey, { ...current, pages: updated })
      return latest.next_after == null ? null : 'more'
    },
  })
  const liveAttempt = useRef<string | undefined>(undefined)
  const liveKey = attemptId ? JSON.stringify([jobId, attemptId, search, revision]) : undefined
  const refresh = updates.refetch
  useEffect(() => {
    if (live || liveAttempt.current !== liveKey) {
      liveAttempt.current = live ? liveKey : undefined
      return
    }
    if (!liveKey || !pages.isSuccess || pages.isFetching) return
    let active = true
    async function finish() {
      while (active) {
        const result = await refresh({ cancelRefetch: false })
        if (result.isError || result.data !== 'more') {
          if (active && result.data !== 'deferred') liveAttempt.current = undefined
          return
        }
      }
    }
    void finish()
    return () => { active = false }
  }, [live, liveKey, pages.isFetching, pages.isSuccess, refresh])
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
