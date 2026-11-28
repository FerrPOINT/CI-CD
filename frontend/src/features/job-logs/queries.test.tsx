import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, renderHook, waitFor } from '@testing-library/react'
import type { PropsWithChildren } from 'react'
import { expect, it, vi } from 'vitest'
import { api } from '@/api/client'
import { useJobLogPages } from './queries'

vi.mock('@/api/client', () => ({ api: vi.fn() }))

it.each([1, 10])('refreshes only the cursor after the newest log with %i pages cached', async (pageCount) => {
  const request = vi.mocked(api)
  request.mockReset()
  let newest = 100
  request.mockImplementation(async (path) => {
    const query = new URL(path, 'http://forge.test').searchParams
    const cursor = query.get('before')
    const sequence = cursor === '2147483647' ? newest : Number(cursor) - 1
    if (cursor) {
      return { items: [{ sequence }], next_after: sequence, has_more_before: true }
    }
    return {
      items: newest > Number(query.get('after')) ? [{ sequence: newest }] : [],
      next_after: null,
      has_more_before: false,
    }
  })
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const wrapper = ({ children }: PropsWithChildren) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  )
  const { result, unmount } = renderHook(
    () => useJobLogPages('job', 'attempt', '', true),
    { wrapper },
  )
  await waitFor(() => expect(result.current.isSuccess).toBe(true))
  for (let page = 1; page < pageCount; page++) {
    await act(async () => { await result.current.fetchNextPage() })
  }
  await waitFor(() => expect(result.current.data?.pages).toHaveLength(pageCount))
  const refresh = { queryKey: ['logs', 'job', 'attempt', 'page', '', 'updates'], exact: true }
  await waitFor(() => expect(client.isFetching(refresh)).toBe(0))
  request.mockClear()
  newest++
  await act(async () => { await client.refetchQueries(refresh) })
  await waitFor(() => expect(result.current.data?.pages[0].items.at(-1)?.sequence).toBe(newest))
  expect(request.mock.calls.map(([path]) => new URL(path, 'http://forge.test').search)).toEqual([
    '?limit=200&after=100',
  ])
  expect(result.current.data?.pages).toHaveLength(pageCount)
  unmount()
  client.clear()
})
