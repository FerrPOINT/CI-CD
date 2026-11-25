import { useProjectDisclosures as useDisclosures } from '@pdlc/ui/lib'
import { NavLink, useLocation } from 'react-router'
import {
  FolderGit2,
  GitFork,
  LayoutDashboard,
  Play,
  RefreshCw,
  Rocket,
  Monitor,
} from 'lucide-react'
import {
  SidebarList,
  ProjectNavigationGroup,
  SidebarItemLabel,
  SidebarItem,
  Notice,
  LoadingState,
} from "@pdlc/ui/ui";
import { readViewSelection, transportViewSelection, withNamespaceLocation } from '@pdlc/ui/lib'
import {
  workspaceKey,
  workspaceLocation,
  workspacePath,
  type Workspace,
} from '@/api/workspaces'
import { useWorkspaceNavigationPage } from '@/api/view-catalog'
import { useNamespaceRef } from './namespace-context'

export const disclosureKey = (project: Workspace) =>
  workspaceKey(workspaceLocation(project))
export function useProjectDisclosures() {
  return useDisclosures('forge:collapsed-spaces:v1')
}
export function WorkspaceNavigation({
  collapsed,
  toggle,
  onNavigate,
  compact = false,
}: ReturnType<typeof useProjectDisclosures> & {
  onNavigate?: () => void
  compact?: boolean
}) {
  const { ref, malformed } = useNamespaceRef()
  const location = useLocation()
  const view = readViewSelection(location.search)
  const catalog = useWorkspaceNavigationPage({ limit: 10, offset: 0, q: '' }, view.ok ? view.selection : null)
  const sections = [
    ['', 'Обзор', LayoutDashboard],
    ['repositories', 'Репозитории', GitFork],
    ['syncs', 'Синхронизации', RefreshCw],
    ['pipelines', 'Пайплайны', Play],
    ['deployments', 'Деплои', Rocket],
    ['development-workspaces', 'Рабочие окружения', Monitor],
  ] as const
  if (malformed || !view.ok || catalog.isError)
    return (
      <Notice role="alert" tone="warning" appearance="inline">
        Пространства недоступны
      </Notice>
    )
  if (catalog.isPending)
    return (
      <LoadingState message="Загружаем пространства…" />
    )
  const projects = catalog.data.items
  return (
    <SidebarList asChild separated className="mt-4">
      <nav aria-label="Пространства">
        {projects.map((project) => (
          <ProjectNavigationGroup
            key={disclosureKey(project)}
            name={project.name}
            projectKey={project.slug}
            compact={compact}
            open={!collapsed.includes(disclosureKey(project))}
            status={
              !project.group_id
                ? 'Git не подключён'
                : project.state === 'archiving' ? 'Архивируется' : undefined
            }
            active={!!ref && workspaceKey(ref) === disclosureKey(project)}
            onToggle={() => toggle(disclosureKey(project))}
          >
            {sections.map(([section, label, Icon]) => {
              const path = workspacePath(workspaceLocation(project), section)
              const to = transportViewSelection(withNamespaceLocation(path, workspaceLocation(project)), location.search)
              return (
                <SidebarItem
                  key={section}
                  asChild
                  compact={compact}
                  active={location.pathname === path}
                >
                  <NavLink to={to} end onClick={onNavigate} title={label} aria-label={label}>
                    <Icon aria-hidden />
                    <SidebarItemLabel>{label}</SidebarItemLabel>
                  </NavLink>
                </SidebarItem>
              )
            })}
          </ProjectNavigationGroup>
        ))}
        {catalog.data.total > projects.length && (
          <SidebarItem asChild compact={compact}>
            <NavLink to={transportViewSelection('/spaces', location.search)} onClick={onNavigate}>
              <FolderGit2 aria-hidden />
              <SidebarItemLabel>Все пространства</SidebarItemLabel>
            </NavLink>
          </SidebarItem>
        )}
        {!projects.length && (
          <span className="flex gap-2 p-3 text-sm text-text-muted">
            <FolderGit2 size={16} />
            Нет подключённых пространств
          </span>
        )}
      </nav>
    </SidebarList>
  )
}
