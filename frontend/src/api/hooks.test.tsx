import { QueryClient, QueryClientProvider, useQuery } from '@tanstack/react-query'
import { act, render, screen, waitFor } from '@testing-library/react'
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
  const { ref, items, forbidden } = useNotificationEvents(projectId, 0, () => {})
  if (forbidden) return <p>Access denied</p>
  return <div ref={ref}>{items.map(({ id, message }) => <p key={id}>{message}</p>)}</div>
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
    await waitFor(() => expect(clientMocks.api).toHaveBeenCalledTimes(1))
  })

  it('refreshes current project delivery data once for committed changes in the same batch', async () => {
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const invalidate = vi.spyOn(queryClient, 'invalidateQueries')
    let controller!: ReadableStreamDefaultController<Uint8Array>
    const body = new ReadableStream<Uint8Array>({
      start(value) { controller = value },
    })
    let connect!: (response: Response) => void
    clientMocks.authenticatedFetch.mockReturnValue(new Promise<Response>((resolve) => { connect = resolve }))
    const view = render(
      <QueryClientProvider client={queryClient}>
        <NotificationEventsProbe />
      </QueryClientProvider>,
    )
    await waitFor(() => expect(clientMocks.authenticatedFetch).toHaveBeenCalledTimes(1))
    const snapshotReads = () => clientMocks.api.mock.calls.filter(([path]) =>
      path.startsWith(`/projects/${projectId}/notification-events?`))
    expect(snapshotReads()).toHaveLength(0)
    await act(async () => connect(new Response(body)))
    await waitFor(() => expect(snapshotReads()).toHaveLength(1))
    expect(invalidate).not.toHaveBeenCalled()
    const encoder = new TextEncoder()
    await act(async () => controller.enqueue(encoder.encode(': keepalive\n\n')))
    expect(invalidate).not.toHaveBeenCalled()
    await act(async () => controller.enqueue(encoder.encode('event: notification\ndata: {}\n\nevent: notification\ndata: {}\n\n')))
    expect(invalidate).toHaveBeenCalledWith({ queryKey: ['notification-events', projectId] }, { cancelRefetch: false })
    expect(invalidate).toHaveBeenCalledWith({ queryKey: ['outbox-deliveries', projectId] }, { cancelRefetch: false })
    expect(invalidate).toHaveBeenCalledWith({ queryKey: ['outbox-delivery', projectId] }, { cancelRefetch: false })
    expect(invalidate).toHaveBeenCalledTimes(3)
    await waitFor(() => expect(snapshotReads()).toHaveLength(2))
    view.unmount()
    controller.close()
  })

  it('loads history when the stream stalls and reconciles once it connects', async () => {
    vi.useFakeTimers()
    let view: ReturnType<typeof render> | undefined
    try {
      const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
      let connect!: (response: Response) => void
      clientMocks.authenticatedFetch.mockReturnValue(new Promise<Response>((resolve) => { connect = resolve }))
      view = render(
        <QueryClientProvider client={queryClient}>
          <NotificationEventsProbe />
        </QueryClientProvider>,
      )

      expect(clientMocks.api).not.toHaveBeenCalled()
      await act(async () => vi.advanceTimersByTimeAsync(2000))
      expect(clientMocks.api).toHaveBeenCalledTimes(1)
      await act(async () => connect(new Response(': connected\n\n')))
      expect(clientMocks.api).toHaveBeenCalledTimes(2)
    } finally {
      view?.unmount()
      vi.useRealTimers()
    }
  })

  it('reads a change that arrives during the first snapshot', async () => {
    let stream!: ReadableStreamDefaultController<Uint8Array>
    const body = new ReadableStream<Uint8Array>({ start(controller) { stream = controller } })
    clientMocks.authenticatedFetch.mockResolvedValue(new Response(body))
    const page = (message: string) => ({ items: [{ id: 'delivery', message }], total: 1 })
    let completeSnapshot!: (value: ReturnType<typeof page>) => void
    clientMocks.api
      .mockImplementationOnce(() => new Promise<ReturnType<typeof page>>((resolve) => { completeSnapshot = resolve }))
      .mockResolvedValue(page('Delivered'))
    const client = new QueryClient()
    const view = render(
      <QueryClientProvider client={client}>
        <NotificationEventsProbe />
      </QueryClientProvider>,
    )
    try {
      await waitFor(() => expect(clientMocks.api).toHaveBeenCalledTimes(1))
      const activeRead = clientMocks.api.mock.calls[0][1].signal as AbortSignal
      const frame = new TextEncoder().encode('event: notification\ndata: {}\n\n')
      await act(async () => stream.enqueue(frame))
      expect(clientMocks.api).toHaveBeenCalledTimes(1)
      expect(activeRead.aborted).toBe(false)

      await act(async () => completeSnapshot(page('Queued')))

      expect(await screen.findByText('Delivered')).toBeVisible()
      expect(clientMocks.api).toHaveBeenCalledTimes(2)
    } finally {
      view.unmount()
      stream.close()
      client.clear()
    }
  })

  it('discards the denied project snapshots when the notification stream reconnects', async () => {
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const deliveryKey = ['outbox-deliveries', projectId, 'all', 'all']
    const detailKey = ['outbox-delivery', projectId, 'delivery', 0]
    const otherDetailKey = ['outbox-delivery', 'other-project', 'another-delivery', 0]
    const fixtureData = { id: 'delivery', message: 'Saved delivery' }
    client.setQueryData(deliveryKey, fixtureData)
    client.setQueryData(detailKey, fixtureData)
    client.setQueryData(otherDetailKey, { id: 'another-delivery' })
    let stream!: ReadableStreamDefaultController<Uint8Array>
    const body = new ReadableStream<Uint8Array>({ start(controller) { stream = controller } })
    clientMocks.authenticatedFetch
      .mockResolvedValueOnce(new Response(body))
      .mockResolvedValueOnce(new Response('forbidden', { status: 403 }))
    clientMocks.api.mockResolvedValue({ items: [fixtureData], total: 1 })
    const view = render(
      <QueryClientProvider client={client}>
        <NotificationEventsProbe />
      </QueryClientProvider>,
    )
    try {
      expect(await screen.findByText('Saved delivery')).toBeVisible()
      vi.useFakeTimers()
      await act(async () => stream.close())
      await act(async () => vi.advanceTimersByTimeAsync(5000))
      vi.useRealTimers()

      expect(await screen.findByText('Access denied')).toBeVisible()
      expect(screen.queryByText('Saved delivery')).not.toBeInTheDocument()
      expect(client.getQueriesData({ queryKey: ['notification-events', projectId] }).every(([, data]) => data === undefined)).toBe(true)
      expect(client.getQueryData(deliveryKey)).toBeUndefined()
      expect(client.getQueryData(detailKey)).toBeUndefined()
      expect(client.getQueryData(otherDetailKey)).toEqual({ id: 'another-delivery' })
    } finally {
      view.unmount()
      client.clear()
      vi.useRealTimers()
    }
  })

  it('finishes the active snapshot and reads later delivery changes together', async () => {
    let stream!: ReadableStreamDefaultController<Uint8Array>
    const body = new ReadableStream<Uint8Array>({ start(controller) { stream = controller } })
    clientMocks.authenticatedFetch.mockResolvedValue(new Response(body))
    const page = (message: string) => ({ items: [{ id: 'delivery', message }], total: 1 })
    let completeSnapshot!: (value: ReturnType<typeof page>) => void
    clientMocks.api
      .mockResolvedValueOnce(page('Queued'))
      .mockImplementationOnce(() => new Promise(resolve => { completeSnapshot = resolve }))
      .mockResolvedValue(page('Delivered'))
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const view = render(
      <QueryClientProvider client={client}>
        <NotificationEventsProbe />
      </QueryClientProvider>,
    )
    const frame = new TextEncoder().encode('event: notification\ndata: {}\n\n')
    try {
      await screen.findByText('Queued')
      await act(async () => stream.enqueue(frame))
      await waitFor(() => expect(clientMocks.api).toHaveBeenCalledTimes(2))
      const activeRead = clientMocks.api.mock.calls[1][1].signal as AbortSignal

      await act(async () => stream.enqueue(frame))
      await act(async () => stream.enqueue(frame))
      expect(clientMocks.api).toHaveBeenCalledTimes(2)
      expect(activeRead.aborted).toBe(false)
      expect(screen.getByText('Queued')).toBeInTheDocument()

      await act(async () => completeSnapshot(page('Processing')))
      await screen.findByText('Delivered')
      expect(clientMocks.api).toHaveBeenCalledTimes(3)
    } finally {
      view.unmount()
      stream.close()
      client.clear()
    }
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
