import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { NamespaceLink as Link } from '@pdlc/ui/ui'
import { MemoryRouter, Route, Routes } from 'react-router'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { PipelinesPage } from './index'
import { ApiError } from '@/api/client'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
vi.mock('@/api/client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/api/client')>()),
  api: vi.fn().mockResolvedValue({ id: 'project-1', name: 'Build', default_branch: 'main' }),
}))

const mocks = vi.hoisted(() => ({
  listPipelines: vi.fn(),
  trigger: vi.fn(),
}))

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, options?: { page?: number }) =>
      options?.page ? `${key} ${options.page}` : key,
  }),
}))
vi.mock('./queries', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./queries')>()),
  listPipelines: mocks.listPipelines,
  useTriggerPipeline: () => ({ mutate: mocks.trigger, isPending: false }),
}))
vi.mock('@pdlc/ui/ui', async (importOriginal) => ({...(await importOriginal<typeof import('@pdlc/ui/ui')>()),...await (() => ({ toast: { success: vi.fn(), error: vi.fn() } }))()}))

function pipeline(index: number) {
  return {
    id: `${String(index).padStart(8, '0')}-0000-4000-8000-000000000000`,
    project_id: 'project-1',
    git_ref: index % 2 ? 'main' : 'release/2026-09',
    status: index === 1 ? 'running' : 'success',
    created_at: '2026-09-19T12:00:00Z',
    started_at: null,
    finished_at: null,
  }
}

function setup() {
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false, retryDelay: 0 } } })}
    >
      <MemoryRouter initialEntries={['/delivery-configs/project-1/pipelines']}>
        <Routes>
          <Route
            path="/delivery-configs/:projectId/pipelines"
            element={
              <>
                <Link to="/delivery-configs/project-2/pipelines">Switch project</Link>
                <PipelinesPage />
              </>
            }
          />
          <Route path="/pipelines/:pipelineId" element={<div>Created pipeline</div>} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  )
}

afterEach(() => { vi.clearAllMocks(); vi.unstubAllGlobals() })

describe('PipelinesPage', () => {
  it.each([
    ['queued', 'muted'],
    ['running', 'warning'],
    ['success', 'success'],
    ['failed', 'danger'],
    ['canceled', 'muted'],
    ['future_state', 'neutral'],
  ])('preserves %s while delegating its semantic tone to Base', async (status, tone) => {
    mocks.listPipelines.mockResolvedValue({ items: [{...pipeline(1),status}], total: 1 })
    setup()
    const label = await screen.findByText(`pipelines.${status}`)
    expect(label).toHaveAttribute('data-tone', tone)
    expect(label).toHaveAttribute('data-appearance', 'inline')
    expect(label.closest('a')).toHaveAttribute('href', `/pipelines/${pipeline(1).id}`)
    expect(screen.getByText('baseUi.page 1 baseUi.of 1')).toBeVisible()
    expect(mocks.trigger).not.toHaveBeenCalled()
  })
  it('uses the exact total and jumps directly to the last server page', async () => {
    vi.stubGlobal('innerHeight', 1480)
    const rows = Array.from({ length: 21 }, (_, index) => pipeline(index + 1))
    mocks.listPipelines.mockImplementation(async (_project: string, limit: number, offset: number) => ({ items: rows.slice(offset, offset + limit), total: rows.length }))
    setup()

    expect(await screen.findAllByRole('link', { name: /#000000/ })).toHaveLength(20)
    expect(mocks.listPipelines.mock.lastCall?.slice(0, 3)).toEqual(['project-1', 20, 0])
    fireEvent.click(screen.getByRole('button', { name: 'baseUi.page 2' }))
    await waitFor(() => expect(mocks.listPipelines.mock.lastCall?.slice(0, 3)).toEqual(['project-1', 20, 20]))
    await waitFor(() => expect(screen.getAllByRole('link', { name: /#000000/ })).toHaveLength(1))
    expect(screen.getByRole('button', { name: 'projects.next' })).toBeDisabled()
  })

  it('starts from the first page when the project changes', async () => {
    vi.stubGlobal('innerHeight', 1480)
    const rows = Array.from({ length: 21 }, (_, index) => pipeline(index + 1))
    mocks.listPipelines.mockImplementation(async (_project: string, limit: number, offset: number) => ({ items: rows.slice(offset, offset + limit), total: rows.length }))
    setup()
    fireEvent.click(await screen.findByRole('button', { name: 'projects.next' }))
    fireEvent.click(screen.getByRole('link', { name: 'Switch project' }))
    await waitFor(() => expect(mocks.listPipelines.mock.lastCall?.slice(0, 3)).toEqual(['project-2', 20, 0]))
  })

  it('opens a newly triggered pipeline instead of leaving the user in the list', async () => {
    mocks.listPipelines.mockResolvedValue({ items: [], total: 0 })
    mocks.trigger.mockImplementation(
      (_gitRef: string, callbacks: { onSuccess: (value: unknown) => void }) =>
        callbacks.onSuccess({ pipeline: { id: 'new-pipeline' } }),
    )
    setup()

    const run = screen.getByRole('button', { name: 'pipelines.run' })
    await waitFor(() => expect(run).toBeEnabled())
    fireEvent.click(run)
    const form = screen.getByRole('form', { name: 'pipelines.run' })
    expect(within(form).getByLabelText('pipelines.gitRef')).toHaveValue('main')
    fireEvent.change(within(form).getByLabelText('pipelines.gitRef'), {
      target: { value: 'feature/ui' },
    })
    fireEvent.click(within(form).getByRole('button', { name: 'pipelines.run' }))
    expect(mocks.trigger).toHaveBeenCalledWith('feature/ui', expect.any(Object))
    expect(screen.getByText('Created pipeline')).toBeInTheDocument()
  })

  it('offers retry when the run list fails to load', async () => {
    mocks.listPipelines.mockRejectedValue(new ApiError({ kind: 'api', status: 503, message: 'offline' }))
    setup()
    expect(await screen.findByRole('alert')).toHaveTextContent('baseUi.readError')
    expect(screen.queryByText('offline')).not.toBeInTheDocument()
    expect(screen.queryByText('common.empty')).not.toBeInTheDocument()
    mocks.listPipelines.mockResolvedValue({ items: [pipeline(1)], total: 1 })
    fireEvent.click(screen.getByRole('button', { name: 'common.retry' }))
    expect(await screen.findByText('pipelines.running')).toBeInTheDocument()
    expect(mocks.listPipelines.mock.lastCall?.slice(0, 3)).toEqual(['project-1', 20, 0])
  })
})
