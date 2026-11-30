import { Link, useLocation, useMatch } from 'react-router'
import { Button, LoadingState, Notice, ProjectAvatar, SidebarItem, SidebarItemLabel, SidebarList } from '@pdlc/ui/ui'
import { readViewSelection, writeViewSelection } from '@pdlc/ui/lib'
import { projectReference, useProjectNavigation } from '@/api/view-catalog'
import { projectSpacesPath, readWorkspaceSection } from '@/api/workspaces'

export function ProjectNavigation({ compact = false, onNavigate }: {
  compact?: boolean
  onNavigate?: () => void
}) {
  const { search } = useLocation()
  const space = useMatch('/workspaces/:registry/:namespace/*')
  const projectSpaces = useMatch('/spaces/:section')
  const section = readWorkspaceSection(space?.params['*'] ?? projectSpaces?.params.section)
  const view = readViewSelection(search)
  const catalog = useProjectNavigation(view.ok ? { ...view.selection, projects: null } : null)
  if (!view.ok || (catalog.isError && !catalog.data)) {
    return <Notice role="alert" tone="warning" appearance="inline">Проекты недоступны</Notice>
  }
  if (catalog.isPending) return <LoadingState message="Загружаем проекты…" />

  const selected = view.selection.projects
  const projects = catalog.data?.pages.flatMap(({ items }) => items) ?? []
  return (
    <SidebarList asChild separated className="mt-4">
      <nav aria-label="Проекты">
        {projects.map(({ project, key, name }) => {
          const ref = projectReference(project)
          const active = selected?.length === 1 && selected[0] === ref
          const label = name === key ? name : `${name} · ${key}`
          const query = writeViewSelection('', { ...view.selection, projects: [ref] })
          return (
            <SidebarItem asChild key={ref} compact={compact} active={active}>
              <Link
                to={`${projectSpacesPath(section)}?${query}`}
                onClick={onNavigate}
                aria-label={label}
                aria-current={active ? 'true' : false}
                title={label}
              >
                <ProjectAvatar projectKey={key} size="xs" />
                <SidebarItemLabel>{name}</SidebarItemLabel>
              </Link>
            </SidebarItem>
          )
        })}
        {projects.length === 0 && <p className="p-3 text-sm text-text-muted">Нет доступных проектов</p>}
        {catalog.hasNextPage && (
          <Button variant="ghost" size="sm" aria-label="Показать ещё проекты" disabled={catalog.isFetchingNextPage}
            onClick={() => void catalog.fetchNextPage()}>
            {compact ? '+' : 'Показать ещё'}
          </Button>
        )}
      </nav>
    </SidebarList>
  )
}
