import { ActorPresentation } from "@/shared/ui/actor-presentation";
import { useApplicationAccess } from "@pdlc/ui/auth";
import {
  AdaptivePageNavigation,
  EmptyState,
  PageHeader,
  SectionHeader,
  CopyButton,
  LoadingState,
  NamespaceLink as Link,
  Button,
  Input,
  Badge,
  SearchInput,
  Select,
  ResourceListDescription,
  Label,
  SectionNavigation,
  SectionNavigationItem,
  Dialog,
  DialogContent,
  DialogTitle,
  ProjectAvatar,
  ErrorState,
  Notice,
  TextLink,
  ResourceList,
  ResourceListRow,
} from "@pdlc/ui/ui";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { useParams, useSearchParams } from "react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";

import { withNamespaceLocation, useDebouncedValue } from "@pdlc/ui/lib";
import { api } from "@/api/client";
import { RepositoryConfigurations } from "@/widgets/repository-configurations";
import { RepositoryBrowser } from "@/features/repository-browser";
import { RepositorySyncPage } from "@/features/repository-sync";
import {
  CreatePullRequestForm,
  listPullRequests,
  pullRequestKey,
  PullRequestActions,
} from "@/features/pull-request";
import {
  useWorkspace,
  workspaceDeliveryPath,
  workspaceKey,
  workspacePath,
} from "@/api/workspaces";
import type { PullRequestStatus } from "@/api/types";
import { parseOffset, useOffsetResults } from "@/shared/lib/offset-results";

import type { components } from "@/api/schema";
import { useNamespaceRef } from "@/widgets/namespace-context";
import { projectViewPath, readProjectView } from "@/shared/lib/project-view";
export function CatalogRepositoryPage() {
  const { t } = useTranslation();
  const { id } = useParams();
  const canAdmin = useApplicationAccess()?.permits([], true) === true;
  const [params, setParams] = useSearchParams();
  const intent =
    params.get("task_id") && params.get("tracker_instance_id")
      ? `?${new URLSearchParams({ task_id: params.get("task_id")!, tracker_instance_id: params.get("tracker_instance_id")! })}`
      : "";
  const { ref, malformed } = useNamespaceRef();
  const cache = useQueryClient();
  const [error, setError] = useState<string>();
  const proposal = params.get("proposal") ?? "";
  const target = params.get("target") ?? "";
  const [showPullForm, setShowPullForm] = useState(Boolean(proposal && target));
  const [pullPending, setPullPending] = useState(false);
  const tab = params.get("tab") ?? (proposal && target ? "pulls" : "code");
  const pullSearch = params.get("pull_search")?.slice(0, 200) ?? "";
  const statusValue = params.get("pull_status") ?? "";
  const pullStatus = ["open", "closed", "merged"].includes(statusValue)
    ? statusValue
    : "all";
  const [draft, setDraft] = useState({ query: pullSearch, value: pullSearch });
  const searchDraft = draft.query === pullSearch ? draft.value : pullSearch;
  const settledSearch = useDebouncedValue(searchDraft, 300);
  useEffect(
    () => setDraft({ query: pullSearch, value: pullSearch }),
    [pullSearch],
  );
  useEffect(() => {
    if (
      tab !== "pulls" ||
      settledSearch !== searchDraft ||
      settledSearch.trim() === pullSearch
    )
      return;
    setParams(
      (current) => {
        const next = new URLSearchParams(current);
        if (settledSearch.trim()) next.set("pull_search", settledSearch.trim());
        else next.delete("pull_search");
        next.delete("pull_offset");
        return next;
      },
      { replace: true },
    );
  }, [tab, settledSearch, searchDraft, pullSearch, setParams]);
  function tabLocation(nextTab: string) {
    const next = new URLSearchParams(params);
    if (nextTab === "code") next.delete("tab");
    else next.set("tab", nextTab);
    if (nextTab !== "commits") next.delete("commit");
    if (nextTab === "compare" && !next.has("from")) next.set("from", "HEAD");
    if (nextTab !== "sync")
      for (const key of [
        "connection_id",
        "sync_tab",
        "run_id",
        "runs_offset",
        "refs_offset",
        "search",
        "provider",
        "state",
        "offset",
      ])
        next.delete(key);
    return `/catalog/repositories/${id}?${next}`;
  }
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
  const repo = repository.data;
  const namespace = repo?.namespace ?? ref;
  const context = readProjectView(
    params.toString(),
    namespace ? workspaceKey(namespace) : undefined,
  );
  const projectId = context.ok ? context.project : null;
  const project = useWorkspace(context.ok ? namespace : null, projectId);
  const pullOffset = parseOffset(params.get("pull_offset"));
  const changePullOffset = useCallback(
    (offset: number, replace = false) => {
      setParams(
        (current) => {
          const next = new URLSearchParams(current);
          if (offset) next.set("pull_offset", String(offset));
          else next.delete("pull_offset");
          return next;
        },
        { replace },
      );
    },
    [setParams],
  );
  const {
    ref: pullListRef,
    minHeight: pullListHeight,
    ...pulls
  } = useOffsetResults({
    key: [
      ...pullRequestKey(id),
      ref?.registry_instance_id,
      ref?.namespace_id,
      pullStatus,
      pullSearch,
    ],
    anchor: pullOffset,
    enabled: repo?.kind === "hosted" && repo.ready && tab === "pulls",
    rowHeight: 76,
    load: (limit, offset, signal) =>
      listPullRequests(
        id!,
        {
          limit,
          offset,
          status:
            pullStatus === "all"
              ? undefined
              : (pullStatus as PullRequestStatus),
          search: pullSearch,
        },
        signal,
      ),
    onOffsetChange: changePullOffset,
  });
  function closePullForm(created = false) {
    setShowPullForm(false);
    setPullPending(false);
    setParams(
      (current) => {
        const next = new URLSearchParams(current);
        next.delete("proposal");
        next.delete("target");
        if (created) next.delete("pull_offset");
        return next;
      },
      { replace: true },
    );
    if (created)
      void cache.invalidateQueries({
        queryKey: pullRequestKey(id),
      });
  }
  if (repository.isPending)
    return <LoadingState message="Загружаем репозиторий…" />;
  if (malformed || !context.ok || repository.isError || !repo)
    return <ErrorState message="Репозиторий недоступен." />;
  if (
    ref &&
    (!repo.namespace ||
      ref.namespace_id !== repo.namespace.namespace_id ||
      ref.registry_instance_id !== repo.namespace.registry_instance_id)
  )
    return <ErrorState message="Репозиторий принадлежит другому проекту." />;
  const clone = repo.clone_url ?? repo.external_url;
  const repositoryHref = (path: string) =>
    withNamespaceLocation(
      projectViewPath(path, params.toString(), projectId),
      repo.namespace ?? null,
    );
  const canSync = canAdmin && repo.kind === "hosted";
  return (
    <div className="space-y-5">
      <TextLink asChild>
        <Link
          to={repositoryHref(
            repo.namespace
              ? workspacePath(repo.namespace, "repositories")
              : "/repositories",
          )}
        >
          Репозитории проекта
        </Link>
      </TextLink>
      {project.data && (
        <p className="flex items-center gap-2 text-sm">
          <ProjectAvatar projectKey={project.data.slug} size="xs" />
          {project.data.name} · {project.data.slug}
        </p>
      )}
      <PageHeader
        title={repo.public_name}
        actions={
          repo.namespace && (
            <Button asChild size="sm" variant="outline">
              <Link
                to={repositoryHref(
                  workspaceDeliveryPath(repo.namespace, "pipelines", {
                    repository_id: repo.id,
                  }),
                )}
              >
                CI/CD
              </Link>
            </Button>
          )
        }
      />
      <SectionNavigation aria-label="Разделы репозитория">
        {[
          ["code", "Код"],
          ...(repo.kind === "hosted"
            ? [
                ["commits", "Коммиты"],
                ["branches", "Ветки"],
                ["pulls", "Pull requests"],
                ["compare", "Сравнение"],
                ["tags", "Теги"],
                ["releases", "Релизы"],
              ]
            : []),
          ...(canAdmin ? [["configurations", "CI-конфигурации"]] : []),
          ...(canSync ? [["sync", "Синхронизации"]] : []),
        ].map(([key, label]) => (
          <SectionNavigationItem key={key} asChild active={tab === key}>
            <Link
              to={withNamespaceLocation(
                tabLocation(key),
                repo.namespace ?? null,
              )}
            >
              {label}
            </Link>
          </SectionNavigationItem>
        ))}
      </SectionNavigation>
      {![
        "code",
        ...(repo.kind === "hosted"
          ? ["commits", "branches", "pulls", "compare", "tags", "releases"]
          : []),
        "sync",
        "configurations",
      ].includes(tab) && <ErrorState message="Раздел репозитория не найден." />}
      {tab === "sync" &&
        (canSync ? (
          <RepositorySyncPage
            namespace={repo.namespace ?? null}
            projectView={context.project ? context.view : undefined}
          />
        ) : (
          <ErrorState message="Синхронизации репозитория недоступны." />
        ))}
      {tab === "configurations" && (
        <RepositoryConfigurations
          key={id}
          repositoryId={id!}
          writable={
            canAdmin &&
            repo.state === "active" &&
            repo.ready &&
            !repo.availability
          }
        />
      )}
      {tab === "code" && (
        <div className="space-y-3">
          {repo.availability && (
            <Notice role="alert" tone="warning" appearance="inline">
              Git-хранилище недоступно. История каталога сохранена; для push и
              merge требуется восстановить исходные данные.
            </Notice>
          )}
          <div className="space-y-2">
            <Label htmlFor="repository-clone-url">
              {repo.kind === "hosted" ? "Clone URL" : "URL внешнего Git"}
            </Label>
            <div className="flex min-w-0 gap-2">
              <Input
                id="repository-clone-url"
                readOnly
                value={clone ?? ""}
                className="font-mono"
              />
              <CopyButton
                variant="outline"
                value={clone ?? ""}
                copiedLabel="Скопировано"
                onCopied={() => setError(undefined)}
                onCopyError={() =>
                  setError(
                    "Не удалось скопировать. Выделите URL и скопируйте вручную.",
                  )
                }
              >
                Копировать
              </CopyButton>
            </div>
          </div>
          {repo.kind === "external" && (
            <p className="text-sm text-text-muted">
              Используется внешний Git и существующий CI. Список PR остаётся у
              провайдера.
            </p>
          )}
          {error && (
            <Notice role="alert" tone="danger" appearance="inline">
              {error}
            </Notice>
          )}
        </div>
      )}
      {repo.kind === "hosted" &&
        ["code", "commits", "branches", "compare", "tags", "releases"].includes(
          tab,
        ) &&
        (repo.availability || !repo.storage_name ? (
          <ErrorState message="Git-хранилище недоступно." />
        ) : (
          <RepositoryBrowser repositoryName={repo.public_name} />
        ))}
      {tab === "pulls" && repo.kind === "hosted" && (
        <section className="space-y-3">
          <SectionHeader
            title={<>Pull requests</>}
            actions={
              <>
                {repo.state === "active" && !repo.availability && (
                  <Button type="button" onClick={() => setShowPullForm(true)}>
                    {t("pulls.create")}
                  </Button>
                )}
              </>
            }
          />
          <div className="flex flex-wrap items-center gap-2">
            <SearchInput
              className="min-w-0 flex-1"
              aria-label={t("pulls.search")}
              placeholder={t("pulls.search")}
              maxLength={200}
              value={searchDraft}
              onChange={(event) =>
                setDraft({ query: pullSearch, value: event.target.value })
              }
            />
            <Label htmlFor="catalog-pull-status" className="sr-only">
              {t("pulls.statusFilter")}
            </Label>
            <Select
              id="catalog-pull-status"
              value={pullStatus}
              options={["all", "open", "closed", "merged"].map((value) => ({
                value,
                label: t(
                  value === "all"
                    ? "pulls.allStatuses"
                    : `pulls.status_${value}`,
                ),
              }))}
              onValueChange={(value) =>
                setParams((current) => {
                  const next = new URLSearchParams(current);
                  if (value === "all") next.delete("pull_status");
                  else next.set("pull_status", value);
                  next.delete("pull_offset");
                  return next;
                })
              }
            />
          </div>
          <div
            ref={pullListRef}
            className="flex flex-col gap-3"
            style={{ height: pullListHeight }}
          >
            <div
              data-page-viewport
              className={
                pulls.navigation.mobile
                  ? undefined
                  : "min-h-0 flex-1 overflow-auto"
              }
            >
              {pulls.pending ? (
                <LoadingState message="Загружаем PR…" />
              ) : pulls.error ? (
                <Notice role="alert" tone="danger" appearance="inline">
                  PR недоступны.
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={pulls.retry}
                  >
                    {t("common.retry")}
                  </Button>
                </Notice>
              ) : pulls.items.length === 0 ? (
                <EmptyState
                  message={t(
                    pullSearch || pullStatus !== "all"
                      ? "pulls.noMatches"
                      : "pulls.empty",
                  )}
                />
              ) : (
                <ResourceList asChild>
                  <ul data-page-rows>
                    {pulls.items.map((pr) => (
                      <ResourceListRow asChild key={pr.id}>
                        <li>
                          <TextLink asChild>
                            <Link
                              className="block"
                              to={repositoryHref(
                                `/catalog/repositories/${id}/pulls/${pr.number}${intent}`,
                              )}
                            >
                              #{pr.number} {pr.title}
                            </Link>
                          </TextLink>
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
                              {t(`pulls.status_${pr.status}`)}
                            </Badge>
                            <ResourceListDescription>
                              <code className="break-all">
                                {pr.source_branch} → {pr.target_branch}
                              </code>
                            </ResourceListDescription>
                            <ResourceListDescription>
                              <ActorPresentation name={pr.created_by} subject={pr.creator_avatar_subject} /> ·{" "}
                              {new Date(pr.created_at).toLocaleDateString(
                                "ru-RU",
                              )}
                            </ResourceListDescription>
                          </div>
                          {repo.state === "active" && !repo.availability && (
                            <PullRequestActions
                              repositoryId={id!}
                              pullRequest={pr}
                              compact
                            />
                          )}
                        </li>
                      </ResourceListRow>
                    ))}
                  </ul>
                </ResourceList>
              )}
            </div>
            {pulls.first && pulls.items.length > 0 && (
              <AdaptivePageNavigation
                className="shrink-0"
                label={t("pulls.pages")}
                {...pulls.navigation}
                summary={t("pulls.shown", {
                  count: pulls.items.length,
                  total: pulls.total,
                })}
                nextLabel={t("pulls.next")}
                previousLabel={t("pulls.previous")}
              />
            )}
          </div>
        </section>
      )}
      {repo.state === "active" &&
        !repo.availability &&
        repo.kind === "hosted" && (
          <Dialog
            open={showPullForm}
            onOpenChange={(open) => {
              if (pullPending) return;
              if (open) setShowPullForm(true);
              else closePullForm();
            }}
          >
            <DialogContent aria-describedby={undefined}>
              <DialogTitle>Создать PR</DialogTitle>
              {showPullForm && (
                <CreatePullRequestForm
                  repo={repo.public_name}
                  repositoryId={id!}
                  initialSource={proposal}
                  initialTarget={target}
                  onClose={() => closePullForm()}
                  onCreated={() => closePullForm(true)}
                  onPendingChange={setPullPending}
                />
              )}
            </DialogContent>
          </Dialog>
        )}
    </div>
  );
}
