import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { MemoryRouter, useLocation } from 'react-router'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { api } from '@/api/client'
import { WorkspaceNavigation, useProjectDisclosures } from './workspace-navigation'
import { WorkspaceLinks } from './workspace-links'
vi.mock('@/api/client', () => ({ api: vi.fn() }))
vi.mock('@/shared/auth/application-policy', async (original) => ({
  ...(await original<typeof import('@/shared/auth/application-policy')>()),
  useForgePermissions: () => ({ permits: () => true }),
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
const projects = [first, second].map((id, index) => ({
  registry_instance_id: registry,
  space_id: id,
  name: 'Same name',
  slug: index ? 'TWO' : 'ONE',
}))
function View() {
  const disclosures = useProjectDisclosures()
  const location = useLocation()
  return (
    <>
      <WorkspaceNavigation {...disclosures} />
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
beforeEach(() => {
  localStorage.clear()
  vi.mocked(api).mockResolvedValue({ items: projects, total: 2 })
})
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
      <WorkspaceLinks space={projects[1]} />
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

describe('view selection and persisted disclosures', () => {
  it('keeps every section after navigating inside a space with a multi-space selection', async () => {
    mount('/spaces?' + new URLSearchParams({ view_spaces: registry + '/' + first + ',' + registry + '/' + second }))
    await screen.findByRole('button', { name: 'Same name · ONE' })
    expect(api).toHaveBeenCalledWith(
      expect.stringMatching(/^\/workspace-spaces\?.*\binclude_metrics=false\b/),
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    )
    fireEvent.click(screen.getAllByRole('link', { name: 'Пайплайны' })[0])
    expect(screen.getByRole('button', { name: 'Same name · TWO' })).toBeInTheDocument()
    expect(screen.getByRole('status')).toHaveTextContent('view_spaces=')
    expect(screen.getByRole('status')).toHaveTextContent(first)
  })
  it('persists folds by ResourceRef after refresh while selection filters sections', async () => {
    const view = mount('/spaces?view_projects=none')
    const toggle = await screen.findByRole('button', { name: 'Same name · TWO' })
    fireEvent.click(toggle)
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    await waitFor(() =>
      expect(localStorage.getItem('forge:collapsed-spaces:v1')).toContain(second),
    )
    view.unmount()
    vi.mocked(api).mockImplementation(async (path) => {
      const selected = new URL(path, 'https://forge.test').searchParams.get('view_spaces')
      expect(selected).toBe(registry + '/' + second)
      return { items: [projects[1]], total: 1 }
    })
    mount(
      `/workspaces/${registry}/${second}?registry_instance_id=${registry}&namespace_id=${second}&view_spaces=${registry}/${second}`,
    )
    expect(await screen.findByRole('button', { name: 'Same name · TWO' })).toHaveAttribute(
      'aria-expanded',
      'false',
    )
    expect(screen.queryByRole('button', { name: 'Same name · ONE' })).toBeNull()
  })
  it.each([0, 1])(
    "excludes archived identity %s while retaining the active neighbor",
    async (archived) => {
      const entries = projects.map((project, index) => ({
        ...project,
        state: index === archived ? "archived" : "active",
      }));
      vi.mocked(api).mockResolvedValue({
        items: entries.filter((space) => space.state === 'active'),
        total: 1,
      });
      mount("/spaces?view_projects=none");
      const activeKey = archived ? "ONE" : "TWO",
        archivedKey = archived ? "TWO" : "ONE";
      await screen.findByRole("button", { name: `Same name · ${activeKey}` });
      expect(
        screen.queryByRole("button", { name: `Same name · ${archivedKey}` }),
      ).toBeNull();
    },
  );

})
