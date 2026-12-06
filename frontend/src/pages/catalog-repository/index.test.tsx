import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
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

it.each(['pipelines', 'deployments'])(
  'keeps repository %s configuration choices in the verified namespace',
  async (tab) => {
    mount(namespace, tab)
    await screen.findByRole('heading', { name: 'project/api' })
    fireEvent.click(screen.getByRole('button', { name: 'Фильтры' }))
    await waitFor(() =>
      expect(api).toHaveBeenCalledWith(
        `/catalog/repositories/${repository}/delivery-configs?limit=50&offset=0&search=&managed=true&registry_instance_id=${registry}&namespace_id=${namespace}`,
        expect.objectContaining({ signal: expect.any(AbortSignal) }),
      ),
    )
    expect(api).toHaveBeenCalledWith(
      `/catalog/repositories/${repository}/${tab}?limit=20&offset=0`,
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    )
    expect(vi.mocked(api).mock.calls.map(([path]) => path)).not.toContain(
      `/namespace-contexts/${registry}/${namespace}`,
    )
  },
)

it('rejects a foreign namespace before loading repository executions', async () => {
  mount('44444444-4444-4444-8444-444444444444', 'pipelines')
  expect(await screen.findByRole('alert')).toHaveTextContent(
    'Репозиторий принадлежит другому проекту',
  )
  expect(
    vi.mocked(api).mock.calls.some(([path]) =>
      path.startsWith(`/catalog/repositories/${repository}/pipelines`),
    ),
  ).toBe(false)
})

it('drops deployment-only filters when navigating to repository pipelines', async () => {
  mount(namespace, 'deployments', '&environment_id=env&approval_state=pending')
  await screen.findByRole('heading', { name: 'project/api' })
  fireEvent.click(screen.getByRole('link', { name: 'Пайплайны' }))
  await waitFor(() => expect(api).toHaveBeenCalledWith(`/catalog/repositories/${repository}/pipelines?limit=20&offset=0`, expect.objectContaining({ signal: expect.any(AbortSignal) })))
  expect(vi.mocked(api).mock.calls.filter(([path]) => path.includes('/pipelines?')).every(([path]) => !path.includes('environment_id') && !path.includes('approval_state'))).toBe(true)
})

it('reads hosted files using the current public name', async () => {
  kind = 'hosted'
  mount(namespace, 'files')
  expect(await screen.findByText('main.rs')).toBeInTheDocument()
  expect(vi.mocked(api).mock.calls.some(([path]) => path.startsWith('/repos/project%2Fapi/tree'))).toBe(true)
  expect(vi.mocked(api).mock.calls.some(([path]) => path.includes('/repos/private-storage-id'))).toBe(false)
})
