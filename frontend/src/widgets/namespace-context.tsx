import { useLocation, useMatch, useNavigate } from 'react-router'
import { NamespacePicker } from '@pdlc/ui/ui'
import {
  projectNavigationScope,
  parseNamespaceLocation,
  withNamespaceLocation,
} from '@pdlc/ui/lib'
import {
  useWorkspaceCatalog,
  workspaceKey,
  workspaceLocation,
  workspacePath,
} from '@/api/workspaces'
export function useNamespaceRef() {
  const location = useLocation()
  const match = useMatch('/workspaces/:registry/:namespace/*')
  const pathRef = match
    ? parseNamespaceLocation(
        `?registry_instance_id=${match.params.registry}&namespace_id=${match.params.namespace}`,
      )
    : null
  const scope = projectNavigationScope(location.search, pathRef)
  return { ...scope, malformed: scope.malformed || Boolean(match && !pathRef) }
}
export function NamespaceShellContext() {
  const navigate = useNavigate()
  const { ref, all } = useNamespaceRef()
  const catalog = useWorkspaceCatalog()
  return (
    <NamespacePicker
      projectIcons
      value={all ? '' : ref ? workspaceKey(ref) : 'invalid'}
      loading={catalog.isPending}
      unavailable={catalog.isError}
      options={(catalog.data ?? []).map((item) => ({
        value: workspaceKey(workspaceLocation(item)),
        label: `${item.name} · ${item.slug}`,
        projectKey: item.slug,
      }))}
      onChange={(next) => {
        const [registry_instance_id = '', namespace_id = ''] = next.split('/')
        navigate(
          next
            ? withNamespaceLocation(
                workspacePath({ registry_instance_id, namespace_id }),
                {
                  registry_instance_id,
                  namespace_id,
                },
              )
            : '/spaces?project_scope=all',
        )
      }}
    />
  )
}
