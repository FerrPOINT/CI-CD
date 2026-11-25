import { useLocation, useMatch } from 'react-router'
import { parseNamespaceLocation, resolveNamespaceLocation } from '@pdlc/ui/lib'

export function useNamespaceRef() {
  const location = useLocation()
  const match = useMatch('/workspaces/:registry/:namespace/*')
  const pathRef = match
    ? parseNamespaceLocation(
        `?registry_instance_id=${match.params.registry}&namespace_id=${match.params.namespace}`,
      )
    : null
  const scope = resolveNamespaceLocation(location.search, pathRef)
  return { ...scope, malformed: scope.malformed || Boolean(match && !pathRef) }
}
