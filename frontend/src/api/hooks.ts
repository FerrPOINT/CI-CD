import type { components } from './schema'
import { transportViewSelection } from '@pdlc/ui/lib'
import { useMutation, useQuery, useQueryClient, type QueryKey } from '@tanstack/react-query'
import { useEffect, useState } from 'react'
import { useOffsetResults } from '@/shared/lib/offset-results'
import { sessionRevision } from './auth'
import { api, apiRetry, authenticatedFetch } from './client'
import { invalidateExecutionViews, pipelineListKey, standListKey } from './execution-cache'
import { usePlatformResults, type ResourceListOptions } from './platform-results'
import type {
  BlobContent,

  ApiToken,
  Artifact,
  Comparison,
  CreateApiTokenInput,
  CreatedApiToken,
  Deployment,
  DeploymentApproval,
  Environment,
  Job,
  NotificationConfig,
  NotificationInput,
  NotificationEvent,
  OutboxDelivery,
  OutboxDeliveryDetail,
  PipelineDetail,
  Project,
  RequeuedOutboxDelivery,
  Repository,
  ResourcePage,
  Schedule,
  SecretMetadata,
  Status,
  User,
  UserInput,
  Webhook,
} from './types'

const KEYS = {
  projects: ['projects'] as const,
  pipeline: (id: string) => ['pipeline', id] as const,
  repositories: ['repositories'] as const,
  refs: (repo: string, limit: number | undefined, offset: number | undefined, search: string, kind: string) =>
    ['repository-refs', repo, limit, offset, search, kind] as const,
  comparison: (repo: string, from: string, to: string) => ['repository-comparison', repo, from, to] as const,
  repositoryBlob: (repo: string, gitRef: string, path: string) => ['repository-blob', repo, gitRef, path] as const,
  repositoryTags: (repo: string, limit: number | undefined, offset: number | undefined, search: string) =>
    ['repository-tags', repo, limit, offset, search] as const,
}

export function useProjects() {
  return useQuery({ queryKey: KEYS.projects, queryFn: () => api<Project[]>('/projects') })
}

export function useCreateProject() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: { name: string; repository_url: string; default_branch: string }) =>
      api<Project>('/projects', { method: 'POST', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: KEYS.projects }),
  })
}

export function useUpdateProject() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: ({ id, ...input }: { id: string; name?: string; repository_url?: string; default_branch?: string }) =>
      api<Project>(`/projects/${id}`, { method: 'PATCH', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: KEYS.projects }),
  })
}

export function useDeleteProject() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => api<{ deleted: string }>(`/projects/${id}`, { method: 'DELETE' }),
    onSuccess: () => qc.invalidateQueries({ queryKey: KEYS.projects }),
  })
}

export function listPipelines(projectId: string, limit: number, offset: number, view: string, signal: AbortSignal) {
  const path = "/projects/" + encodeURIComponent(projectId) + "/pipelines?" + new URLSearchParams({
    limit: String(limit), offset: String(offset),
  });
  return api<components["schemas"]["PipelinePage"]>(transportViewSelection(path, view), { signal });
}

export function useCancelPipeline() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (pipelineId: string) =>
      api<{ canceled: string }>(`/pipelines/${pipelineId}/cancel`, { method: 'POST' }),
    onSuccess: (_result, pipelineId) => {
      invalidateExecutionViews(qc)
      qc.invalidateQueries({ queryKey: pipelineListKey })
      qc.invalidateQueries({ queryKey: KEYS.pipeline(pipelineId) })
    },
  })
}

export function useRetryPipeline() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (pipelineId: string) =>
      api<{ retried: string }>(`/pipelines/${pipelineId}/retry`, { method: 'POST' }),
    onSuccess: (_result, pipelineId) => {
      invalidateExecutionViews(qc)
      qc.invalidateQueries({ queryKey: pipelineListKey })
      qc.invalidateQueries({ queryKey: KEYS.pipeline(pipelineId) })
    },
  })
}

export function usePipeline(id: string | undefined) {
  return useQuery({
    queryKey: KEYS.pipeline(id ?? ''),
    queryFn: () => api<PipelineDetail>(`/pipelines/${id}`),
    enabled: !!id,
    refetchInterval: (query) =>
      query.state.data?.pipeline.status === 'queued' || query.state.data?.pipeline.status === 'running'
        ? 3000
        : false,
  })
}

export function useUpdateJobStatus() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: ({ jobId, status }: { jobId: string; status: Status }) =>
      api<Job>(`/jobs/${jobId}/status`, { method: 'POST', body: JSON.stringify({ status }) }),
    onSuccess: () => qc.invalidateQueries(),
  })
}

export function useRepositories() {
  return useQuery({ queryKey: KEYS.repositories, queryFn: () => api<Repository[]>('/repositories') })
}

export function useCreateRepository() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: { name: string }) =>
      api<Repository>('/repositories', { method: 'POST', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: KEYS.repositories }),
  })
}

export function useDeleteRepository() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (name: string) => api<{ deleted: string }>(`/repositories/${name}`, { method: 'DELETE' }),
    onSuccess: () => qc.invalidateQueries({ queryKey: KEYS.repositories }),
  })
}

function repositoryPath(repo: string): string {
  return encodeURIComponent(repo)
}

export function listRepositoryRefs(repo: string, options: { limit?: number; offset?: number; search?: string; kind?: 'branch' | 'tag' | 'other' }, signal?: AbortSignal) {
  const search = options.search?.trim() ?? ''
  const kind = options.kind ?? ''
  const params = new URLSearchParams({
    ...(options.limit != null ? { limit: String(options.limit) } : {}),
    ...(options.offset != null ? { offset: String(options.offset) } : {}),
    ...(search ? { search } : {}),
    ...(kind ? { kind } : {}),
  }).toString()
  return api<components['schemas']['GitPage_RefInfo']>(`/repos/${repositoryPath(repo)}/refs${params ? `?${params}` : '' }`, { signal })
}

export function useRepositoryRefs(repo: string | undefined, options: { limit?: number; offset?: number; search?: string; kind?: 'branch' | 'tag' | 'other' } = {}) {
  return useQuery({
    queryKey: KEYS.refs(repo ?? '', options.limit, options.offset, options.search?.trim() ?? '', options.kind ?? ''),
    queryFn: ({ signal }) => listRepositoryRefs(repo!, options, signal),
    enabled: Boolean(repo),
    retry: apiRetry,
  })
}

export function listRepositoryCommits(repo: string, branch: string, limit: number, offset: number, signal: AbortSignal) {
  const params = new URLSearchParams({ branch, limit: String(limit), offset: String(offset) })
  return api<components['schemas']['GitPage_CommitInfo']>(`/repos/${repositoryPath(repo)}/commits?${params}`, { signal })
}

export function useRepositoryRevision(repo: string | undefined, revision: string) {
  return useQuery({
    queryKey: ['repository-revision', repo, revision, sessionRevision()],
    queryFn: ({ signal }) => api<components['schemas']['RevisionInfo']>(
      `/repos/${repositoryPath(repo!)}/revision?${new URLSearchParams({ ref: revision })}`, { signal },
    ),
    enabled: Boolean(repo && revision),
    retry: apiRetry,
  })
}

export function useRepositoryCommit(repo: string | undefined, sha: string | null) {
  return useQuery({
    queryKey: ['repository-commit', repo, sha, sessionRevision()],
    queryFn: ({ signal }) => api<components['schemas']['CommitDetail']>(
      `/repos/${repositoryPath(repo!)}/commits/${encodeURIComponent(sha!)}`, { signal },
    ),
    enabled: Boolean(repo && sha),
    retry: apiRetry,
  })
}

export function listComparisonCommits(repo: string, base: string, head: string, limit: number, offset: number, signal: AbortSignal) {
  const params = new URLSearchParams({ base, head, limit: String(limit), offset: String(offset) })
  return api<components['schemas']['GitPage_CommitInfo']>(
    `/repos/${repositoryPath(repo)}/compare/commits?${params}`, { signal },
  )
}

export function useRepositoryComparison(repo: string | undefined, from: string, to: string) {
  return useQuery({
    queryKey: [...KEYS.comparison(repo ?? '', from, to), sessionRevision()],
    queryFn: ({ signal }) => {
      const params = new URLSearchParams({ from, to })
      return api<Comparison>(`/repos/${repositoryPath(repo ?? '')}/compare?${params}`, { signal })
    },
    enabled: Boolean(repo && from && to),
    retry: apiRetry,
  })
}

export async function readComparisonFiles(
  repo: string, comparison: Comparison, limit: number, offset: number, signal: AbortSignal,
) {
  const params = new URLSearchParams({
    base: comparison.merge_base, head: comparison.head, limit: String(limit), offset: String(offset),
  })
  const page = await api<components['schemas']['GitPage_DiffFile']>(
    `/repos/${repositoryPath(repo)}/compare/files?${params}`, { signal },
  )
  return { ...page, items: page.items.map((file) => ({ ...file, id: file.path })) }
}

export function listRepositoryTree(
  repo: string,
  gitRef: string,
  path: string,
  { limit, offset, search }: { limit: number; offset: number; search: string },
  signal: AbortSignal,
) {
  const params = new URLSearchParams({ ref: gitRef, limit: String(limit), offset: String(offset) })
  if (path) params.set('path', path)
  if (search.trim()) params.set('search', search.trim())
  return api<components['schemas']['GitPage_TreeEntry']>(`/repos/${repositoryPath(repo)}/tree?${params}`, { signal })
}

export function readRepositoryBlob(repo: string, gitRef: string | undefined, path: string, signal?: AbortSignal) {
  return api<BlobContent>(`/repos/${repositoryPath(repo)}/blob?${new URLSearchParams({
    ...(gitRef ? { ref: gitRef } : {}),
    path,
  })}`, { signal })
}

export function useRepositoryBlob(repo: string | undefined, gitRef: string | undefined, path: string) {
  return useQuery({
    queryKey: KEYS.repositoryBlob(repo ?? '', gitRef ?? '', path),
    queryFn: ({ signal }) => readRepositoryBlob(repo ?? '', gitRef, path, signal),
    enabled: !!repo && !!path,
  })
}

export function listRepositoryTags(repo: string, options: { limit?: number; offset?: number; search?: string }, signal?: AbortSignal) {
  const search = options.search?.trim() ?? ''
  const params = new URLSearchParams({
    ...(options.limit != null ? { limit: String(options.limit) } : {}),
    ...(options.offset != null ? { offset: String(options.offset) } : {}),
    ...(search ? { search } : {}),
  }).toString()
  return api<components['schemas']['GitPage_TagInfo']>(`/repos/${repositoryPath(repo)}/tags${params ? `?${params}` : '' }`, { signal })
}

export function useRepositoryTags(repo: string | undefined, options: { limit?: number; offset?: number; search?: string } = {}) {
  return useQuery({
    queryKey: KEYS.repositoryTags(repo ?? '', options.limit, options.offset, options.search?.trim() ?? ''),
    queryFn: ({ signal }) => listRepositoryTags(repo!, options, signal),
    enabled: Boolean(repo),
    retry: apiRetry,
  })
}

export function readTestReportPage(jobId: string, limit: number, offset: number, signal: AbortSignal) {
  return api<components['schemas']['TestReportPage']>(
    `/jobs/${jobId}/test-report?limit=${limit}&offset=${offset}`, { signal },
  )
}

// --- Platform hooks ---

const PLATFORM_KEYS = {
  secrets: (projectId: string) => ['secrets', projectId] as const,
  artifacts: (jobId: string) => ['artifacts', jobId] as const,
  environments: (projectId: string) => ['environments', projectId] as const,
  deployments: (environmentId: string) => ['deployments', environmentId] as const,
  deploymentApprovals: (deploymentId: string) => ['deployment-approvals', deploymentId] as const,
  schedules: (projectId: string) => ['schedules', projectId] as const,
  webhooks: (projectId: string) => ['webhooks', projectId] as const,
  outboxDelivery: (projectId: string) => ['outbox-delivery', projectId] as const,
  notifications: (projectId: string) => ['notifications', projectId] as const,
  notificationEvents: (projectId: string) => ['notification-events', projectId] as const,
  users: ['users'] as const,
  tokens: ['api-tokens'] as const,
}

function browserNotificationStreamEnabled(): boolean {
  return typeof window !== 'undefined' && !window.navigator.userAgent.toLowerCase().includes('jsdom')
}

export function useSecrets(projectId: string | undefined, options: ResourceListOptions) {
  return usePlatformResults<SecretMetadata>(PLATFORM_KEYS.secrets(projectId ?? ''), `/projects/${projectId}/secrets`, options, 84, Boolean(projectId));
}

export function useSecretKey(projectId: string | undefined, key: string, enabled: boolean) {
  return useQuery({
    queryKey: [...PLATFORM_KEYS.secrets(projectId ?? ''), 'key', key, sessionRevision()],
    queryFn: async ({ signal }) => {
      const params = new URLSearchParams({ exact_key: key, limit: '1' });
      const page = await api<ResourcePage<SecretMetadata>>(`/projects/${projectId}/secrets?${params}`, { signal });
      return page.total > 0;
    },
    enabled: Boolean(projectId && key && enabled),
    retry: false,
  });
}

export function useUpsertSecret(projectId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: { key: string; value: string }) =>
      api<SecretMetadata>(`/projects/${projectId}/secrets`, { method: 'POST', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: PLATFORM_KEYS.secrets(projectId ?? '') }),
  })
}

export function useDeleteSecret() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => api<{ deleted: string }>(`/secrets/${id}`, { method: 'DELETE' }),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['secrets'] }),
  })
}

export function useArtifacts(jobId: string | undefined, options: ResourceListOptions) {
  return usePlatformResults<Artifact>(PLATFORM_KEYS.artifacts(jobId ?? ''), `/jobs/${jobId}/artifacts`, options, 128, Boolean(jobId));
}

export function useEnvironments(
  projectId: string | undefined,
  options: ResourceListOptions,
) {
  return usePlatformResults<Environment>(
    PLATFORM_KEYS.environments(projectId ?? ''), `/projects/${projectId}/environments`,
    { ...options, parameters: { exclude_workspace_targets: "true" } }, 90, Boolean(projectId),
  );
}

export function useSelectedEnvironment(projectId: string | undefined, id: string | null, enabled: boolean) {
  return useQuery({
    queryKey: [...PLATFORM_KEYS.environments(projectId ?? ''), 'selected', id, sessionRevision()],
    queryFn: async ({ signal }) => {
      const params = new URLSearchParams({ id: id!, limit: '1' });
      const { items } = await api<ResourcePage<Environment>>(`/projects/${projectId}/environments?${params}`, { signal });
      return items[0] ?? null;
    },
    enabled: Boolean(projectId && id && enabled),
  });
}

export function useCreateEnvironment(projectId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: { name: string; url?: string; protected?: boolean; required_approvals?: number }) =>
      api<Environment>(`/projects/${projectId}/environments`, { method: 'POST', body: JSON.stringify(input) }),
    onSuccess: () => Promise.all([
      qc.invalidateQueries({ queryKey: PLATFORM_KEYS.environments(projectId ?? '') }),
      qc.invalidateQueries({ queryKey: standListKey }),
    ]),
  })
}

export function useUpdateEnvironment(id: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: components['schemas']['UpdateEnvironment']) =>
      api<Environment>(`/environments/${id}`, { method: 'PATCH', body: JSON.stringify(input) }),
    onSuccess: (stand) => Promise.all([
      qc.invalidateQueries({ queryKey: PLATFORM_KEYS.environments(stand.project_id) }),
      qc.invalidateQueries({ queryKey: standListKey }),
    ]),
  })
}

export function useDeleteEnvironment() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => api<{ deleted: string }>(`/environments/${id}`, { method: 'DELETE' }),
    onSuccess: () => Promise.all([
      qc.invalidateQueries({ queryKey: ['environments'] }),
      qc.invalidateQueries({ queryKey: standListKey }),
    ]),
  })
}

export function useDeployments(environmentId: string, options: ResourceListOptions) {
  return usePlatformResults<Deployment>(
    PLATFORM_KEYS.deployments(environmentId), `/environments/${environmentId}/deployments`,
    options, 92,
  );
}

export function useSelectedDeployment(environmentId: string, id: string | null, enabled: boolean) {
  return useQuery({
    queryKey: [...PLATFORM_KEYS.deployments(environmentId), 'selected', id, sessionRevision()],
    queryFn: async ({ signal }) => {
      const selected = await api<Deployment>(`/deployments/${id}`, { signal });
      return selected.environment_id === environmentId ? selected : null;
    },
    enabled: Boolean(id && enabled),
  });
}

export function useConfirmedDeployment(environmentId: string) {
  return useQuery({
    queryKey: [...PLATFORM_KEYS.deployments(environmentId), 'confirmed', sessionRevision()],
    queryFn: async ({ signal }) => {
      const { items } = await api<ResourcePage<Deployment>>(`/environments/${environmentId}/deployments?limit=1&confirmed=true`, { signal });
      return items[0] ?? null;
    },
  });
}

export function useCreateDeployment(environmentId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: { git_ref: string; source_pipeline_id?: string; status?: 'pending' | 'running' | 'success' | 'failed' }) =>
      api<Deployment>(`/environments/${environmentId}/deployments`, { method: 'POST', body: JSON.stringify(input) }),
    onSuccess: () => { invalidateExecutionViews(qc); void qc.invalidateQueries({ queryKey: PLATFORM_KEYS.deployments(environmentId ?? '') }) },
  })
}

export function useDeploymentApprovals(deploymentId: string | undefined) {
  return useQuery({
    queryKey: PLATFORM_KEYS.deploymentApprovals(deploymentId ?? ''),
    queryFn: () => api<DeploymentApproval[]>(`/deployments/${deploymentId}/approvals`),
    enabled: Boolean(deploymentId),
  })
}

export function useRecordDeploymentApproval(environmentId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: { deploymentId: string; decision: 'approved' | 'rejected'; actor?: string; comment?: string }) =>
      api<Deployment>(`/deployments/${input.deploymentId}/approvals`, {
        method: 'POST',
        body: JSON.stringify({ decision: input.decision, actor: input.actor, comment: input.comment }),
      }),
    onSuccess: (deployment) => {
      qc.invalidateQueries({ queryKey: PLATFORM_KEYS.deployments(environmentId ?? deployment.environment_id) })
      qc.invalidateQueries({ queryKey: PLATFORM_KEYS.deploymentApprovals(deployment.id) })
      invalidateExecutionViews(qc)
    },
  })
}

export function useRollbackDeployment(environmentId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: { deploymentId: string; git_ref?: string }) =>
      api<Deployment>(`/deployments/${input.deploymentId}/rollback`, {
        method: 'POST',
        body: JSON.stringify({ git_ref: input.git_ref }),
      }),
    onSuccess: (deployment) => {
      qc.invalidateQueries({ queryKey: PLATFORM_KEYS.deployments(environmentId ?? deployment.environment_id) })
      invalidateExecutionViews(qc)
    },
  })
}

export function useSchedules(projectId: string | undefined, options: ResourceListOptions) {
  return usePlatformResults<Schedule>(PLATFORM_KEYS.schedules(projectId ?? ''), `/projects/${projectId}/schedules`, options, 110, Boolean(projectId));
}

export function useCreateSchedule(projectId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: { cron: string; git_ref: string; enabled?: boolean }) =>
      api<Schedule>(`/projects/${projectId}/schedules`, { method: 'POST', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: PLATFORM_KEYS.schedules(projectId ?? '') }),
  })
}

export function useUpdateSchedule() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: ({ id, ...input }: { id: string; cron: string; git_ref: string; enabled?: boolean }) =>
      api<Schedule>(`/schedules/${id}`, { method: 'PATCH', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['schedules'] }),
  })
}

export function useDeleteSchedule() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => api<{ deleted: string }>(`/schedules/${id}`, { method: 'DELETE' }),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['schedules'] }),
  })
}

export function listWebhooks(projectId: string, limit: number, offset: number, signal: AbortSignal) {
  const search = new URLSearchParams({ limit: String(limit), offset: String(offset) })
  return api<ResourcePage<Webhook>>(
    `/projects/${encodeURIComponent(projectId)}/webhooks?${search}`, { signal },
  )
}

export function useCreateWebhook(projectId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: { url: string; events?: string[]; enabled?: boolean }) =>
      api<Webhook>(`/projects/${projectId}/webhooks`, { method: 'POST', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: PLATFORM_KEYS.webhooks(projectId ?? '') }),
  })
}

export function useDeleteWebhook() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => api<{ deleted: string }>(`/webhooks/${id}`, { method: 'DELETE' }),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['webhooks'] }),
  })
}

export function listOutboxDeliveries(projectId: string, filters: { status?: string; channel?: string; limit: number; offset: number }, signal: AbortSignal) {
  const params = new URLSearchParams({ limit: String(filters.limit), offset: String(filters.offset) })
  if (filters.status) params.set('status', filters.status)
  if (filters.channel) params.set('channel', filters.channel)
  return api<ResourcePage<OutboxDelivery>>(`/projects/${encodeURIComponent(projectId)}/outbox-deliveries?${params}`, { signal })
}

export function useOutboxDelivery(projectId: string | undefined, deliveryId: string | null) {
  return useQuery({
    queryKey: [...PLATFORM_KEYS.outboxDelivery(projectId ?? ''), deliveryId, sessionRevision()],
    queryFn: ({ signal }) => api<OutboxDeliveryDetail>(`/outbox-deliveries/${deliveryId}`, { signal }),
    enabled: Boolean(projectId && deliveryId),
  })
}

export function useRequeueOutboxDelivery(projectId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => api<RequeuedOutboxDelivery>(`/outbox-deliveries/${id}/requeue`, { method: 'POST' }),
    onSuccess: (_result, id) => {
      void qc.invalidateQueries({ queryKey: ['outbox-deliveries', projectId] })
      void qc.invalidateQueries({ queryKey: [...PLATFORM_KEYS.outboxDelivery(projectId ?? ''), id] })
    },
  })
}

export function useNotifications(projectId: string | undefined) {
  return useQuery({
    queryKey: PLATFORM_KEYS.notifications(projectId ?? ''),
    queryFn: () => api<NotificationConfig[]>(`/projects/${projectId}/notifications`),
    enabled: Boolean(projectId),
  })
}

export function useNotificationEvents(
  projectId: string | undefined, anchor: number, onOffsetChange: (offset: number, replace?: boolean) => void,
) {
  const { requestReady, forbidden } = useProjectDeliveryChanges(projectId)
  const results = useOffsetResults({
    key: PLATFORM_KEYS.notificationEvents(projectId ?? ''),
    anchor,
    rowHeight: 78,
    rowLimit: 200,
    load: (limit, offset, signal) => {
      const params = new URLSearchParams({ limit: String(limit), offset: String(offset) })
      return api<ResourcePage<NotificationEvent>>(`/projects/${encodeURIComponent(projectId!)}/notification-events?${params}`, { signal })
    },
    enabled: Boolean(projectId),
    requestReady,
    retainOnRefreshFailure: true,
    onOffsetChange,
  })
  return { ...results, forbidden }
}

export function useProjectDeliveryChanges(projectId: string | undefined) {
  const qc = useQueryClient()
  const streamEnabled = browserNotificationStreamEnabled()
  const [access, setAccess] = useState<{
    projectId: string
    status: 'ready' | 'forbidden'
  }>()
  useEffect(() => {
    if (!projectId || !streamEnabled) return
    const streamProjectId = projectId
    const controller = new AbortController()
    let stopped = false
    let retryTimer: number | undefined
    let reading = false
    let refreshRunning = false
    let refreshPending = false
    const deliveryKeys: QueryKey[] = [
      PLATFORM_KEYS.notificationEvents(streamProjectId),
      ['outbox-deliveries', streamProjectId],
      PLATFORM_KEYS.outboxDelivery(streamProjectId),
    ]
    function allowInitialRead() {
      if (reading) return false
      reading = true
      setAccess({ projectId: streamProjectId, status: 'ready' })
      return true
    }
    // Keep history usable when a proxy or the stream is unavailable.
    const initialReadTimer = window.setTimeout(allowInitialRead, 2000)
    async function refresh() {
      refreshPending = true
      if (refreshRunning) return
      refreshRunning = true
      try {
        // A later signal may describe a change made after the active snapshot started.
        while (refreshPending && !stopped) {
          const reads = deliveryKeys.flatMap(queryKey =>
            qc.getQueryCache().findAll({ queryKey, type: 'active', fetchStatus: 'fetching' })
              .map(query => query.promise),
          )
          await Promise.allSettled(reads)
          if (stopped) break
          refreshPending = false
          await Promise.all(deliveryKeys.map(queryKey => qc.invalidateQueries({ queryKey }, { cancelRefetch: false })))
        }
      } finally {
        refreshRunning = false
      }
    }

    async function connect() {
      while (!stopped) {
        try {
          const response = await authenticatedFetch(`/projects/${streamProjectId}/notifications/stream`, {
            headers: { Accept: 'text/event-stream' },
            signal: controller.signal,
          })
          if (stopped) {
            await response.body?.cancel()
            return
          }
          window.clearTimeout(initialReadTimer)
          if (response.status === 403) {
            stopped = true
            for (const queryKey of deliveryKeys) qc.removeQueries({ queryKey })
            setAccess({ projectId: streamProjectId, status: 'forbidden' })
            return
          }
          if (response.status === 401) {
            stopped = true
            allowInitialRead()
            return
          }
          if (!response.ok || !response.body) throw new Error('notification stream unavailable')
          // Start the first snapshot after subscribing. Reconnects reconcile missed changes.
          if (!allowInitialRead()) void refresh()
          const reader = response.body.getReader()
          const decoder = new TextDecoder()
          let buffer = ''
          while (!stopped) {
            const { done, value } = await reader.read()
            if (done || stopped) break
            buffer += decoder.decode(value, { stream: true }).replace(/\r\n/g, '\n')
            let frameEnd = buffer.indexOf('\n\n')
            let changed = false
            while (frameEnd >= 0) {
              const frame = buffer.slice(0, frameEnd)
              buffer = buffer.slice(frameEnd + 2)
              if (frame.includes('event: notification')) {
                changed = true
              }
              frameEnd = buffer.indexOf('\n\n')
            }
            if (changed) void refresh()
          }
        } catch {
          if (stopped || controller.signal.aborted) return
          window.clearTimeout(initialReadTimer)
          allowInitialRead()
        }
        if (!stopped) {
          await new Promise<void>((resolve) => {
            retryTimer = window.setTimeout(resolve, 5000)
          })
        }
      }
    }

    void connect()
    return () => {
      stopped = true
      controller.abort()
      window.clearTimeout(initialReadTimer)
      if (retryTimer) window.clearTimeout(retryTimer)
    }
  }, [projectId, qc, streamEnabled])

  const status = access?.projectId === projectId ? access?.status : undefined
  return {
    requestReady: !streamEnabled || status === 'ready',
    forbidden: streamEnabled && status === 'forbidden',
  }
}

export function useSaveNotifications(projectId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (inputs: NotificationInput[]) =>
      api<NotificationConfig[]>(`/projects/${projectId}/notifications`, { method: 'PUT', body: JSON.stringify(inputs) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: PLATFORM_KEYS.notifications(projectId ?? '') }),
  })
}

export function useUsers() {
  return useQuery({ queryKey: PLATFORM_KEYS.users, queryFn: () => api<User[]>('/users') })
}

export function useCreateUser() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: UserInput) =>
      api<User>('/users', { method: 'POST', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: PLATFORM_KEYS.users }),
  })
}

export function useUpdateUser() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: ({ id, ...input }: { id: string } & UserInput) =>
      api<User>(`/users/${id}`, { method: 'PATCH', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: PLATFORM_KEYS.users }),
  })
}

export function useApiTokens() {
  return useQuery({ queryKey: PLATFORM_KEYS.tokens, queryFn: () => api<ApiToken[]>('/api-tokens') })
}

export function useCreateApiToken() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: CreateApiTokenInput) =>
      api<CreatedApiToken>('/api-tokens', { method: 'POST', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: PLATFORM_KEYS.tokens }),
  })
}

export function useDeleteApiToken() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => api<{ deleted: string }>(`/api-tokens/${id}`, { method: 'DELETE' }),
    onSuccess: () => qc.invalidateQueries({ queryKey: PLATFORM_KEYS.tokens }),
  })
}
