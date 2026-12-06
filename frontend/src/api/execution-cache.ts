import type { QueryClient } from '@tanstack/react-query'

export const pipelineListKey = ['pipelines'] as const
export const standListKey = ['workspace-stands'] as const

/** Legacy configuration actions and workspace views observe the same execution. */
export function invalidateExecutionViews(client: QueryClient) {
  void client.invalidateQueries({ queryKey: ['executions'] })
  void client.invalidateQueries({ queryKey: ['workspace-summary'] })
  void client.invalidateQueries({ queryKey: ['workspace-spaces'] })
  void client.invalidateQueries({ queryKey: ['workspace-catalog'] })
  void client.invalidateQueries({ queryKey: standListKey })
}
