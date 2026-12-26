import { cleanup, render, screen } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { MemoryRouter, Route, Routes } from 'react-router'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { api } from '@/api/client'
import { CatalogRepositoryPage } from './index'

vi.mock('@/api/client', async importOriginal => ({ ...await importOriginal<object>(), api: vi.fn() }))

const registry = '11111111-1111-4111-8111-111111111111'
const namespace = '22222222-2222-4222-8222-222222222222'
const repository = '33333333-3333-4333-8333-333333333333'
let kind = 'external'

beforeEach(() => {
  kind = 'external'
  vi.mocked(api).mockImplementation(async (path) => {
    if (path === `/catalog/repositories/${repository}`)
      return {
        id: repository,
        namespace: { registry_instance_id: registry, namespace_id: namespace },
        public_name: 'project/api',
        kind,
        storage_name: 'private-storage-id',
        ready: true,
        state: 'active',
        external_url: 'https://example.test/api.git',
      }
    if (path.startsWith(`/catalog/repositories/${repository}/pulls?`)) return { items: [], total: 0 }
    if (path.split('?')[0] === '/repos/project%2Fapi/refs')
      return { items: [{ name: 'main', kind: 'branch', sha: 'a'.repeat(40) }], total: 1 }
    if (path.split('?')[0] === '/repos/project%2Fapi/revision') return {default_branch:'main',commit:{sha:'a'.repeat(40),short_sha:'aaaaaaa',message:'Latest',author:'User',date:'2026-09-19T00:00:00Z'}}
    if (path.split('?')[0] === '/repos/project%2Fapi/tree')
      return { items: [{ name: 'main.rs', path: 'main.rs', kind: 'blob', sha: 'a'.repeat(40) }], total: 1 }
    if (path.startsWith('/workspace-spaces/'))
      return { name: 'Same name', slug: 'ONE', group_id: repository }
    return { items: [], total: 0 }
  })
})

afterEach(() => {
  cleanup()
  vi.resetAllMocks()
})

function mount(selectedNamespace: string, tab: string, suffix = '') {
  const path = `/catalog/repositories/${repository}?tab=${tab}&registry_instance_id=${registry}&namespace_id=${selectedNamespace}${suffix}`
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter initialEntries={[path]}>
        <Routes>
          <Route path="/catalog/repositories/:id" element={<CatalogRepositoryPage />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  )
}

it('opens project CI/CD with the precise space, project and repository selection', async () => {
  const project = registry + '/' + repository
  mount(namespace, 'code', `&project=${project}&view_spaces=all`)
  await screen.findByRole('heading', { name: 'project/api' })
  const link = screen.getByRole('link', { name: 'CI/CD' })
  const url = new URL(link.getAttribute('href')!, 'https://forge.test')
  expect(url.pathname).toBe(`/workspaces/${registry}/${namespace}/ci-cd`)
  expect(url.searchParams.get('repository_id')).toBe(repository)
  expect(url.searchParams.get('project')).toBe(project)
  expect(url.searchParams.get('view_spaces')).toBe('all')
  expect(url.searchParams.get('tab')).toBe('pipelines')
  expect(screen.queryByRole('link', { name: 'Пайплайны' })).not.toBeInTheDocument()
  expect(screen.queryByRole('link', { name: 'Деплои' })).not.toBeInTheDocument()
})

it('rejects a foreign namespace before opening repository CI/CD', async () => {
  mount('44444444-4444-4444-8444-444444444444', 'code')
  expect(await screen.findByRole('alert')).toHaveTextContent(
    'Репозиторий принадлежит другому проекту',
  )
  expect(screen.queryByRole('link', { name: 'CI/CD' })).not.toBeInTheDocument()
})

it('reads hosted files using the current public name', async () => {
  kind = 'hosted'
  mount(namespace, 'code')
  expect(await screen.findByText('main.rs')).toBeInTheDocument()
  expect(vi.mocked(api).mock.calls.some(([path]) => path.startsWith('/repos/project%2Fapi/tree'))).toBe(true)
  expect(vi.mocked(api).mock.calls.some(([path]) => path.includes('/repos/private-storage-id'))).toBe(false)
})
