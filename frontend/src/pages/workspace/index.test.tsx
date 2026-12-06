import { cleanup, render, screen } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { MemoryRouter, Route, Routes } from 'react-router'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { api, ApiError } from '@/api/client'
import { WorkspacePage } from './index'

vi.mock('@/api/client', async (original) => ({ ...(await original<object>()), api: vi.fn() }))
vi.mock('@/shared/auth/auth-provider', () => ({
  useAuth: () => ({ session: { subject: 'fixture-user' } }),
}))

beforeEach(() => {
  vi.stubGlobal('innerHeight', 248)
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  vi.resetAllMocks()
})

function mount(path: string) {
  return render(
    <QueryClientProvider client={new QueryClient({
      defaultOptions: { queries: { retry: 2, retryDelay: 0 } },
    })}>
      <MemoryRouter initialEntries={[path]}>
        <Routes>
          <Route path="/workspaces/:registry/:namespace/*" element={<WorkspacePage />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  )
}

it.each([
  { state: 'active', writable: true },
  { state: 'archiving', writable: false },
  { state: 'archived', writable: false },
])('uses the admitted Git group when the space is $state', async ({ state, writable }) => {
  const registry = '11111111-1111-4111-8111-111111111111'
  const space = '22222222-2222-4222-8222-222222222222'
  const group = '33333333-3333-4333-8333-333333333333'
  const detail = `/workspace-spaces/${registry}/${space}`
  const repositories = `/git-groups/${group}/repositories?limit=2&offset=0&search=`
  vi.mocked(api).mockImplementation(async (path) => {
    if (path === detail) return {
      registry_instance_id: registry,
      space_id: space,
      state,
      name: 'Пространство A',
      slug: 'A',
      group_id: group,
      group_slug: 'group-a',
    }
    if (path === repositories) return { items: [], total: 0 }
    throw new Error(`Unexpected request: ${path}`)
  })
  mount(`/workspaces/${registry}/${space}/repositories`)

  expect(await screen.findByText('Репозиториев пока нет.')).toBeVisible()
  expect(vi.mocked(api).mock.calls.map(([path]) => path).sort()).toEqual(
    [detail, repositories].sort(),
  )
  const add = screen.queryByRole('button', { name: 'Добавить репозиторий' })
  if (writable) expect(add).toBeEnabled()
  else expect(add).not.toBeInTheDocument()
})

it.each([true, false])('opens the project repository list only for a linked space (%s)', async (linked) => {
  const registry = '11111111-1111-4111-8111-111111111111'
  const space = '22222222-2222-4222-8222-222222222222'
  const group = '33333333-3333-4333-8333-333333333333'
  const project = registry + '/44444444-4444-4444-8444-444444444444'
  const exactView = { view_spaces: registry + '/' + space, view_projects: project }
  const detail = `/workspace-spaces/${registry}/${space}?` + new URLSearchParams({ project })
  const repositories = `/git-groups/${group}/repositories?` + new URLSearchParams({
    limit: '2', offset: '0', search: '', ...exactView,
  })
  vi.mocked(api).mockImplementation(async (path) => {
    if (path === detail && linked) return {
        registry_instance_id: registry, space_id: space, state: 'active',
        name: 'Пространство A', slug: 'A', group_id: group, group_slug: 'group-a',
    }
    if (path === detail) throw new ApiError({ kind: 'api', status: 404, message: 'not found' })
    if (path === repositories) return { items: [], total: 0 }
    throw new Error(`Unexpected request: ${path}`)
  })
  const view = new URLSearchParams({ view_spaces: 'all', project })
  mount(`/workspaces/${registry}/${space}/repositories?${view}`)

  if (linked) {
    expect(await screen.findByText('Репозиториев пока нет.')).toBeVisible()
    const navigation = screen.getByRole('link', { name: 'CI/CD' })
    const destination = new URL(navigation.getAttribute('href')!, 'https://forge.test')
    expect(destination.searchParams.get('view_spaces')).toBe('all')
    expect(destination.searchParams.get('project')).toBe(project)
  } else {
    expect(await screen.findByText('Пространство недоступно в контексте этого проекта.')).toBeVisible()
  }
  expect(vi.mocked(api).mock.calls.map(([path]) => path)).toEqual(linked ? [detail, repositories] : [detail])
})
