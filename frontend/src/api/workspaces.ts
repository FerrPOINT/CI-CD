import { useQuery } from '@tanstack/react-query'
import { generatePath } from 'react-router'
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
  ['architecture', 'Архитектура'],
  ['ci-cd', 'CI/CD'],
] as const

export const deliveryTabs = [
  ['pipelines', 'Пайплайны'],
  ['deployments', 'Деплои'],
  ['stands', 'Стенды'],
  ['development-workspaces', 'Рабочие окружения'],
] as const

export function workspaceDeliveryPath(ref: NamespaceLocation, tab: typeof deliveryTabs[number][0], filters?: Record<string, string>) {
  const query = new URLSearchParams(filters)
  query.set('tab', tab)
  return workspacePath(ref, `ci-cd?${query}`)
}

export const standRoute = '/delivery-configs/:projectId/environments/:environmentId'
export const standPath = (configurationId: string, environmentId: string) =>
  generatePath(standRoute, { projectId: configurationId, environmentId })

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
    retry: project ? false : undefined,
    queryFn: ({ signal }) => {
      const path = `/workspace-spaces/${workspaceKey(ref!)}`
      const query = project ? '?' + new URLSearchParams({ project }) : ''
      return api<Workspace>(path + query, { signal })
    },
  })
}
