import { chooseValue } from '../../test/choice'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { MemoryRouter, Route, Routes } from 'react-router'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { EnvironmentStandPage, EnvironmentsPage } from './index'

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string, options?: { name?: string; ref?: string; count?: number; total?: number }) =>
    options?.name ? `${key} ${options.name}` : options?.ref ? `${key} ${options.ref}` : options?.count !== undefined ? `${key} ${options.count}/${options.total}` : key }),
}))

vi.mock('@pdlc/ui/ui', async (importOriginal) => ({...(await importOriginal<typeof import('@pdlc/ui/ui')>()),...await (() => ({
  toast: { error: vi.fn(), success: vi.fn() },
}))()}))

const projectId = '22222222-2222-4222-8222-222222222222'
const environmentId = '66666666-6666-4666-8666-666666666666'
const workspaceEnvironmentId = '55555555-5555-4555-8555-555555555555'
const pendingDeploymentId = '77777777-7777-4777-8777-777777777777'
const successDeploymentId = '99999999-9999-4999-8999-999999999999'
const pipelineId = '11111111-1111-4111-8111-111111111111'
const now = '2026-09-01T12:00:00Z'

function renderEnvironmentsPage(requests: string[], override?: (url: string, method: string) => Promise<Response> | undefined, suffix = '') {
  vi.stubGlobal('innerHeight', 1880)
  vi.stubGlobal('fetch', vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString()
    const method = init?.method ?? 'GET'
    requests.push(`${method} ${url}`)
    const target = new URL(url, 'https://forge-fixture.invalid')
    const list = method === 'GET' && /\/(environments|deployments)$/.test(target.pathname)
    const response = override?.(target.pathname, method)
    if (response) return list ? response.then(result => result.ok
        ? result.json().then(rows => json(resourcePage(rows, target.searchParams)))
        : result) : response
    if (target.pathname === `/api/v1/projects/${projectId}/environments`) {
      return json(resourcePage([
        {
          id: environmentId,
          project_id: projectId,
          name: 'production',
          url: 'https://prod.example.invalid',
          status: 'available',
          purpose: 'stand',
          protected: true,
          required_approvals: 1,
          created_at: now,
        },
        {
          id: workspaceEnvironmentId,
          project_id: projectId,
          name: 'temporary workspace',
          url: null,
          status: 'available',
          purpose: 'workspace_target',
          protected: false,
          required_approvals: 0,
          created_at: now,
        },
      ], target.searchParams))
    }
    if (target.pathname === `/api/v1/environments/${environmentId}/deployments`) {
      return json(resourcePage([
        {
          id: pendingDeploymentId,
          environment_id: environmentId,
          pipeline_id: null,
          rollback_of_id: null,
          git_ref: 'main',
          status: 'pending',
          approval_required: true,
          approval_state: 'pending',
          approval_count: 0,
          required_approvals: 1,
          created_at: now,
        },
        {
          id: successDeploymentId,
          environment_id: environmentId,
          pipeline_id: pipelineId,
          rollback_of_id: null,
          git_ref: 'release-2026-08',
          status: 'success',
          approval_required: false,
          approval_state: 'not_required',
          approval_count: 0,
          required_approvals: 0,
          created_at: now,
        },
      ], target.searchParams))
    }
    if (url === `/api/v1/deployments/${pendingDeploymentId}/approvals`) {
      return json({
        id: pendingDeploymentId,
        environment_id: environmentId,
        pipeline_id: pipelineId,
        rollback_of_id: null,
        git_ref: 'main',
        status: 'pending',
        approval_required: true,
        approval_state: 'approved',
        approval_count: 1,
        required_approvals: 1,
        created_at: now,
      })
    }
    if (url === `/api/v1/deployments/${successDeploymentId}/rollback`) {
      return json({
        id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
        environment_id: environmentId,
        pipeline_id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb',
        rollback_of_id: successDeploymentId,
        git_ref: 'release-2026-08',
        status: 'pending',
        approval_required: false,
        approval_state: 'not_required',
        approval_count: 0,
        required_approvals: 0,
        created_at: now,
      })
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
      <MemoryRouter initialEntries={[`/delivery-configs/${projectId}/environments${suffix}`]}>
        <Routes>
          <Route path="/delivery-configs/:projectId/environments" element={<EnvironmentsPage />} />
          <Route path="/delivery-configs/:projectId/environments/:environmentId" element={<EnvironmentStandPage />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return client
}

it('opens the exact stand with its address and deployment history', async () => {
  const requests: string[] = []
  renderEnvironmentsPage(requests, undefined, `/${environmentId}`)
  expect(await screen.findByRole('heading', { name: 'Стенд production' })).toBeVisible()
  expect(screen.getByRole('link', { name: 'https://prod.example.invalid' })).toHaveAttribute('href', 'https://prod.example.invalid/')
  expect(await screen.findByText('release-2026-08')).toBeVisible()
  expect(screen.queryByText('temporary workspace')).not.toBeInTheDocument()
  const reads = requests.filter((request) => request.includes(`/projects/${projectId}/environments?`))
  expect(reads).toEqual([expect.stringContaining(`id=${environmentId}&limit=1`)])
})

type ListRow = {
  id: string; status: string; name?: string; git_ref?: string;
  url?: string | null; purpose?: string;
  runtime_receipt?: { phase: string; receipt?: unknown };
};
function resourcePage<Row extends ListRow>(rows: Row[], params: URLSearchParams) {
  const offset = Number(params.get('offset') ?? 0);
  const limit = Number(params.get('limit') ?? 100);
  const q = params.get('q')?.toLowerCase() ?? '';
  const status = params.get('status');
  const id = params.get('id');
  const matches = rows.filter((row) =>
    (!id || row.id === id) &&
    (!status || row.status === status) &&
    (params.get('exclude_workspace_targets') !== 'true' || row.purpose !== 'workspace_target') &&
    (params.get('confirmed') !== 'true' || Boolean(row.runtime_receipt?.receipt)) &&
    `${row.name ?? ''} ${row.git_ref ?? ''} ${row.url ?? ''}`.toLowerCase().includes(q)
  );
  return { items: matches.slice(offset, offset + limit), total: matches.length };
}

function json(value: unknown): Promise<Response> {
  return Promise.resolve(new Response(JSON.stringify(value), {
    status: 200,
    headers: { 'Content-Type': 'application/json' },
  }))
}

function failure(): Promise<Response> {
  return Promise.resolve(new Response('failure', { status: 500 }))
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe('EnvironmentsPage protected delivery controls', () => {
  it('lists permanent stands and preserves direct links to workspace delivery history', async () => {
    renderEnvironmentsPage([])
    await screen.findByText('production')
    expect(screen.queryByText('temporary workspace')).not.toBeInTheDocument()
    cleanup()
    renderEnvironmentsPage([], undefined, `?environment_id=${workspaceEnvironmentId}`)
    expect(await screen.findByText('temporary workspace')).toBeInTheDocument()
  })

  it('opens and focuses the exact deployment from a workspace link', async () => {
    HTMLElement.prototype.scrollIntoView = vi.fn()
    renderEnvironmentsPage([], undefined, `?environment_id=${environmentId}&deployment_id=${successDeploymentId}`)
    expect(await screen.findByText(`Деплой #${successDeploymentId.slice(0, 8)} · Выбран`)).toBeInTheDocument()
    const selected = screen.getByText(`Деплой #${successDeploymentId.slice(0, 8)} · Выбран`).closest('li')
    await waitFor(() => expect(selected).toHaveFocus())
    expect(selected).toHaveAttribute('aria-current', 'true')
  })
  it('shows approval state and sends approval and rollback actions', async () => {
    const requests: string[] = []
    renderEnvironmentsPage(requests)

    expect(await screen.findByText('production')).toBeInTheDocument()
    expect(screen.getByText('environments.protected · 1')).toBeInTheDocument()
    expect(screen.queryByText('environments.capabilityTitle')).not.toBeInTheDocument()

    fireEvent.click(screen.getByRole('button', { name: 'environments.deploymentsFor production' }))

    expect(await screen.findByText(/deployments.approvalPending 0\/1/)).toBeInTheDocument()
    fireEvent.click(screen.getByText('deployments.approve'))
    expect(screen.getByText('deployments.confirmApproved main')).toBeInTheDocument()
    fireEvent.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'deployments.approve' }))
    await waitFor(() => expect(requests).toContain(`POST /api/v1/deployments/${pendingDeploymentId}/approvals`))
    await waitFor(() => expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument())
    fireEvent.click(screen.getByText('deployments.rollback'))
    expect(screen.getByText('deployments.confirmRollback release-2026-08')).toBeInTheDocument()
    fireEvent.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'deployments.rollback' }))

    await waitFor(() => {
      expect(requests).toContain(`POST /api/v1/deployments/${pendingDeploymentId}/approvals`)
      expect(requests).toContain(`POST /api/v1/deployments/${successDeploymentId}/rollback`)
    })
  })

  it('paginates and filters long environment lists without unsafe URL links', async () => {
    const environments = Array.from({ length: 25 }, (_, index) => ({
      id: `env-${index + 1}`, project_id: projectId, name: `env-${String(index + 1).padStart(2, '0')}`,
      url: index === 0 ? 'javascript:alert(1)' : null,
      status: index === 1 ? 'stopped' : 'available', protected: false, required_approvals: 0, created_at: now,
    }))
    renderEnvironmentsPage([], (url) => url.endsWith('/environments') ? json(environments) : undefined)
    expect(await screen.findByText('env-20')).toBeInTheDocument()
    expect(screen.getAllByRole('listitem')).toHaveLength(20)
    expect(screen.queryByRole('link', { name: 'javascript:alert(1)' })).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'environments.deploymentsFor env-01' })).toHaveClass('h-10', 'w-10')
    fireEvent.click(screen.getByRole('button', { name: 'environments.next' }))
    await screen.findByText('env-25')
    expect(screen.getAllByRole('listitem')).toHaveLength(5)
    fireEvent.change(screen.getByRole('searchbox', { name: 'environments.search' }), { target: { value: 'env-07' } })
    await screen.findByText('env-07')
    expect(screen.getAllByRole('listitem')).toHaveLength(1)
    fireEvent.change(screen.getByRole('searchbox', { name: 'environments.search' }), { target: { value: '' } })
    await chooseValue(screen.getByRole('combobox', { name: 'environments.statusFilter' }), 'stopped')
    await screen.findByText('env-02')
    expect(screen.getAllByRole('listitem')).toHaveLength(1)
    expect(screen.getByRole('listitem')).toHaveTextContent('environments.statusStopped')
    expect(screen.getByRole('combobox', { name: 'environments.statusFilter' })).toHaveTextContent('environments.statusStopped')
  })

  it('keeps the expanded deployment page when the parent page resizes', async () => {
    const deployments = Array.from({ length: 43 }, (_, index) => ({
      id: `deployment-${index + 1}`,
      environment_id: environmentId,
      pipeline_id: null,
      rollback_of_id: null,
      git_ref: `resize-proof-${index + 1}`,
      status: 'failed',
      approval_state: 'not_required',
      created_at: now,
    }))
    renderEnvironmentsPage([], (url, method) =>
      method === 'GET' && url.endsWith('/deployments') ? json(deployments) : undefined,
    `?environment_id=${environmentId}`)
    const pagination = await screen.findByRole('navigation', { name: 'deployments.pages' })
    fireEvent.click(within(pagination).getByRole('button', { name: 'deployments.next' }))
    await screen.findByText('resize-proof-21')
    const secondPage = screen.getByRole('navigation', { name: 'deployments.pages' })
    const beforeResize = secondPage.querySelector('[aria-live]')?.textContent
    const firstRow = secondPage.parentElement?.querySelector('[data-page-rows] > li')
    expect(firstRow).toBeTruthy()
    const anchor = within(firstRow as HTMLElement).getByText(/^resize-proof-\d+$/).textContent!

    vi.stubGlobal('innerHeight', 1030)
    fireEvent(window, new Event('resize'))
    await waitFor(() => {
      const afterResize = screen.getByRole('navigation', { name: 'deployments.pages' })
      expect(afterResize.querySelector('[aria-live]')?.textContent).not.toBe(beforeResize)
      expect(screen.getByText(anchor)).toBeVisible()
      expect(screen.queryByText('resize-proof-1')).toBeNull()
    })
  })

  it('hides stale rows on loading failure and retries successfully', async () => {
    const requests: string[] = []
    let failed = false
    const client = renderEnvironmentsPage(requests, (url, method) =>
      method === 'GET' && url.endsWith('/environments') && failed ? failure() : undefined)
    expect(await screen.findByText('production')).toBeInTheDocument()
    failed = true
    await client.invalidateQueries({ queryKey: ['environments'] })
    expect(await screen.findByRole('alert')).toHaveTextContent('environments.loadFailed')
    expect(screen.queryByText('production')).not.toBeInTheDocument()
    failed = false
    fireEvent.click(screen.getByRole('button', { name: 'common.retry' }))
    expect(await screen.findByText('production')).toBeInTheDocument()
  })

  it('preserves form input on create failure and keeps deletion open on failure', async () => {
    let deleteCount = 0
    let finishDelete: ((response: Response) => void) | undefined
    renderEnvironmentsPage([], (url, method) => {
      if (method === 'POST' && url.endsWith('/environments')) return failure()
      if (method === 'DELETE' && url.endsWith(`/environments/${environmentId}`)) {
        deleteCount++
        return deleteCount === 1 ? new Promise(resolve => { finishDelete = resolve }) : json({ deleted: environmentId })
      }
      return undefined
    })
    expect(await screen.findByText('production')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'environments.create' }))
    fireEvent.change(screen.getByRole('textbox', { name: 'environments.name' }), { target: { value: 'staging' } })
    fireEvent.click(screen.getByRole('textbox', { name: 'environments.name' }).closest('form')!.querySelector('button[type="submit"]')!)
    expect(await screen.findByRole('alert')).toHaveTextContent('environments.createFailed')
    expect(screen.getByRole('textbox', { name: 'environments.name' })).toHaveValue('staging')

    fireEvent.click(screen.getByRole('button', { name: 'environments.deleteFor production' }))
    expect(screen.getByText('environments.deleteWarning')).toBeInTheDocument()
    fireEvent.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'common.delete' }))
    await waitFor(() => expect(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'common.delete' })).toBeDisabled())
    finishDelete!(new Response('failure', { status: 500 }))
    expect(await screen.findByText(/environments.deleteFailed/)).toBeInTheDocument()
    fireEvent.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'common.delete' }))
    await waitFor(() => expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument())
    expect(deleteCount).toBe(2)
  })

  it('shows deployment load errors and retries an approval decision in place', async () => {
    let failedList = true
    let approvalCount = 0
    renderEnvironmentsPage([], (url, method) => {
      if (url.endsWith(`/environments/${environmentId}/deployments`) && failedList) return failure()
      if (method === 'POST' && url.endsWith(`/deployments/${pendingDeploymentId}/approvals`)) {
        approvalCount++
        return approvalCount === 1 ? failure() : json({ id: pendingDeploymentId, environment_id: environmentId })
      }
      return undefined
    })
    expect(await screen.findByText('production')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'environments.deploymentsFor production' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('deployments.loadFailed')
    failedList = false
    fireEvent.click(screen.getByRole('button', { name: 'common.retry' }))
    expect(await screen.findByText(/deployments.approvalPending 0\/1/)).toBeInTheDocument()
    fireEvent.click(screen.getByText('deployments.approve'))
    fireEvent.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'deployments.approve' }))
    expect(await screen.findByText(/deployments.actionFailed/)).toBeInTheDocument()
    fireEvent.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'deployments.approve' }))
    await waitFor(() => expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument())
    expect(approvalCount).toBe(2)
  })
})
