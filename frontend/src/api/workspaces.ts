import { useQuery } from '@tanstack/react-query'
import type { NamespaceLocation } from '@pdlc/ui/lib'
import type { components } from './schema'
import { api } from './client'

export type Workspace = components['schemas']['WorkspaceSpace']
export const workspaceLocation = (space: Workspace): NamespaceLocation => ({
  registry_instance_id: space.registry_instance_id,
  namespace_id: space.space_id,
})
export const workspaceKey = (ref: NamespaceLocation) =>
  `${ref.registry_instance_id}/${ref.namespace_id}`
export const workspacePath = (ref: NamespaceLocation, section = '') =>
  `/workspaces/${workspaceKey(ref)}${section ? '/' + section : ''}`

export const workspaceSections = [
  ['', 'Обзор'],
  ['repositories', 'Репозитории'],
  ['syncs', 'Синхронизации'],
  ['pipelines', 'Пайплайны'],
  ['deployments', 'Деплои'],
  ['development-workspaces', 'Рабочие окружения'],
] as const

export function readWorkspaceSection(value: string | undefined) {
  return workspaceSections.find(([section]) => section === (value ?? ''))?.[0]
}

export function projectSpacesPath(section = '') {
  return `/spaces/${section || 'overview'}`
}

export function useWorkspace(ref: NamespaceLocation | null, project: string | null = null) {
  return useQuery({
    queryKey: ['workspace', ref?.registry_instance_id, ref?.namespace_id, project],
    enabled: !!ref,
    queryFn: async ({ signal }) => {
      const key = workspaceKey(ref!)
      if (!project) return api<Workspace>(`/workspace-spaces/${key}`, { signal })
      const query = new URLSearchParams({
        view_spaces: key, view_projects: project, limit: '1', include_metrics: 'false',
      })
      const catalog = await api<components['schemas']['WorkspaceSpacePage']>(`/workspace-spaces?${query}`, { signal })
      const [space] = catalog.items
      if (catalog.total !== 1 || !space || workspaceKey(workspaceLocation(space)) !== key) {
        throw new Error('Пространство недоступно в контексте этого проекта.')
      }
      return space
    },
  })
}
