import { QueryClient, QueryClientProvider, useQuery } from '@tanstack/react-query'
import { act, render, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const clientMocks = vi.hoisted(() => ({
  api: vi.fn(),
  apiRetry: vi.fn(),
  authenticatedFetch: vi.fn(),
}))

vi.mock('./client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./client')>()),
  ...clientMocks,
}))

import {
  useNotificationEvents,
  listRepositoryCommits,
  useRepositoryRefs,
  useRepositoryTags,
  listRepositoryTree,
} from './hooks'

const projectId = '22222222-2222-4222-8222-222222222222'
const originalUserAgent = window.navigator.userAgent

function NotificationEventsProbe() {
  useNotificationEvents(projectId, 0, () => {})
  return null
}

function RepositoryRefsProbe() {
  useRepositoryRefs('demo', { limit: 101, offset: 200, search: ' release ', kind: 'branch' })
  useRepositoryTags('demo', { limit: 51, offset: 100, search: ' v1 ' })
  return null
}

function RepositoryTreeProbe() {
  useQuery({queryKey: ['tree-test'], queryFn: ({signal}) => listRepositoryTree('demo', 'refs/heads/main', 'src', { limit: 100, offset: 200, search: ' release ' }, signal)})
  return null
}

function RepositoryCommitsProbe() {
  useQuery({queryKey: ['commits-test'], queryFn: ({signal}) => listRepositoryCommits('platform core', 'refs/heads/release/v1', 50, 50, signal)})
  return null
}

describe('notification event stream', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    Object.defineProperty(window.navigator, 'userAgent', {
      configurable: true,
      value: 'Mozilla/5.0',
    })
    clientMocks.api.mockResolvedValue({ items: [], total: 0 })
    clientMocks.authenticatedFetch.mockResolvedValue(new Response('expired', { status: 401 }))
  })

  afterEach(() => {
    Object.defineProperty(window.navigator, 'userAgent', {
      configurable: true,
      value: originalUserAgent,
    })
  })

  it('[REQ-NOTIFY-401] routes an unauthorized stream through the terminal auth transport', async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    render(
      <QueryClientProvider client={queryClient}>
        <NotificationEventsProbe />
      </QueryClientProvider>,
    )

    await waitFor(() => expect(clientMocks.authenticatedFetch).toHaveBeenCalledWith(
      `/projects/${projectId}/notifications/stream`,
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    ))
  })

  it('refreshes current project delivery data once for committed changes in the same batch', async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const invalidate = vi.spyOn(queryClient, 'invalidateQueries')
    let controller!: ReadableStreamDefaultController<Uint8Array>
    const body = new ReadableStream<Uint8Array>({
      start(value) { controller = value },
    })
    clientMocks.authenticatedFetch.mockResolvedValue(new Response(body))
    const view = render(
      <QueryClientProvider client={queryClient}>
        <NotificationEventsProbe />
      </QueryClientProvider>,
    )
    await waitFor(() => expect(invalidate).toHaveBeenCalledWith({
      queryKey: ['notification-events', projectId],
    }))
    invalidate.mockClear()
    const encoder = new TextEncoder()
    await act(async () => controller.enqueue(encoder.encode(': keepalive\n\n')))
    expect(invalidate).not.toHaveBeenCalled()
    await act(async () => controller.enqueue(encoder.encode('event: notification\ndata: {}\n\nevent: notification\ndata: {}\n\n')))
    expect(invalidate).toHaveBeenCalledWith({ queryKey: ['notification-events', projectId] })
    expect(invalidate).toHaveBeenCalledWith({ queryKey: ['outbox-deliveries', projectId] })
    expect(invalidate).toHaveBeenCalledTimes(3)
    view.unmount()
    controller.close()
  })
})
describe('repository ref queries', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    clientMocks.api.mockResolvedValue([])
  })

  it('sends bounded kind, search, and offset parameters', async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    render(
      <QueryClientProvider client={queryClient}>
        <RepositoryRefsProbe />
      </QueryClientProvider>,
    )

    await waitFor(() => {
      expect(clientMocks.api).toHaveBeenCalledWith('/repos/demo/refs?limit=101&offset=200&search=release&kind=branch', {signal: expect.any(AbortSignal)})
      expect(clientMocks.api).toHaveBeenCalledWith('/repos/demo/tags?limit=51&offset=100&search=v1', {signal: expect.any(AbortSignal)})
    })
  })
})

describe('repository tree query', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    clientMocks.api.mockResolvedValue({ items: [], total: 0 })
  })

  it('sends bounded pagination and trimmed search parameters', async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    render(
      <QueryClientProvider client={queryClient}>
        <RepositoryTreeProbe />
      </QueryClientProvider>,
    )

    await waitFor(() => expect(clientMocks.api).toHaveBeenCalledWith(
      '/repos/demo/tree?ref=refs%2Fheads%2Fmain&limit=100&offset=200&path=src&search=release',
      { signal: expect.any(AbortSignal) },
    ))
  })
})

describe('repository commit queries', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    clientMocks.api.mockResolvedValue({ items: [], total: 0 })
  })

  it('sends the requested history page size and offset', async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    render(
      <QueryClientProvider client={queryClient}>
        <RepositoryCommitsProbe />
      </QueryClientProvider>,
    )

    await waitFor(() => expect(clientMocks.api).toHaveBeenCalledWith(
      '/repos/platform%20core/commits?branch=refs%2Fheads%2Frelease%2Fv1&limit=50&offset=50',
      { signal: expect.any(AbortSignal) },
    ))
  })
})
