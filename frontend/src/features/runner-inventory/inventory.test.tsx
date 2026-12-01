import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, renderHook, waitFor } from '@testing-library/react'
import type { PropsWithChildren } from 'react'
import { expect, it, vi } from 'vitest'
import { useDeleteRunner, useRegisterRunner, useRunners, useRunnerSummary } from './index'

const { api } = vi.hoisted(() => ({ api: vi.fn() }))
vi.mock('@/api/client', async importOriginal => ({ ...await importOriginal<object>(), api }))
vi.mock('@pdlc/ui/ui', async importOriginal => ({
  ...await importOriginal<object>(),
  usePageCapacity: () => ({ ref: null, size: 20, height: 440, ready: true, mobile: false }),
}))

it('refreshes the summary and the filtered list after inventory commands', async () => {
  api.mockResolvedValue({items: [], total: 0})
  const client = new QueryClient()
  const otherKey = ['secrets', 'project']
  client.setQueryData(otherKey, [])
  const onOffsetChange = vi.fn()
  const { result } = renderHook(() => ({
    summary: useRunnerSummary(),
    list: useRunners({ search: ' linux ', status: 'online', anchor: 0, onOffsetChange }),
    register: useRegisterRunner(),
    remove: useDeleteRunner(),
  }), {
    wrapper: ({ children }: PropsWithChildren) => (
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    ),
  })

  await waitFor(() => {
    expect(result.current.summary.isSuccess).toBe(true)
    expect(result.current.list.pending).toBe(false)
  })
  const listPath = '/runners?limit=20&offset=0&q=linux&status=online'
  const readsOf = (path: string) =>
    api.mock.calls.filter(([url, options]) => url === path && options?.method === undefined)
  expect(readsOf('/runners?limit=1')).toHaveLength(1)
  expect(readsOf('/runners?limit=1&status=online')).toHaveLength(1)
  expect(readsOf(listPath)).toHaveLength(1)

  const runner = { name: 'build', tags: ['linux'] }
  api.mockResolvedValueOnce({
    ...runner, id: 'runner-1', status: 'offline', last_seen_at: null, created_at: '2026-11-26T00:00:00Z',
  })
  await act(async () => { await result.current.register.mutateAsync(runner) })
  expect(api).toHaveBeenCalledWith('/runners', { method: 'POST', body: JSON.stringify(runner) })
  expect(readsOf('/runners?limit=1')).toHaveLength(2)
  expect(readsOf('/runners?limit=1&status=online')).toHaveLength(2)
  expect(readsOf(listPath)).toHaveLength(2)

  api.mockResolvedValueOnce({ deleted: 'runner-1' })
  await act(async () => { await result.current.remove.mutateAsync('runner-1') })
  expect(api).toHaveBeenCalledWith('/runners/runner-1', { method: 'DELETE' })
  expect(readsOf('/runners?limit=1')).toHaveLength(3)
  expect(readsOf('/runners?limit=1&status=online')).toHaveLength(3)
  expect(readsOf(listPath)).toHaveLength(3)
  expect(readsOf('/runners')).toHaveLength(0)
  expect(client.getQueryState(otherKey)?.isInvalidated).toBe(false)
})
