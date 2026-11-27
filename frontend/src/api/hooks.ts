import { sessionRevision } from "./auth";
import type { components } from './schema'
import { useOffsetResults } from "@/shared/lib/offset-results";
import { transportViewSelection } from '@pdlc/ui/lib'
import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useEffect, useRef } from 'react'
import { api, apiRetry, authenticatedFetch } from './client'
import { invalidateExecutionViews } from './execution-cache'
import type {
  BlobContent,
  Release,
  TestReport,

  ApiToken,
  Artifact,
  AuditLogPage,
  Comparison,
  CreateApiTokenInput,
  CreatedApiToken,
  CreatePullRequestInput,
  Deployment,
  DeploymentApproval,
  Environment,
  Job,
  JobAttempt,
  JobLog,
  JobLogPage,
  NotificationConfig,
  NotificationInput,
  NotificationEvent,
  OutboxDeliveryPage,
  OutboxDeliveryDetail,
  Pipeline,
  PipelineDetail,
  Project,
  ProjectReport,
  PullRequest,
  PullRequestAction,
  PullRequestPage,
  PullRequestStatus,
  RequeuedOutboxDelivery,
  Repository,
  Runner,
  Schedule,
  SecretMetadata,
  Status,
  User,
  UserInput,
  Webhook,
  WebhookPage,
} from './types'

const KEYS = {
  projects: ['projects'] as const,
  pipelines: (projectId: string) => ['pipelines', projectId] as const,
  pipeline: (id: string) => ['pipeline', id] as const,
  logs: (jobId: string) => ['logs', jobId] as const,
  attempts: (jobId: string) => ['attempts', jobId] as const,
  attemptLogs: (jobId: string, attemptId: string) => ['logs', jobId, attemptId] as const,
  attemptLogPages: (jobId: string, attemptId: string, search: string) => ['logs', jobId, attemptId, 'page', search] as const,
  repositories: ['repositories'] as const,
  refs: (repo: string, limit: number | undefined, offset: number | undefined, search: string, kind: string) =>
    ['repository-refs', repo, limit, offset, search, kind] as const,
  comparison: (repo: string, from: string, to: string) => ['repository-comparison', repo, from, to] as const,
  pullRequests: (repo: string) => ['pull-requests', repo] as const,
  pullRequest: (repo: string, number: number) => [...KEYS.pullRequests(repo), 'detail', number] as const,
  repositoryBlob: (repo: string, gitRef: string, path: string) => ['repository-blob', repo, gitRef, path] as const,
  repositoryTags: (repo: string, limit: number | undefined, offset: number | undefined, search: string) =>
    ['repository-tags', repo, limit, offset, search] as const,
  releases: (repo: string) => ['releases', repo] as const,
  testReport: (jobId: string) => ['test-report', jobId] as const,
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
  return api<Pipeline[]>(transportViewSelection(path, view), { signal });
}

export function useCancelPipeline() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (pipelineId: string) =>
      api<{ canceled: string }>(`/pipelines/${pipelineId}/cancel`, { method: 'POST' }),
    onSuccess: (_result, pipelineId) => {
      invalidateExecutionViews(qc)
      qc.invalidateQueries({ queryKey: ['pipelines'] })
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
      qc.invalidateQueries({ queryKey: ['pipelines'] })
      qc.invalidateQueries({ queryKey: KEYS.pipeline(pipelineId) })
    },
  })
}

export function useTriggerPipeline(projectId: string | undefined) {
  const qc = useQueryClient()
  const idempotencyKeyRef = useRef<string | null>(null)
  return useMutation({
    mutationFn: (gitRef: string) => {
      idempotencyKeyRef.current ??= crypto.randomUUID()
      return api<PipelineDetail>(`/projects/${projectId}/pipelines`, {
        method: 'POST',
        headers: { 'Idempotency-Key': idempotencyKeyRef.current },
        body: JSON.stringify({ git_ref: gitRef }),
      })
    },
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: KEYS.pipelines(projectId ?? '') })
      invalidateExecutionViews(qc)
    },
    onSettled: () => {
      idempotencyKeyRef.current = null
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

export function useJobAttempts(jobId: string | undefined, live = false) {
  return useQuery({
    queryKey: KEYS.attempts(jobId ?? ''),
    queryFn: () => api<JobAttempt[]>(`/jobs/${jobId}/attempts`),
    enabled: !!jobId,
    refetchInterval: live ? 3000 : false,
  })
}

export function useJobLogs(jobId: string | undefined, attemptId?: string) {
  return useQuery({
    queryKey: attemptId ? KEYS.attemptLogs(jobId ?? '', attemptId) : KEYS.logs(jobId ?? ''),
    queryFn: () =>
      attemptId
        ? api<JobLog[]>(`/jobs/${jobId}/attempts/${attemptId}/logs`)
        : api<JobLog[]>(`/jobs/${jobId}/logs`),
    enabled: !!jobId,
  })
}

export function useJobLogPages(jobId: string | undefined, attemptId: string | undefined, search = '', live = false) {
  const q = search.trim()
  const tailMode = q.length === 0
  const initialPageParam: JobLogPageCursor = tailMode
    ? { before: LOG_TAIL_CURSOR }
    : { after: 0 }
  return useInfiniteQuery({
    queryKey: KEYS.attemptLogPages(jobId ?? '', attemptId ?? '', q),
    initialPageParam,
    queryFn: ({ pageParam }) => {
      const params = new URLSearchParams({ limit: String(LOG_PAGE_SIZE) })
      if ('before' in pageParam) params.set('before', String(pageParam.before))
      else params.set('after', String(pageParam.after))
      if (q) params.set('q', q)
      return api<JobLogPage>(`/jobs/${jobId}/attempts/${attemptId}/logs/page?${params.toString()}`)
    },
    getNextPageParam: (lastPage): JobLogPageCursor | undefined => {
      if (lastPage.next_after == null) return undefined
      if (tailMode) {
        return lastPage.has_more_before ? { before: lastPage.next_after } : undefined
      }
      return { after: lastPage.next_after }
    },
    enabled: !!jobId && !!attemptId,
    refetchInterval: live ? 5000 : false,
  })
}

const LOG_PAGE_SIZE = 200
// The API's exclusive `before` cursor is an int32 sequence.
const LOG_TAIL_CURSOR = 2_147_483_647

type JobLogPageCursor = { after: number } | { before: number }

export function useAppendLog() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: ({ jobId, message }: { jobId: string; message: string }) =>
      api<JobLog>(`/jobs/${jobId}/logs`, { method: 'POST', body: JSON.stringify({ message }) }),
    onSuccess: (_data, vars) => {
      qc.invalidateQueries({ queryKey: KEYS.logs(vars.jobId) })
      qc.invalidateQueries({ queryKey: KEYS.attempts(vars.jobId) })
    },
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

export function usePullReviewContext(repositoryId: string | null | undefined, number: number | undefined) {
  return useQuery({
    queryKey: ['pull-review-context', repositoryId, number],
    queryFn: ({ signal }) => api<{ pull_request_id: string; base_sha: string; head_sha: string; merge_base: string }>(
      `/catalog/repositories/${repositoryId}/pulls/${number}/review-context`, { signal }),
    enabled: Boolean(repositoryId && number),
    staleTime: Infinity,
    refetchOnWindowFocus: false,
    retry: apiRetry,
  })
}

export function useRepositoryComparison(repo: string | undefined, from: string, to: string) {
  return useQuery({
    queryKey: KEYS.comparison(repo ?? '', from, to),
    queryFn: () => {
      const params = new URLSearchParams({ from, to })
      return api<Comparison>(`/repos/${repositoryPath(repo ?? '')}/compare?${params}`)
    },
    enabled: Boolean(repo && from && to),
    retry: apiRetry,
  })
}

export function listPullRequests(
  repo: string,
  options: { limit: number; offset: number; status?: PullRequestStatus; search?: string },
  signal: AbortSignal,
) {
  const params = new URLSearchParams({ limit: String(options.limit), offset: String(options.offset) })
  if (options.status) params.set('status', options.status)
  if (options.search?.trim()) params.set('search', options.search.trim())
  return api<PullRequestPage>(`/repos/${repositoryPath(repo)}/pulls/page?${params}`, { signal })
}

export function usePullRequest(repo: string | undefined, number: number | undefined) {
  return useQuery({
    queryKey: KEYS.pullRequest(repo ?? '', number ?? 0),
    queryFn: () => api<PullRequest>(`/repos/${repositoryPath(repo ?? '')}/pulls/${number}`),
    enabled: Boolean(repo && number),
    retry: apiRetry,
  })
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

export function useRepositoryBlob(repo: string | undefined, gitRef: string | undefined, path: string) {
  return useQuery({
    queryKey: KEYS.repositoryBlob(repo ?? '', gitRef ?? '', path),
    queryFn: () =>
      api<BlobContent>(`/repos/${repositoryPath(repo ?? '')}/blob?${new URLSearchParams({
        ...(gitRef ? { ref: gitRef } : {}),
        path,
      })}`),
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

export function useReleasePages(
  repo: string,
  anchor: number,
  onOffsetChange: (offset: number) => void,
) {
  return useOffsetResults({
    key: KEYS.releases(repo),
    anchor,
    onOffsetChange,
    rowHeight: 84,
    measureRows: true,
    retry: false,
    load: (limit, offset, signal) =>
      api<components['schemas']['ReleasePage']>(
        `/repos/${repositoryPath(repo)}/releases?limit=${limit}&offset=${offset}`,
        { signal },
      ),
  })
}

export function useSaveRelease(repo: string, editingTag: string | null) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: ({ tag_name, ...metadata }: components['schemas']['CreateRelease']) => {
      const path = `/repos/${repositoryPath(repo)}/releases`
      return editingTag === null
        ? api<Release>(path, { method: 'POST', body: JSON.stringify({ tag_name, ...metadata }) })
        : api<Release>(`${path}/${encodeURIComponent(editingTag)}`, {
            method: 'PUT',
            body: JSON.stringify(metadata),
          })
    },
    onSuccess: () => qc.invalidateQueries({ queryKey: KEYS.releases(repo) }),
  })
}

export function useDeleteRelease(repo: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (tag: string) =>
      api<{ deleted: string }>(`/repos/${repositoryPath(repo ?? '')}/releases/${encodeURIComponent(tag)}`, { method: 'DELETE' }),
    onSuccess: () => qc.invalidateQueries({ queryKey: KEYS.releases(repo ?? '') }),
  })
}

export function useTestReport(jobId: string | undefined) {
  return useQuery({
    queryKey: KEYS.testReport(jobId ?? ''),
    queryFn: () => api<TestReport[]>(`/jobs/${jobId}/test-report`),
    enabled: !!jobId,
  })
}

export function useCreatePullRequest(repo: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: CreatePullRequestInput) =>
      api<PullRequest>(`/repos/${repositoryPath(repo ?? '')}/pulls`, {
        method: 'POST',
        body: JSON.stringify(input),
      }),
    onSuccess: () => qc.invalidateQueries({ queryKey: KEYS.pullRequests(repo ?? '') }),
  })
}

export function usePullRequestAction(repo: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: ({ number, action }: { number: number; action: PullRequestAction }) =>
      api<PullRequest>(`/repos/${repositoryPath(repo ?? '')}/pulls/${number}/action`, {
        method: 'POST',
        body: JSON.stringify({ action }),
      }),
    onSuccess: () => qc.invalidateQueries({ queryKey: KEYS.pullRequests(repo ?? '') }),
  })
}

// --- Platform hooks ---

const PLATFORM_KEYS = {
  runners: ['runners'] as const,
  secrets: (projectId: string) => ['secrets', projectId] as const,
  artifacts: (jobId: string) => ['artifacts', jobId] as const,
  environments: (projectId: string) => ['environments', projectId] as const,
  deployments: (environmentId: string) => ['deployments', environmentId] as const,
  deploymentApprovals: (deploymentId: string) => ['deployment-approvals', deploymentId] as const,
  schedules: (projectId: string) => ['schedules', projectId] as const,
  webhooks: (projectId: string) => ['webhooks', projectId] as const,
  outboxDelivery: (deliveryId: string) => ['outbox-delivery', deliveryId] as const,
  notifications: (projectId: string) => ['notifications', projectId] as const,
  notificationEvents: (projectId: string) => ['notification-events', projectId] as const,
  report: (projectId: string) => ['report', projectId] as const,
  auditLog: ['audit-log'] as const,
  users: ['users'] as const,
  tokens: ['api-tokens'] as const,
}

export function browserNotificationStreamEnabled(): boolean {
  return typeof window !== 'undefined' && !window.navigator.userAgent.toLowerCase().includes('jsdom')
}

type ResourceListOptions = {
  search: string;
  status?: string;
  anchor: number;
  onOffsetChange: (offset: number) => void;
  parameters?: Record<string, string>;
};

function usePlatformResults<T extends { id: string }>(
  key: readonly unknown[],
  path: string,
  options: ResourceListOptions,
  rowHeight: number,
  enabled = true,
  refetchInterval?: number,
) {
  const { search, status, anchor, onOffsetChange, parameters } = options;
  const q = search.trim();
  const { ref, minHeight, ...results } = useOffsetResults({
    key: [...key, q, status, parameters],
    anchor,
    rowHeight,
    enabled,
    retry: false,
    onOffsetChange,
    refetchInterval,
    load: async (size, offset, signal) => {
      const query = new URLSearchParams({ limit: String(size + 1), offset: String(offset), q, ...parameters });
      if (status && status !== 'all') query.set('status', status);
      const items = await api<T[]>(`${path}?${query}`, { signal });
      return { items: items.slice(0, size), hasNext: items.length > size };
    },
  });

  useEffect(() => {
    if (!results.navigation.mobile && results.first && results.first.items.length === 0 && results.offset > 0) {
      onOffsetChange(Math.max(0, results.offset - results.size));
    }
  }, [onOffsetChange, results.first, results.navigation.mobile, results.offset, results.size]);

  return { ref, minHeight, ...results };
}

export function useRunners(options: ResourceListOptions) {
  return usePlatformResults<Runner>(PLATFORM_KEYS.runners, '/runners', options, 88, true, 30_000);
}

export function useRegisterRunner() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: { name: string; tags?: string[] }) =>
      api<Runner>('/runners', { method: 'POST', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: PLATFORM_KEYS.runners }),
  })
}

export function useDeleteRunner() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => api<{ deleted: string }>(`/runners/${id}`, { method: 'DELETE' }),
    onSuccess: () => qc.invalidateQueries({ queryKey: PLATFORM_KEYS.runners }),
  })
}

export function useSecrets(projectId: string | undefined, options: ResourceListOptions) {
  return usePlatformResults<SecretMetadata>(PLATFORM_KEYS.secrets(projectId ?? ''), `/projects/${projectId}/secrets`, options, 84, Boolean(projectId));
}

export function useSecretKey(projectId: string | undefined, key: string, enabled: boolean) {
  return useQuery({
    queryKey: [...PLATFORM_KEYS.secrets(projectId ?? ''), 'key', key, sessionRevision()],
    queryFn: async ({ signal }) => {
      const params = new URLSearchParams({ exact_key: key, limit: '1' });
      const rows = await api<SecretMetadata[]>(`/projects/${projectId}/secrets?${params}`, { signal });
      return rows.length > 0;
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
      const [selected] = await api<Environment[]>(`/projects/${projectId}/environments?${params}`, { signal });
      return selected ?? null;
    },
    enabled: Boolean(projectId && id && enabled),
  });
}

export function useCreateEnvironment(projectId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (input: { name: string; url?: string; protected?: boolean; required_approvals?: number }) =>
      api<Environment>(`/projects/${projectId}/environments`, { method: 'POST', body: JSON.stringify(input) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: PLATFORM_KEYS.environments(projectId ?? '') }),
  })
}

export function useDeleteEnvironment() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => api<{ deleted: string }>(`/environments/${id}`, { method: 'DELETE' }),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['environments'] }),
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
      const [latest] = await api<Deployment[]>(`/environments/${environmentId}/deployments?limit=1&confirmed=true`, { signal });
      return latest ?? null;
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
  return api<WebhookPage>(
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
  return api<OutboxDeliveryPage>('/projects/' + encodeURIComponent(projectId) + '/outbox-deliveries/page?' + params, { signal })
}

export function useOutboxDelivery(deliveryId: string | null | undefined) {
  return useQuery({
    queryKey: PLATFORM_KEYS.outboxDelivery(deliveryId ?? ''),
    queryFn: () => api<OutboxDeliveryDetail>(`/outbox-deliveries/${deliveryId}`),
    enabled: Boolean(deliveryId),
  })
}

export function useRequeueOutboxDelivery() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => api<RequeuedOutboxDelivery>(`/outbox-deliveries/${id}/requeue`, { method: 'POST' }),
    onSuccess: (_result, id) => {
      void qc.invalidateQueries({ queryKey: ['outbox-deliveries'] })
      void qc.invalidateQueries({ queryKey: PLATFORM_KEYS.outboxDelivery(id) })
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
  projectId: string | undefined, anchor: number, onOffsetChange: (offset: number) => void,
) {
  const qc = useQueryClient()
  const streamEnabled = browserNotificationStreamEnabled()
  const query = useOffsetResults({
    key: PLATFORM_KEYS.notificationEvents(projectId ?? ''),
    anchor,
    rowHeight: 78,
    rowLimit: 199,
    load: async (size, offset, signal) => {
      const params = new URLSearchParams({ limit: String(size + 1), offset: String(offset) })
      const items = await api<NotificationEvent[]>(`/projects/${projectId}/notification-events?${params}`, { signal })
      return { items: items.slice(0, size), hasNext: items.length > size }
    },
    enabled: Boolean(projectId),
    refetchInterval: streamEnabled ? 10_000 : undefined,
    retainOnRefreshFailure: true,
    retry: false,
    onOffsetChange,
  })
  useEffect(() => {
    if (!projectId || !browserNotificationStreamEnabled()) return
    const streamProjectId = projectId
    const controller = new AbortController()
    let stopped = false
    let retryTimer: number | undefined

    async function connect() {
      while (!stopped) {
        try {
          const response = await authenticatedFetch(`/projects/${streamProjectId}/notifications/stream`, {
            signal: controller.signal,
          })
          if (!response.ok || !response.body) throw new Error('notification stream unavailable')
          const reader = response.body.getReader()
          const decoder = new TextDecoder()
          let buffer = ''
          while (!stopped) {
            const { done, value } = await reader.read()
            if (done) break
            buffer += decoder.decode(value, { stream: true }).replace(/\r\n/g, '\n')
            let frameEnd = buffer.indexOf('\n\n')
            while (frameEnd >= 0) {
              const frame = buffer.slice(0, frameEnd)
              buffer = buffer.slice(frameEnd + 2)
              if (frame.includes('event: notification')) {
                void qc.invalidateQueries({ queryKey: PLATFORM_KEYS.notificationEvents(streamProjectId) })
              }
              frameEnd = buffer.indexOf('\n\n')
            }
          }
        } catch {
          if (stopped || controller.signal.aborted) return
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
      if (retryTimer) window.clearTimeout(retryTimer)
    }
  }, [projectId, qc])

  return query
}

export function useSaveNotifications(projectId: string | undefined) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (inputs: NotificationInput[]) =>
      api<NotificationConfig[]>(`/projects/${projectId}/notifications`, { method: 'PUT', body: JSON.stringify(inputs) }),
    onSuccess: () => qc.invalidateQueries({ queryKey: PLATFORM_KEYS.notifications(projectId ?? '') }),
  })
}

export function useProjectReport(projectId: string | undefined) {
  return useQuery({
    queryKey: PLATFORM_KEYS.report(projectId ?? ''),
    queryFn: () => api<ProjectReport>(`/projects/${projectId}/reports/summary`),
    enabled: Boolean(projectId),
  })
}

export function listAuditLog(
  filters: { limit: number; offset: number; action: string; q: string },
  signal: AbortSignal,
) {
  const params = new URLSearchParams({ limit: String(filters.limit), offset: String(filters.offset) })
  if (filters.action) params.set('action', filters.action)
  if (filters.q) params.set('q', filters.q)
  return api<AuditLogPage>(`/audit-log/page?${params}`, { signal })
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
