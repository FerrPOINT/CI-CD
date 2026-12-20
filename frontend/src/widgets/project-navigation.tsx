import { Link, useLocation, useMatch } from 'react-router'
import { GitFork, LayoutDashboard, Network, Rocket } from 'lucide-react'
import { Button, LoadingState, Notice, ProjectNavigationGroup, SidebarItem, SidebarItemLabel, SidebarList } from '@pdlc/ui/ui'
import { readViewSelection, sortProjectNavigation, type useProjectDisclosures } from '@pdlc/ui/lib'
import { projectReference, useProjectNavigation } from '@/api/view-catalog'
import { projectSpacesPath, readWorkspaceSection, standRoute, workspaceSections } from '@/api/workspaces'
import { projectViewPath, readProjectView } from '@/shared/lib/project-view'

const sectionIcons = {
  '': LayoutDashboard,
  repositories: GitFork,
  architecture: Network,
  'ci-cd': Rocket,
}

export function ProjectNavigation({ disclosures, compact = false, onNavigate }: {
  disclosures: ReturnType<typeof useProjectDisclosures>
  compact?: boolean
  onNavigate?: () => void
}) {
  const { search } = useLocation()
  const space = useMatch('/workspaces/:registry/:namespace/*')
  const projectSpaces = useMatch('/spaces/:section')
  const repository = useMatch('/catalog/repositories/:id/*')
  const stand = useMatch(standRoute)
  const routeSection = stand ? 'ci-cd' : repository ? 'repositories' : space?.params['*'] ?? projectSpaces?.params.section
  const section = readWorkspaceSection(routeSection === 'overview' ? '' : routeSection)
  const context = readProjectView(search)
  const current = (space || projectSpaces || repository || stand) && context.ok ? context.project : null
  const view = readViewSelection(search)
  const catalog = useProjectNavigation(view.ok ? view.selection : null)
  if (!view.ok || (catalog.isError && !catalog.data)) {
    return <Notice role="alert" tone="warning" appearance="inline">Проекты недоступны</Notice>
  }
  if (catalog.isPending) return <LoadingState message="Загружаем проекты…" />

  const projects = sortProjectNavigation(
    catalog.data?.pages.flatMap(({ items }) => items) ?? [],
    ({ name }) => name,
    ({ project }) => projectReference(project),
  )
  return (
    <SidebarList asChild separated className="mt-4">
      <nav aria-label="Проекты">
        {projects.map(({ project, key, name }) => {
          const ref = projectReference(project)
          const active = current === ref
          return (
            <ProjectNavigationGroup
              key={ref}
              name={name}
              projectKey={key}
              compact={compact}
              active={active}
              open={!disclosures.collapsed.includes(ref)}
              onToggle={() => disclosures.toggle(ref)}
            >
              {workspaceSections.map(([target, label]) => {
                const currentSection = active && section === target
                const Icon = sectionIcons[target]
                return (
                  <SidebarItem key={target} asChild compact={compact} active={currentSection}>
                    <Link
                      to={projectViewPath(projectSpacesPath(target), search, ref)}
                      onClick={onNavigate}
                      aria-current={currentSection ? 'page' : undefined}
                      aria-label={label}
                      title={label}
                    >
                      <Icon aria-hidden />
                      <SidebarItemLabel>{label}</SidebarItemLabel>
                    </Link>
                  </SidebarItem>
                )
              })}
            </ProjectNavigationGroup>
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
