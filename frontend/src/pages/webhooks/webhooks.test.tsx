import { chooseValue } from '../../test/choice'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { MemoryRouter, Route, Routes, useLocation } from 'react-router'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { WebhooksPage } from './index'

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}))

vi.mock('@pdlc/ui/ui', async (importOriginal) => ({...(await importOriginal<typeof import('@pdlc/ui/ui')>()),...await (() => ({
  toast: { error: vi.fn(), success: vi.fn() },
}))()}))

const projectId = '22222222-2222-4222-8222-222222222222'
const pipelineId = '11111111-1111-4111-8111-111111111111'
const deliveryId = '33333333-3333-4333-8333-333333333333'
const replayId = '44444444-4444-4444-8444-444444444444'
const webhookId = '55555555-5555-4555-8555-555555555555'
const webhookUrl = 'https://example.invalid/hooks/pipeline'

function deliveryFixture(index = 0) {
  return {
    id: index === 0 ? deliveryId : `33333333-3333-4333-8333-${String(index).padStart(12, '0')}`,
    project_id: projectId,
    event_id: `de${index + 1}`,
    replay_of_id: null,
    generation: 0,
    subscription_id: 'notification:external',
    channel: 'notification',
    destination: `project:${projectId}`,
    event_type: `pipeline.failed.${index + 1}`,
    aggregate_type: 'pipeline',
    aggregate_id: pipelineId,
    status: 'failed',
    attempts: 8,
    next_attempt_at: '2026-08-31T12:00:00Z',
    delivered_at: null,
    failed_at: '2026-08-31T12:00:00Z',
    last_error: 'unsupported notification channel: email',
    created_at: '2026-08-31T12:00:00Z',
  }
}

function LocationProbe() {
  const location = useLocation()
  return <output data-testid="location">{location.pathname}{location.search}</output>
}

function renderWebhooksPage(requests: string[], options: {
  initialView?: 'webhooks' | 'deliveries' | 'notifications' | 'notification-channels'
  failWebhookLoadOnce?: boolean
  failDeliveryLoadOnce?: boolean
  deliveryRefreshError?: 403 | 503
  failDetailLoadOnce?: boolean
  failEventsLoadOnce?: boolean
  failDeleteOnce?: boolean
  writes?: string[]
  notificationGetError?: boolean
  notificationStream?: () => Response
  deliveryCount?: number
  webhookCount?: number
  notificationCount?: number
  channelCount?: number
  initialSearch?: string
} = {}) {
  let webhookReads = 0
  let deliveryReads = 0
  let detailReads = 0
  vi.stubGlobal('innerHeight', 1640)
  let eventsReads = 0
  let deleteRequests = 0
  vi.stubGlobal('fetch', vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString()
    requests.push(`${init?.method ?? 'GET'} ${url}`)
    const parsed = new URL(url, 'https://cicd.test')
    if (parsed.pathname === `/api/v1/projects/${projectId}/notifications/stream` && options.notificationStream) {
      return Promise.resolve(options.notificationStream())
    }
    if (parsed.pathname === `/api/v1/projects/${projectId}/webhooks` && !init?.method) {
      webhookReads++
      if (options.failWebhookLoadOnce && webhookReads === 1) return failure()
      const limit = Number(parsed.searchParams.get('limit'))
      const offset = Number(parsed.searchParams.get('offset'))
      const count = options.webhookCount ?? 1
      return json({
        items: Array.from({ length: Math.min(limit, Math.max(0, count - offset)) }, (_, index) => ({
          id: offset + index === 0 ? webhookId : `hook-${offset + index}`,
          project_id: projectId,
          url: offset + index === 0 ? webhookUrl : `https://example.invalid/hooks/${offset + index + 1}`,
          events: ['pipeline.started', 'pipeline.finished'],
          enabled: true,
          created_at: '2026-08-31T12:00:00Z',
        })),
        total: count,
      })
    }
    if (url === `/api/v1/webhooks/${webhookId}` && init?.method === 'DELETE') {
      deleteRequests++
      if (options.failDeleteOnce && deleteRequests === 1) return failure()
      return json({ deleted: webhookId })
    }
    if (parsed.pathname === `/api/v1/projects/${projectId}/outbox-deliveries`) {
      deliveryReads++
      if (options.failDeliveryLoadOnce && deliveryReads === 1) return failure()
      if (options.deliveryRefreshError && deliveryReads === 2) {
        return Promise.resolve(new Response('unavailable', { status: options.deliveryRefreshError }))
      }
      const limit = Number(parsed.searchParams.get('limit') ?? 20)
      const offset = Number(parsed.searchParams.get('offset') ?? 0)
      const status = parsed.searchParams.get('status')
      const channel = parsed.searchParams.get('channel')
      const deliveries = Array.from({ length: options.deliveryCount ?? 1 }, (_, index) => deliveryFixture(index))
        .filter(delivery => !status || delivery.status === status)
        .filter(delivery => !channel || delivery.channel === channel)
      return json({ items: deliveries.slice(offset, offset + limit), total: deliveries.length })
    }
    if (url === `/api/v1/outbox-deliveries/${deliveryId}`) {
      detailReads++
      if (options.failDetailLoadOnce && detailReads === 1) return failure()
      return json({
        delivery: {
          id: deliveryId,
          project_id: projectId,
          event_id: 'de1',
          replay_of_id: null,
          generation: 0,
          subscription_id: 'notification:external',
          channel: 'notification',
          destination: `project:${projectId}`,
          event_type: 'pipeline.failed',
          aggregate_type: 'pipeline',
          aggregate_id: pipelineId,
          status: 'failed',
          attempts: 8,
          next_attempt_at: '2026-08-31T12:00:00Z',
          delivered_at: null,
          failed_at: '2026-08-31T12:00:00Z',
          last_error: 'unsupported notification channel: email',
          created_at: '2026-08-31T12:00:00Z',
        },
        attempts: [
          {
            id: 1,
            message_id: deliveryId,
            attempt_number: 8,
            started_at: '2026-08-31T12:00:00Z',
            finished_at: '2026-08-31T12:00:01Z',
            outcome: 'failed',
            http_status: null,
            error_message: 'unsupported notification channel: email',
            duration_ms: 7,
            created_at: '2026-08-31T12:00:01Z',
          },
        ],
      })
    }
    if (url === `/api/v1/outbox-deliveries/${deliveryId}/requeue`) {
      return json({ id: replayId, replay_of_id: deliveryId })
    }
    if (url === `/api/v1/projects/${projectId}/notifications`) {
      if (init?.method === 'PUT') {
        options?.writes?.push(String(init.body))
        return json([])
      }
      if (options?.notificationGetError) {
        return Promise.resolve(new Response('unavailable', { status: 503 }))
      }
      return json(Array.from({ length: options.channelCount ?? 1 }, (_, index) => ({
        id: `n${index + 1}`, channel: 'in_app', target: `dashboard-${index + 1}`, enabled: false,
        aggregation_window_secs: 120, quiet_start_min: 1320, quiet_end_min: 420,
        quiet_action: 'drop', quiet_bypass_statuses: ['failed', 'canceled'],
      })))
    }
    if (url.startsWith(`/api/v1/projects/${projectId}/notification-events?`)) {
      eventsReads++
      if (options.failEventsLoadOnce && eventsReads === 1) return failure()
      const { searchParams } = new URL(url, 'https://fixture.invalid')
      const offset = Number(searchParams.get('offset'))
      const limit = Number(searchParams.get('limit'))
      const count = options.notificationCount ?? 1
      return json({ items: Array.from({ length: Math.max(0, Math.min(limit, count - offset)) }, (_, index) => ({
          id: `e${offset + index + 1}`,
          event_id: `de${offset + index + 1}`,
          subscription_id: 'notification:n1',
          channel: 'in_app',
          target: 'dashboard',
          event_type: 'pipeline.failed',
          pipeline_id: pipelineId,
          status: 'failed',
          message: count === 1 ? 'Pipeline failed' : `Event ${offset + index + 1}`,
          attempts: 0,
          delivered_at: '2026-08-31T12:00:00Z',
          last_error: null,
          created_at: '2026-08-31T12:00:00Z',
      })), total: count })
    }
    return Promise.resolve(new Response('not found', { status: 404 }))
  }))

  const client = new QueryClient({
    defaultOptions: {
      queries: { retry: false },
      mutations: { retry: false },
    },
  })

  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[`/delivery-configs/${projectId}/webhooks${options.initialSearch ?? (options.initialView ? `?view=${options.initialView}` : '')}`]}>
        <Routes>
          <Route path="/delivery-configs/:projectId/webhooks" element={<><WebhooksPage /><LocationProbe /></>} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return client
}

function failure(): Promise<Response> {
  return Promise.resolve(new Response('unavailable', { status: 503 }))
}

function json(value: unknown): Promise<Response> {
  return Promise.resolve(new Response(JSON.stringify(value), {
    status: 200,
    headers: { 'Content-Type': 'application/json' },
  }))
}

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('WebhooksPage', () => {
  it('opens URL-backed views and shows notification events', async () => {
    const requests: string[] = []
    renderWebhooksPage(requests)

    expect(await screen.findAllByText(webhookUrl)).toHaveLength(2)
    expect(requests.some((request) => request.includes('/notification-events?'))).toBe(false)
    fireEvent.mouseDown(screen.getByRole('tab', { name: 'notifications.title' }), { button: 0 })

    expect(await screen.findAllByText('Pipeline failed')).toHaveLength(2)
    expect(screen.getAllByText('in_app / dashboard')).toHaveLength(2)
    expect(screen.getAllByText('notifications.delivered')).toHaveLength(2)
    expect(requests).toContain(`GET /api/v1/projects/${projectId}/notification-events?limit=20&offset=0`)
    fireEvent.mouseDown(screen.getByRole('tab', { name: 'deliveries.title' }), { button: 0 })
    expect(await screen.findAllByRole('button', { name: 'deliveries.openDetails' })).toHaveLength(2)
    expect(requests).toContain(`GET /api/v1/projects/${projectId}/outbox-deliveries?limit=20&offset=0`)
  })

  it('requests the next notification event page at the measured offset', async () => {
    const requests: string[] = []
    renderWebhooksPage(requests, { initialView: 'notifications', notificationCount: 23 })
    expect(await screen.findAllByText('Event 20')).toHaveLength(2)
    expect(screen.queryByText('Event 21')).toBeNull()
    fireEvent.click(within(screen.getByRole('navigation', { name: 'notifications.eventsPages' })).getByText('2', { selector: 'button' }))
    expect(await screen.findAllByText('Event 21')).toHaveLength(2)
    expect(screen.queryByText('Event 20')).toBeNull()
    expect(requests).toContain(`GET /api/v1/projects/${projectId}/notification-events?limit=20&offset=20`)
    expect(screen.getByTestId('location')).toHaveTextContent('events_offset=20')
  })

  it('replaces desktop subscription rows using the fixed server page', async () => {
    const requests: string[] = []
    renderWebhooksPage(requests, { webhookCount: 27 })
    expect(await screen.findAllByText('https://example.invalid/hooks/20')).toHaveLength(2)
    expect(screen.queryByText('https://example.invalid/hooks/21')).toBeNull()
    fireEvent.click(within(screen.getByRole('navigation', { name: 'webhooks.title' })).getByText('2', { selector: 'button' }))
    expect(await screen.findAllByText('https://example.invalid/hooks/21')).toHaveLength(2)
    expect(screen.queryByText(webhookUrl)).toBeNull()
    expect(requests).toContain(`GET /api/v1/projects/${projectId}/webhooks?limit=20&offset=20`)
    expect(screen.getByTestId('location')).toHaveTextContent('webhook_offset=20')
  })

  it('appends mobile subscriptions when the bottom marker is reached', async () => {
    let reachBottom: (() => void) | undefined
    vi.stubGlobal('matchMedia', vi.fn((media: string) => ({
      media, matches: media.includes('639px'), addEventListener: vi.fn(), removeEventListener: vi.fn(),
    })))
    vi.stubGlobal('IntersectionObserver', class {
      constructor(callback: IntersectionObserverCallback) {
        reachBottom = () => callback(
          [{ isIntersecting: true } as IntersectionObserverEntry],
          this as unknown as IntersectionObserver,
        )
      }
      observe() {}
      disconnect() {}
    })
    const requests: string[] = []
    renderWebhooksPage(requests, { webhookCount: 27 })
    expect(await screen.findAllByText('https://example.invalid/hooks/20')).toHaveLength(2)
    expect(screen.queryByText('https://example.invalid/hooks/21')).toBeNull()
    await waitFor(() => expect(reachBottom).toBeDefined())
    await act(async () => reachBottom?.())
    expect(await screen.findAllByText('https://example.invalid/hooks/21')).toHaveLength(2)
    expect(screen.getAllByText(webhookUrl)).toHaveLength(2)
    expect(requests).toContain(`GET /api/v1/projects/${projectId}/webhooks?limit=20&offset=20`)
    expect(screen.queryByRole('button', { name: 'common.next' })).toBeNull()
  })

  it('keeps delivery filters and pagination in the URL', async () => {
    const requests: string[] = []
    renderWebhooksPage(requests, {
      deliveryCount: 43,
      initialSearch: '?view=deliveries&offset=20&status=failed&channel=notification',
    })

    await waitFor(() => expect(requests).toContain(
      `GET /api/v1/projects/${projectId}/outbox-deliveries?limit=20&offset=20&status=failed&channel=notification`,
    ))
    expect(screen.getByTestId('location')).toHaveTextContent('?view=deliveries&offset=20&status=failed&channel=notification')
    expect(await screen.findByRole('combobox', { name: 'deliveries.statusFilter' })).toHaveAttribute('data-value', 'failed')
    expect(screen.getByRole('combobox', { name: 'deliveries.channelFilter' })).toHaveAttribute('data-value', 'notification')

    fireEvent.click(screen.getByRole('button', { name: 'deliveries.next' }))
    await waitFor(() => expect(requests).toContain(
      `GET /api/v1/projects/${projectId}/outbox-deliveries?limit=20&offset=40&status=failed&channel=notification`,
    ))
    expect(screen.getByTestId('location')).toHaveTextContent('offset=40')

    await chooseValue(screen.getByRole('combobox', { name: 'deliveries.statusFilter' }), 'delivered')
    expect(await screen.findByText('deliveries.noMatches')).toBeInTheDocument()
    expect(screen.getByTestId('location')).toHaveTextContent('?view=deliveries&status=delivered&channel=notification')
    expect(screen.getByTestId('location')).not.toHaveTextContent('offset=')
  })

  it('falls back to the first delivery page for an unsafe URL offset', async () => {
    const requests: string[] = []
    renderWebhooksPage(requests, {
      initialSearch: '?view=deliveries&offset=9999999999999999',
    })

    await waitFor(() => expect(requests).toContain(
      `GET /api/v1/projects/${projectId}/outbox-deliveries?limit=20&offset=0`,
    ))
    expect(await screen.findAllByRole('button', { name: 'deliveries.openDetails' })).toHaveLength(2)
  })

  it('opens delivery details through a real button and requeues a failure', async () => {
    const requests: string[] = []
    renderWebhooksPage(requests, { initialView: 'deliveries' })

    const open = (await screen.findAllByRole('button', { name: 'deliveries.openDetails' }))[0]
    expect(open).toHaveAttribute('aria-expanded', 'false')
    fireEvent.click(open)
    expect(open).toHaveAttribute('aria-expanded', 'true')
    expect(await screen.findByText('deliveries.details')).toBeInTheDocument()
    expect(requests).toContain(`GET /api/v1/outbox-deliveries/${deliveryId}`)

    fireEvent.click(screen.getAllByRole('button', { name: 'deliveries.requeue' })[0])
    await waitFor(() => expect(requests).toContain(`POST /api/v1/outbox-deliveries/${deliveryId}/requeue`))
  })

  it('shows retry when the webhook list fails', async () => {
    renderWebhooksPage([], { failWebhookLoadOnce: true })

    expect(await screen.findByText('webhooks.loadFailed')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'common.retry' }))
    expect(await screen.findAllByText(webhookUrl)).toHaveLength(2)
  })

  it('shows retry for delivery list and detail failures', async () => {
    const requests: string[] = []
    renderWebhooksPage(requests, { initialView: 'deliveries', failDeliveryLoadOnce: true, failDetailLoadOnce: true })

    expect(await screen.findByText('deliveries.loadFailed')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'common.retry' }))
    fireEvent.click((await screen.findAllByRole('button', { name: 'deliveries.openDetails' }))[0])
    expect(await screen.findByText('deliveries.detailFailed')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'common.retry' }))
    await waitFor(() => expect(requests.filter(request => request === `GET /api/v1/outbox-deliveries/${deliveryId}`)).toHaveLength(2))
  })

  it('shows retry when notification events fail', async () => {
    renderWebhooksPage([], { initialView: 'notifications', failEventsLoadOnce: true })

    expect(await screen.findByText('notifications.eventsFailed')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'common.retry' }))
    expect(await screen.findAllByText('Pipeline failed')).toHaveLength(2)
  })

  it('keeps the delivery list on a transient refresh failure and refreshes it on retry', async () => {
    const options = { initialView: 'deliveries' as const, deliveryRefreshError: 503 as const, deliveryCount: 1 }
    const client = renderWebhooksPage([], options)

    await screen.findAllByText('pipeline.failed.1')
    await act(() => client.invalidateQueries({ queryKey: ['outbox-deliveries', projectId] }))

    expect(await screen.findByText('deliveries.loadFailed')).toBeInTheDocument()
    expect(screen.getAllByText('pipeline.failed.1')).toHaveLength(2)
    options.deliveryCount = 2
    fireEvent.click(screen.getByRole('button', { name: 'common.retry' }))
    expect(await screen.findAllByText('pipeline.failed.2')).toHaveLength(2)
    expect(screen.queryByText('deliveries.loadFailed')).not.toBeInTheDocument()
    expect(screen.getAllByText('pipeline.failed.1')).toHaveLength(2)
  })

  it('hides delivery rows and details when a refresh denies access', async () => {
    const client = renderWebhooksPage([], { initialView: 'deliveries', deliveryRefreshError: 403 })

    await screen.findAllByText('pipeline.failed.1')
    fireEvent.click(screen.getAllByRole('button', { name: 'deliveries.openDetails' })[0])
    await screen.findAllByText('unsupported notification channel: email')
    await act(() => client.invalidateQueries({ queryKey: ['outbox-deliveries', projectId] }))

    expect(await screen.findByText('errors.forbidden.title')).toBeInTheDocument()
    expect(screen.queryByText('pipeline.failed.1')).not.toBeInTheDocument()
    expect(screen.queryByText('unsupported notification channel: email')).not.toBeInTheDocument()
  })

  it.each([
    { view: 'deliveries', row: 'pipeline.failed.1', endpoint: '/outbox-deliveries?' },
    { view: 'notifications', row: 'Pipeline failed', endpoint: '/notification-events?' },
  ] as const)('hides $view when the stream reconnect denies access', async ({ view, row, endpoint }) => {
    vi.spyOn(window.navigator, 'userAgent', 'get').mockReturnValue('Mozilla/5.0')
    const requests: string[] = []
    let deliveryStream!: ReadableStreamDefaultController<Uint8Array>
    const stream = new ReadableStream<Uint8Array>({
      start(controller) { deliveryStream = controller },
    })
    const notificationStream = vi.fn(() => new Response(null, { status: 403 }))
      .mockReturnValueOnce(new Response(stream))
    renderWebhooksPage(requests, { initialView: view, notificationStream })
    await screen.findAllByText(row)
    const detailMessage = 'unsupported notification channel: email'
    if (view === 'deliveries') {
      fireEvent.click(screen.getAllByRole('button', { name: 'deliveries.openDetails' })[0])
      await screen.findAllByText(detailMessage)
    }

    vi.useFakeTimers()
    try {
      await act(async () => deliveryStream.close())
      await act(async () => vi.advanceTimersByTimeAsync(5000))
      expect(notificationStream).toHaveBeenCalledTimes(2)
      expect(screen.getByText('errors.forbidden.title')).toBeInTheDocument()
      expect(screen.queryAllByText(row)).toHaveLength(0)
      expect(screen.queryAllByText(detailMessage)).toHaveLength(0)
      expect(requests.filter(request => request.includes(endpoint))).toHaveLength(1)
    } finally {
      vi.useRealTimers()
    }
  })

  it('saves the complete channel editor independently of notification history', async () => {
    const requests: string[] = []
    const writes: string[] = []
    renderWebhooksPage(requests, { initialView: 'notification-channels', channelCount: 2, writes })

    fireEvent.change(await screen.findByDisplayValue('dashboard-1'), { target: { value: 'new-dashboard' } })
    expect(screen.getByDisplayValue('dashboard-2')).toBeInTheDocument()
    expect(requests.some((request) => request.includes('/notification-events?'))).toBe(false)
    fireEvent.click(screen.getByRole('button', { name: 'common.save' }))

    await waitFor(() => expect(writes).toHaveLength(1))
    expect(JSON.parse(writes[0])).toEqual([
      expect.objectContaining({ target: 'new-dashboard', enabled: false, quiet_bypass_statuses: ['failed', 'canceled'] }),
      expect.objectContaining({ target: 'dashboard-2', enabled: false, quiet_bypass_statuses: ['failed', 'canceled'] }),
    ])
  })

  it('keeps deletion confirmation open on failure and allows retry', async () => {
    const requests: string[] = []
    renderWebhooksPage(requests, { failDeleteOnce: true })

    fireEvent.click((await screen.findAllByRole('button', { name: `common.delete ${webhookUrl}` }))[0])
    expect(await screen.findByText('webhooks.deleteConfirm')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'common.delete' }))
    expect(await screen.findByText('webhooks.deleteFailed')).toBeInTheDocument()
    expect(screen.getByRole('alertdialog')).toBeInTheDocument()

    fireEvent.click(screen.getByRole('button', { name: 'common.delete' }))
    await waitFor(() => expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument())
    expect(requests.filter(request => request === `DELETE /api/v1/webhooks/${webhookId}`)).toHaveLength(2)
  })
})
