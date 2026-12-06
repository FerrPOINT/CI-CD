import { cleanup, render, screen, within } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { MemoryRouter } from 'react-router'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { api } from '@/api/client'
import { DashboardPage } from './index'
vi.mock('@/api/client', async original => ({ ...await original<object>(), api: vi.fn() }))
const { permits } = vi.hoisted(() => ({ permits: vi.fn(() => true) }))
vi.mock('@pdlc/ui/auth', async original => ({
  ...await original<object>(),
  useApplicationAccess: () => ({ permits }),
}))
function mount() {
  return render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter>
        <DashboardPage />
      </MemoryRouter>
    </QueryClientProvider>,
  )
}
afterEach(() => {
  cleanup()
  vi.resetAllMocks()
  permits.mockReturnValue(true)
})
describe('workspace dashboard', () => {
  it('separately counts spaces, repositories and configurations without per-config requests', async () => {
    vi.mocked(api).mockImplementation(async (path) =>
      path === '/runners?limit=1'
        ? { items: [], total: 187 }
        : path === '/runners?limit=1&status=online'
          ? { items: [], total: 112 }
        : path === '/workspace-summary'
          ? { spaces: 2, repositories: 3, configurations: 4, queued: 5, running: 6, failed: 7 }
          : path.startsWith('/catalog')
            ? { items: [] }
            : { items: [], total: 0 },
    )
    mount()
    await screen.findByText('CI-конфигурации')
    const resources = within(screen.getByRole('region', { name: 'Ресурсы' }))
    const ci = within(screen.getByRole('region', { name: 'Состояние CI' }))
    expect(resources.getByRole('heading', { name: 'Ресурсы' }).closest('.base-card')).toBeNull()
    expect(ci.getByRole('heading', { name: 'Состояние CI' }).closest('.base-card')).toBeNull()
    expect(ci.getByRole('link', { name: 'Исполнители онлайн' }).closest('.base-card')).toBeNull()
    expect(resources.getByRole('group', { name: 'Пространства' })).toHaveTextContent('2')
    expect(resources.getByRole('group', { name: 'Репозитории' })).toHaveTextContent('3')
    expect(resources.getByRole('group', { name: 'CI-конфигурации' })).toHaveTextContent('4')
    expect(await ci.findByText('112 / 187')).toBeVisible()
    expect(new Set([...resources.getAllByRole('group'), ...ci.getAllByRole('group')].map(
      metric => metric.closest('.base-card'),
    )).size).toBe(6)
    expect(ci.getByRole('link', { name: 'С ошибкой' })).toHaveAttribute('href', '/?status=failed')
    expect(screen.getAllByRole('heading', { name: 'Пайплайны' })).toHaveLength(1)
    expect(vi.mocked(api).mock.calls.some(([path]) => path.startsWith('/projects'))).toBe(false)
  })
  it('only loads the runner summary for administrators', async () => {
    permits.mockReturnValue(false)
    vi.mocked(api).mockImplementation(async path =>
      path === '/workspace-summary'
        ? { spaces: 2, repositories: 3, configurations: 4, queued: 5, running: 6, failed: 7 }
        : { items: [], total: 0 },
    )
    mount()
    await screen.findByText('CI-конфигурации')
    expect(screen.queryByRole('link', { name: 'Исполнители онлайн' })).toBeNull()
    expect(vi.mocked(api).mock.calls.some(([path]) => path.startsWith('/runners'))).toBe(false)
  })
  it('reports unavailable counters while keeping independently available execution history', async () => {
    vi.mocked(api).mockImplementation(async (path) => {
      if (path.startsWith('/runners?')) return { items: [], total: 0 }
      if (path === '/workspace-summary') throw new Error('unavailable')
      if (path.startsWith('/workspace-pipelines'))
        return {
          total: 1,
          items: [
            {
              id: 'run',
              repository_id: 'repo',
              repository_name: 'group/api',
              configuration_id: 'config',
              configuration_name: 'Build',
              git_ref: 'main',
              status: 'success',
              created_at: '2026-10-09T00:00:00Z',
              pipeline_id: 'run',
            },
          ],
        }
      return { items: [], total: 0 }
    })
    mount()
    expect(await screen.findByRole('alert')).toHaveTextContent('Сводка недоступна')
    expect((await screen.findByRole('table', { name: 'Запуски пайплайнов' })).closest('.base-card')).toBeVisible()
    expect(await screen.findByText('group/api')).toBeInTheDocument()
    expect(screen.queryByText('Пространства')).toBeNull()
  })
})
