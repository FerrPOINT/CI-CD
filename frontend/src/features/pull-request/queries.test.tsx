import type { PropsWithChildren } from 'react'
import { QueryClient, QueryClientProvider, useQuery } from '@tanstack/react-query'
import { act, renderHook, waitFor } from '@testing-library/react'
import { beforeEach, expect, it, vi } from 'vitest'
import { listPullRequests, pullRequestKey, usePullRequest, usePullRequestAction } from './queries'

const { api } = vi.hoisted(() => ({ api: vi.fn() }))
vi.mock('@/api/client', () => ({ api, apiRetry: () => false }))

function queryProvider() {
  const client = new QueryClient()
  return function Provider({ children }: PropsWithChildren) {
    return <QueryClientProvider client={client}>{children}</QueryClientProvider>
  }
}

beforeEach(() => {
  api.mockReset().mockImplementation(async (path: string) =>
    path.includes('/pulls?')
      ? { items: [], total: 0, limit: 25, offset: 50 }
      : { id: 'pr-7', number: 7 },
  )
})

it('uses the paged list contract and a dedicated detail endpoint', async () => {
  renderHook(() => {
    useQuery({
      queryKey: [...pullRequestKey('platform core'), 'list'],
      queryFn: ({ signal }) => listPullRequests('platform core', {
        limit: 25,
        offset: 50,
        status: 'closed',
        search: ' release branch ',
      }, signal),
    })
    usePullRequest('platform core', 7)
  }, { wrapper: queryProvider() })

  await waitFor(() => expect(api).toHaveBeenCalledTimes(2))
  expect(api).toHaveBeenCalledWith(
    '/catalog/repositories/platform%20core/pulls?limit=25&offset=50&status=closed&search=release+branch',
    { signal: expect.any(AbortSignal) },
  )
  expect(api).toHaveBeenCalledWith('/catalog/repositories/platform%20core/pulls/7', { signal: expect.any(AbortSignal) })
})

it('refreshes the affected repository only after a confirmed action', async () => {
  const listPath = '/catalog/repositories/alpha/pulls?limit=20&offset=0'
  const detailPath = '/catalog/repositories/alpha/pulls/7'
  const otherDetailPath = '/catalog/repositories/beta/pulls/7'
  const { result } = renderHook(() => ({
    list: useQuery({
      queryKey: [...pullRequestKey('alpha'), 'list'],
      queryFn: ({ signal }) => listPullRequests('alpha', { limit: 20, offset: 0 }, signal),
    }),
    detail: usePullRequest('alpha', 7),
    otherDetail: usePullRequest('beta', 7),
    action: usePullRequestAction('alpha'),
  }), { wrapper: queryProvider() })
  await waitFor(() => {
    expect(result.current.list.isSuccess).toBe(true)
    expect(result.current.detail.isSuccess).toBe(true)
    expect(result.current.otherDetail.isSuccess).toBe(true)
  })

  const close = { number: 7, action: 'close' } as const
  api.mockRejectedValueOnce(new Error('Not allowed'))
  await act(async () => {
    await expect(result.current.action.mutateAsync(close)).rejects.toThrow('Not allowed')
  })
  const requestsTo = (path: string) => api.mock.calls.filter(([requested]) => requested === path)
  expect(requestsTo(listPath)).toHaveLength(1)
  expect(requestsTo(detailPath)).toHaveLength(1)

  await act(async () => { await result.current.action.mutateAsync(close) })
  expect(api).toHaveBeenCalledWith('/catalog/repositories/alpha/pulls/7/action', {
    method: 'POST',
    body: JSON.stringify({ action: 'close' }),
  })
  expect(requestsTo(listPath)).toHaveLength(2)
  expect(requestsTo(detailPath)).toHaveLength(2)
  expect(requestsTo(otherDetailPath)).toHaveLength(1)
})
