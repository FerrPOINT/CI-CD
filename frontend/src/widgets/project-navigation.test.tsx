import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { MemoryRouter, useLocation } from 'react-router'
import { afterEach, expect, it, vi } from 'vitest'
import { api } from '@/api/client'
import { ProjectNavigation } from './project-navigation'
import { WorkspaceLinks } from './workspace-links'
vi.mock('@/api/client', () => ({ api: vi.fn() }))
vi.mock('@pdlc/ui/auth', async (original) => ({
  ...(await original<typeof import('@pdlc/ui/auth')>()),
  useApplicationAccess: () => ({ permits: () => true }),
}))
vi.mock('@pdlc/ui/ui', async (original) => ({
  ...(await original<typeof import('@pdlc/ui/ui')>()),
  usePlatformServices: () => ({ services: [
    { key: 'task-tracker', ui_url: 'https://example.test/tracker/' },
    { key: 'wiki', ui_url: 'https://example.test/wiki/' },
    { key: 'admin-panel', ui_url: 'https://example.test/admin/' },
  ] }),
}))
const registry = '11111111-1111-4111-8111-111111111111'
const first = '22222222-2222-4222-8222-222222222222'
const second = '33333333-3333-4333-8333-333333333333'
const spaces = [first, second].map((id, index) => ({
  registry_instance_id: registry,
  space_id: id,
  name: 'Same name',
  slug: index ? 'TWO' : 'ONE',
}))
const projects = [first, second].map((id, index) => ({
  project: { tracker_instance_id: registry, project_id: id },
  name: index ? 'Marketplace' : 'PDLC',
  key: index ? 'MARKET' : 'PDLC',
}))
function View() {
  const location = useLocation()
  return (
    <>
      <ProjectNavigation />
      <output>{location.pathname + location.search}</output>
    </>
  )
}
function mount(path: string) {
  return render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter initialEntries={[path]}>
        <View />
      </MemoryRouter>
    </QueryClientProvider>,
  )
}
afterEach(() => {
  cleanup()
  vi.resetAllMocks()
})
it('carries the selected view to Tracker and Wiki and opens the exact Admin space', () => {
  const view = new URLSearchParams({
    view_spaces: registry + '/' + first + ',' + registry + '/' + second,
    view_projects: registry + '/' + first,
  })
  render(
    <MemoryRouter initialEntries={['/spaces?' + view]}>
      <WorkspaceLinks space={spaces[1]} />
    </MemoryRouter>,
  )
  expect(screen.getByRole('link', { name: 'Проекты Tracker' })).toHaveAttribute(
    'href', 'https://example.test/tracker/projects?' + view,
  )
  expect(screen.getByRole('link', { name: 'Пространства Wiki' })).toHaveAttribute(
    'href', 'https://example.test/wiki/spaces?' + view,
  )
  expect(screen.getByRole('link', { name: 'Управление пространством' })).toHaveAttribute(
    'href', 'https://example.test/admin/spaces/manage?' + new URLSearchParams({
      registry_instance_id: registry, space_id: second,
    }),
  )
})

it('opens a different Tracker project in the same section and keeps both project links', async () => {
  vi.mocked(api).mockResolvedValue({ items: projects, total: 2 })
  const view = new URLSearchParams({
    view_spaces: registry + '/' + first + ',' + registry + '/' + second,
    view_projects: registry + '/' + first,
  })
  mount(`/workspaces/${registry}/${first}/pipelines?${view}`)
  const pdlc = await screen.findByRole('link', { name: 'PDLC' })
  const marketplace = screen.getByRole('link', { name: 'Marketplace · MARKET' })
  expect(pdlc).toHaveAttribute('aria-current', 'true')
  expect(api).toHaveBeenCalledWith(
    expect.stringMatching(/^\/view-projects\?/),
    expect.objectContaining({ signal: expect.any(AbortSignal) }),
  )
  const catalogUrl = new URL(String(vi.mocked(api).mock.calls[0]?.[0]), 'https://forge.test')
  expect(catalogUrl.searchParams.get('view_spaces')).toBe(view.get('view_spaces'))
  expect(catalogUrl.searchParams.get('view_projects')).toBeNull()

  fireEvent.click(marketplace)
  const destination = new URL(screen.getByRole('status').textContent!, 'https://forge.test')
  expect(destination.pathname).toBe('/spaces/pipelines')
  expect(destination.searchParams.get('view_projects')).toBe(registry + '/' + second)
  expect(destination.searchParams.get('view_spaces')).toBe(view.get('view_spaces'))
  expect(marketplace).toHaveAttribute('aria-current', 'true')
  expect(pdlc).toHaveAttribute('aria-current', 'false')
})

it('can reach projects returned beyond the first page', async () => {
  vi.mocked(api).mockImplementation(async (path) => ({
    items: [projects[path.includes('offset=1&') ? 1 : 0]],
    total: 2,
  }))
  mount('/')
  await screen.findByRole('link', { name: 'PDLC' })
  fireEvent.click(screen.getByRole('button', { name: 'Показать ещё проекты' }))
  expect(await screen.findByRole('link', { name: 'Marketplace · MARKET' })).toBeVisible()
})
