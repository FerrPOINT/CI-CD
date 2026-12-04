import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { MemoryRouter, useLocation } from 'react-router'
import { afterEach, expect, it, vi } from 'vitest'
import { useProjectDisclosures } from '@pdlc/ui/lib'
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
function View({ onNavigate }: { onNavigate?: () => void }) {
  const location = useLocation()
  const disclosures = useProjectDisclosures('forge:test-project-disclosures')
  return (
    <>
      <ProjectNavigation disclosures={disclosures} onNavigate={onNavigate} />
      <output>{location.pathname + location.search}</output>
    </>
  )
}
function mount(path: string, onNavigate?: () => void) {
  return render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter initialEntries={[path]}>
        <View onNavigate={onNavigate} />
      </MemoryRouter>
    </QueryClientProvider>,
  )
}
afterEach(() => {
  cleanup()
  localStorage.removeItem('forge:test-project-disclosures')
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

it('toggles a project in place and opens its section without changing the header selection', async () => {
  vi.mocked(api).mockResolvedValue({ items: projects, total: 2 })
  const onNavigate = vi.fn()
  const view = new URLSearchParams({
    view_spaces: registry + '/' + first + ',' + registry + '/' + second,
    view_projects: registry + '/' + first + ',' + registry + '/' + second,
  })
  const currentPath = `/workspaces/${registry}/${first}/pipelines?` + new URLSearchParams({
    ...Object.fromEntries(view), project: registry + '/' + first,
  })
  mount(currentPath, onNavigate)
  const pdlc = await screen.findByRole('button', { name: 'PDLC · PDLC' })
  const marketplace = screen.getByRole('button', { name: 'Marketplace · MARKET' })
  const pipelines = (group: HTMLElement) => within(document.getElementById(group.getAttribute('aria-controls')!)!)
    .getByRole('link', { name: 'Пайплайны' })
  expect(pipelines(pdlc)).toHaveAttribute('aria-current', 'page')
  fireEvent.click(marketplace)
  expect(marketplace).toHaveAttribute('aria-expanded', 'false')
  expect(marketplace).toHaveAttribute('type', 'button')
  expect(screen.getByRole('status')).toHaveTextContent(currentPath)
  expect(onNavigate).not.toHaveBeenCalled()
  fireEvent.click(marketplace)
  expect(marketplace).toHaveAttribute('aria-expanded', 'true')
  expect(api).toHaveBeenCalledWith(
    expect.stringMatching(/^\/view-projects\?/),
    expect.objectContaining({ signal: expect.any(AbortSignal) }),
  )
  const catalogUrl = new URL(String(vi.mocked(api).mock.calls[0]?.[0]), 'https://forge.test')
  expect(catalogUrl.searchParams.get('view_spaces')).toBe(view.get('view_spaces'))
  expect(catalogUrl.searchParams.get('view_projects')).toBe(view.get('view_projects'))

  fireEvent.click(pipelines(marketplace))
  const destination = new URL(screen.getByRole('status').textContent!, 'https://forge.test')
  expect(destination.pathname).toBe('/spaces/pipelines')
  expect(destination.searchParams.get('view_projects')).toBe(view.get('view_projects'))
  expect(destination.searchParams.get('view_spaces')).toBe(view.get('view_spaces'))
  expect(destination.searchParams.get('project')).toBe(registry + '/' + second)
  expect(pipelines(marketplace)).toHaveAttribute('aria-current', 'page')
  expect(pipelines(pdlc)).not.toHaveAttribute('aria-current')
  expect(onNavigate).toHaveBeenCalledOnce()
})

it('fetches the catalog for the single project chosen in the header', async () => {
  vi.mocked(api).mockResolvedValue({ items: [projects[0]], total: 1 })
  const ref = registry + '/' + first
  mount('/?' + new URLSearchParams({ view_projects: ref }))
  expect(await screen.findByRole('button', { name: 'PDLC · PDLC' })).toBeVisible()
  expect(screen.queryByRole('button', { name: 'Marketplace · MARKET' })).not.toBeInTheDocument()
  const catalogUrl = new URL(String(vi.mocked(api).mock.calls[0]?.[0]), 'https://forge.test')
  expect(catalogUrl.searchParams.get('view_projects')).toBe(ref)
})

it('can reach projects returned beyond the first page', async () => {
  vi.mocked(api).mockImplementation(async (path) => ({
    items: [projects[path.includes('offset=1&') ? 1 : 0]],
    total: 2,
  }))
  mount('/')
  await screen.findByRole('button', { name: 'PDLC · PDLC' })
  fireEvent.click(screen.getByRole('button', { name: 'Показать ещё проекты' }))
  expect(await screen.findByRole('button', { name: 'Marketplace · MARKET' })).toBeVisible()
})
