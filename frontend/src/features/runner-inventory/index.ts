import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { api } from '@/api/client'
import { readPlatformResults, usePlatformResults, type ResourceListOptions } from '@/api/platform-results'
import type { components } from '@/api/schema'
import type { Runner } from '@/api/types'

const runnersKey = ['runners'] as const
const runnersPath = '/runners'

export function useRunnerSummary() {
  return useQuery({
    queryKey: runnersKey,
    queryFn: ({ signal }) => readPlatformResults<Runner>(runnersPath, signal),
  })
}

export function useRunners(options: ResourceListOptions) {
  return usePlatformResults<Runner>(runnersKey, runnersPath, options, 88, true, 30_000)
}

export function useRegisterRunner() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: components['schemas']['RegisterRunner']) =>
      api<Runner>(runnersPath, { method: 'POST', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: runnersKey }),
  })
}

export function useDeleteRunner() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => api<{ deleted: string }>(`${runnersPath}/${id}`, { method: 'DELETE' }),
    onSuccess: () => qc.invalidateQueries({ queryKey: runnersKey }),
  })
}
