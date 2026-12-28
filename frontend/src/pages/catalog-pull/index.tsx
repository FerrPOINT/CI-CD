import { ActorPresentation } from "@/shared/ui/actor-presentation";
import {
  Badge,
  Prose,
  SectionNavigation,
  SectionNavigationItem,
  ResourceListDescription,
  EmptyState,
  CardContent,
  Card,
  PageHeader,
  SectionHeader,
  LoadingState,
  NamespaceLink as Link,
  Button,
  usePlatformServices,
  ErrorState,
  Notice,
  TextLink,
} from "@pdlc/ui/ui";
import { useState } from "react";

import { useLocation, useParams, useSearchParams } from "react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";

import { withNamespaceLocation } from "@pdlc/ui/lib";
import { api, ApiError } from "@/api/client";
import type { components } from "@/api/schema";
import { trackerIssueUrl } from "@/shared/lib/tracker-issue-url";
import { useNamespaceRef } from "@/widgets/namespace-context";
import {
  PullComments,
  PullPatchDownload,
  PullRequestActions,
  usePullRequest,
  usePullReviewContext,
} from "@/features/pull-request";
import {
  CommitHistory,
  RepositoryComparison,
} from "@/features/repository-browser";
import { useRepositoryComparison } from "@/api/hooks";
import { QueryState } from "@/shared/ui/query-state";
import { parseOffset } from "@/shared/lib/offset-results";
import { projectViewPath, readProjectView } from "@/shared/lib/project-view";
import { workspaceKey } from "@/api/workspaces";
export function CatalogPullPage() {
  const { search } = useLocation();
  const { id, number } = useParams();
  const { ref, malformed } = useNamespaceRef();
  const cache = useQueryClient();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [params, setParams] = useSearchParams();
  const view = params.get("view") ?? "overview";
  const parsedNumber = Number(number);
  const pullNumber =
    Number.isSafeInteger(parsedNumber) && parsedNumber > 0
      ? parsedNumber
      : undefined;
  const { services } = usePlatformServices();
  const task = params.get("task_id"),
    tracker = params.get("tracker_instance_id");
  const linksKey = [
    "pull-task-links",
    ref?.registry_instance_id,
    ref?.namespace_id,
    id,
    number,
  ];
  const links = useQuery({
    queryKey: linksKey,
    queryFn: ({ signal }) =>
      api<components["schemas"]["PullTaskLink"][]>(
        `/catalog/repositories/${id}/pulls/${number}/tasks`,
        { signal },
      ),
  });
  const linked =
    links.data?.some(
      (link) =>
        link.task.task_id === task && link.task.tracker_instance_id === tracker,
    ) ?? false;
  async function linkTask() {
    if (!task || !tracker) return;
    setBusy(true);
    setError(undefined);
    try {
      await api(`/catalog/repositories/${id}/pulls/${number}/tasks`, {
        method: "POST",
        body: JSON.stringify({ tracker_instance_id: tracker, task_id: task }),
      });
      await cache.invalidateQueries({ queryKey: linksKey });
    } catch (error) {
      setError(
        error instanceof Error ? error.message : "Не удалось подтвердить связь",
      );
    } finally {
      setBusy(false);
    }
  }
  const query = usePullRequest(
    id,
    pullNumber,
    ref ? workspaceKey(ref) : undefined,
  );
  const repository = useQuery({
    queryKey: [
      "catalog-repository",
      ref?.registry_instance_id,
      ref?.namespace_id,
      id,
    ],
    queryFn: ({ signal }) =>
      api<components["schemas"]["CatalogRepository"]>(
        `/catalog/repositories/${id}`,
        { signal },
      ),
  });
  const review = usePullReviewContext(id, pullNumber, true);
  const comparison = useRepositoryComparison(
    repository.data?.public_name,
    view === "files" ? (review.data?.base_sha ?? "") : "",
    view === "files" ? (review.data?.head_sha ?? "") : "",
  );
  const context = readProjectView(
    search,
    repository.data?.namespace
      ? workspaceKey(repository.data.namespace)
      : undefined,
  );
  if (!id || !pullNumber || malformed)
    return <ErrorState message="PR недоступен." />;
  if (query.isPending || repository.isPending)
    return <LoadingState message="Загружаем PR…" />;
  if (query.error instanceof ApiError && query.error.status === 404)
    return <ErrorState message="PR не найден." />;
  if (query.error)
    return (
      <QueryState
        data={query.data}
        isLoading={false}
        error={query.error}
        onRetry={() => query.refetch()}
      >
        {() => null}
      </QueryState>
    );
  if (
    malformed ||
    !context.ok ||
    !pullNumber ||
    query.isError ||
    !query.data ||
    repository.isError ||
    !repository.data ||
    (ref &&
      (repository.data.namespace?.namespace_id !== ref.namespace_id ||
        repository.data.namespace?.registry_instance_id !==
          ref.registry_instance_id))
  )
    return <ErrorState message="PR недоступен." />;
  const pr = query.data;
  const trackerUrl = services.find(
    (service) => service.key === "task-tracker",
  )?.ui_url;
  const namespace = repository.data.namespace ?? ref;
  const repositoryHref = (values: Record<string, string>) =>
    withNamespaceLocation(
      projectViewPath(
        `/catalog/repositories/${id}?${new URLSearchParams(values)}`,
        search,
        context.project,
      ),
      namespace ?? null,
    );
  const compareHref = (base: string, head: string) =>
    repositoryHref({
      tab: "compare",
      from: base,
      to: head,
      compareView: "files",
    });
  const commitHref = (sha: string) =>
    repositoryHref({ tab: "commits", ref: sha, commit: sha });
  const fileHref = (sha: string, path: string) =>
    repositoryHref({ ref: sha, file: path });
  const views = [
    ["overview", "Обзор"],
    ["comments", "Обсуждение"],
    ["commits", "Коммиты"],
    ["files", "Изменённые файлы"],
    ["checks", "Проверки"],
  ];
  function viewHref(nextView: string) {
    const next = new URLSearchParams(params);
    if (nextView === "overview") next.delete("view");
    else next.set("view", nextView);
    next.delete("commit_offset");
    return `/catalog/repositories/${id}/pulls/${number}?${next}`;
  }
  return (
    <div className="space-y-4">
      <TextLink asChild>
        <Link to={repositoryHref({ tab: "pulls" })}>
          Pull requests · {repository.data.public_name}
        </Link>
      </TextLink>
      <PageHeader title={`#${pr.number} ${pr.title}`} />
      <div className="flex min-w-0 flex-wrap items-center gap-2 text-sm">
        <Badge
          tone={
            pr.status === "merged"
              ? "success"
              : pr.status === "closed"
                ? "neutral"
                : "info"
          }
        >
          {{ open: "Открыт", closed: "Закрыт", merged: "Слит" }[pr.status] ??
            pr.status}
        </Badge>
        {[
          { branch: pr.source_branch, sha: review.data?.head_sha },
          { branch: pr.target_branch, sha: review.data?.base_sha },
        ].map(({ branch, sha }, index) => (
          <span key={index} className="flex min-w-0 items-center gap-2">
            {index === 1 && <span aria-hidden>→</span>}
            {sha && !review.error ? (
              <TextLink asChild>
                <Link className="font-mono break-all" to={repositoryHref({ ref: sha })}>
                  {branch}
                </Link>
              </TextLink>
            ) : (
              <span className="font-mono break-all">{branch}</span>
            )}
          </span>
        ))}
        <ResourceListDescription>
          <ActorPresentation name={pr.created_by} subject={pr.creator_avatar_subject} /> · {new Date(pr.created_at).toLocaleString("ru-RU")}
        </ResourceListDescription>
      </div>
      {review.data && !review.error && (
        <p className="break-all text-xs text-text-muted">
          SHA: {review.data.head_sha} · Основание: {review.data.merge_base}
        </p>
      )}
      <SectionNavigation aria-label="Разделы PR">
        {views.map(([key, label]) => (
          <SectionNavigationItem key={key} asChild active={view === key}>
            <Link to={viewHref(key)}>{label}</Link>
          </SectionNavigationItem>
        ))}
      </SectionNavigation>
      {!views.some(([key]) => key === view) && (
        <ErrorState message="Раздел PR не найден." />
      )}
      {(view === "comments" || view === "checks") && (
        <PullComments
          namespace={namespace}
          repositoryId={id!}
          number={pr.number}
          section={view}
          compareHref={compareHref}
        />
      )}
      {view === "commits" && (
        <QueryState
          data={review.data}
          isLoading={review.isLoading}
          error={review.error}
          onRetry={() => review.refetch()}
        >
          {(revision) => (
            <CommitHistory
              repo={repository.data!.public_name}
              revision={revision.head_sha}
              base={revision.merge_base}
              page={parseOffset(params.get("commit_offset"))}
              commitHref={commitHref}
              onPageChange={(offset, replace) =>
                setParams(
                  (current) => {
                    const next = new URLSearchParams(current);
                    if (offset) next.set("commit_offset", String(offset));
                    else next.delete("commit_offset");
                    return next;
                  },
                  { replace },
                )
              }
            />
          )}
        </QueryState>
      )}
      {view === "files" && (
        <QueryState
          data={review.data}
          isLoading={review.isLoading}
          error={review.error}
          onRetry={() => review.refetch()}
        >
          {() => (
            <>
              <PullPatchDownload repositoryId={id!} number={pr.number} />
              <QueryState
                data={comparison.data}
                isLoading={comparison.isLoading}
                error={comparison.error}
                errorMessage={
                  comparison.error instanceof Error
                    ? comparison.error.message
                    : undefined
                }
                onRetry={() => comparison.refetch()}
              >
                {(result) => (
                  <RepositoryComparison
                    repository={repository.data!.public_name}
                    comparison={result}
                    fileHref={fileHref}
                  />
                )}
              </QueryState>
            </>
          )}
        </QueryState>
      )}
      {view === "overview" && Boolean(review.error) && (
        <QueryState data={review.data} isLoading={false} error={review.error}
          errorMessage="Контекст проверки PR недоступен."
          onRetry={() => review.refetch()} scope="local">
          {() => null}
        </QueryState>
      )}
      {view === "overview" && (
        <div className="page-split items-start">
          <div className="min-w-0 flex-1 space-y-4">
            {pr.description && (
              <Prose>
                <p className="whitespace-pre-wrap break-words">
                  {pr.description}
                </p>
              </Prose>
            )}
            {error && (
              <Notice role="alert" tone="danger" appearance="inline">
                {error}
              </Notice>
            )}
            <section className="space-y-2">
              <SectionHeader title={<>Связанные задачи</>} />
              {links.isPending ? (
                <LoadingState message="Загружаем связи…" />
              ) : links.isError ? (
                <Notice role="alert" tone="danger" appearance="inline">
                  Связи недоступны.
                </Notice>
              ) : links.data?.length === 0 ? (
                <EmptyState message="Задач пока нет." />
              ) : (
                links.data?.map((link) => (
                  <Card
                    key={`${link.task.tracker_instance_id}:${link.task.task_id}`}
                  >
                    <CardContent>
                      {trackerUrl ? (
                        <TextLink
                          href={trackerIssueUrl(
                            trackerUrl,
                            link.task.task_id,
                            search,
                            link.namespace,
                          )}
                        >
                          {link.task_key}
                        </TextLink>
                      ) : (
                        <span>{link.task_key}</span>
                      )}
                      <ResourceListDescription asChild technical>
                        <p className="break-all">
                          Commit: {link.source_commit_sha}
                        </p>
                      </ResourceListDescription>
                    </CardContent>
                  </Card>
                ))
              )}
            </section>
            {task && tracker && repository.data.state === "active" && (
              <div className="space-y-2">
                <Button
                  variant="outline"
                  disabled={busy || linked || links.isPending || links.isError}
                  onClick={() => void linkTask()}
                >
                  {linked
                    ? "PR связан с задачей"
                    : "Связать с задачей из Tracker"}
                </Button>
                <p className="text-sm text-text-muted">
                  Связь закрепляет исходный commit. Проверки в задаче относятся
                  к этому commit и merge commit.
                </p>
              </div>
            )}
          </div>
          {repository.data.state === "active" &&
            !repository.data.availability && (
              <aside
                aria-labelledby="pull-actions-title"
                className="min-w-0 space-y-3"
              >
                <SectionHeader
                  headingId="pull-actions-title"
                  title="Действия PR"
                />
                <PullRequestActions repositoryId={id!} pullRequest={pr} />
              </aside>
            )}
        </div>
      )}
    </div>
  );
}
