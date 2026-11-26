import type { PropsWithChildren } from 'react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, renderHook, waitFor } from '@testing-library/react'
import { beforeEach, expect, it, vi } from 'vitest'
import { usePullRequest, usePullRequestAction, usePullRequests } from './queries'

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
    path.includes('/pulls/page')
      ? { items: [], total: 0, limit: 25, offset: 50 }
      : { id: 'pr-7', number: 7 },
  )
})

it('uses the paged list contract and a dedicated detail endpoint', async () => {
  renderHook(() => {
    usePullRequests('platform core', {
      limit: 25,
      offset: 50,
      status: 'closed',
      search: ' release branch ',
    })
    usePullRequest('platform core', 7)
  }, { wrapper: queryProvider() })

  await waitFor(() => expect(api).toHaveBeenCalledTimes(2))
  expect(api).toHaveBeenCalledWith(
    '/repos/platform%20core/pulls/page?limit=25&offset=50&status=closed&search=release+branch',
  )
  expect(api).toHaveBeenCalledWith('/repos/platform%20core/pulls/7')
})

it('refreshes the affected repository only after a confirmed action', async () => {
  const listPath = '/repos/alpha/pulls/page?limit=20&offset=0'
  const detailPath = '/repos/alpha/pulls/7'
  const otherDetailPath = '/repos/beta/pulls/7'
  const { result } = renderHook(() => ({
    list: usePullRequests('alpha'),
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
  expect(api).toHaveBeenCalledWith('/repos/alpha/pulls/7/action', {
    method: 'POST',
    body: JSON.stringify({ action: 'close' }),
  })
  expect(requestsTo(listPath)).toHaveLength(2)
  expect(requestsTo(detailPath)).toHaveLength(2)
  expect(requestsTo(otherDetailPath)).toHaveLength(1)
})
