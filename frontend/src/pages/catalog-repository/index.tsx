import { useApplicationAccess } from "@pdlc/ui/auth";
import {
  AdaptivePageNavigation,
  EmptyState,
  CardContent,
  Card,
  PageHeader,
  SectionHeader,
  CopyButton,
  LoadingState,
  NamespaceLink as Link,
  Button,
  Input,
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
import { useCallback, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { useParams, useSearchParams } from "react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";

import { withNamespaceLocation } from "@pdlc/ui/lib";
import { api } from "@/api/client";
import { RepositoryConfigurations } from "@/widgets/repository-configurations";
import { RepositoryBrowserPage } from "@/features/repository-browser";
import { RepositorySyncPage } from "@/features/repository-sync";
import { useWorkspace, workspaceDeliveryPath, workspaceKey, workspacePath } from "@/api/workspaces";
import type { ResourcePage } from "@/api/types";
import { useOffsetResults } from "@/shared/lib/offset-results";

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
  const [busy, setBusy] = useState(false);
  const [showPullForm, setShowPullForm] = useState(false);
  const tab = params.get("tab") ?? "git";
  function tabLocation(nextTab: string) {
    const next = new URLSearchParams(params);
    next.set("tab", nextTab);
    if (nextTab !== "sync")
      for (const key of ["connection_id", "sync_tab", "run_id", "runs_offset", "refs_offset", "search", "provider", "state", "offset"])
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
  const context = readProjectView(params.toString(), namespace ? workspaceKey(namespace) : undefined);
  const projectId = context.ok ? context.project : null;
  const project = useWorkspace(context.ok ? namespace : null, projectId);
  const rawPullOffset = Number(params.get("pull_offset"));
  const pullOffset = Number.isSafeInteger(rawPullOffset) && rawPullOffset >= 0 && rawPullOffset <= 0xffffffff
    ? rawPullOffset
    : 0;
  const changePullOffset = useCallback((offset: number, replace = false) => {
    setParams((current) => {
      const next = new URLSearchParams(current);
      if (offset) next.set("pull_offset", String(offset));
      else next.delete("pull_offset");
      return next;
    }, { replace });
  }, [setParams]);
  const { ref: pullListRef, minHeight: pullListHeight, ...pulls } = useOffsetResults({
    key: ["catalog-pulls", ref?.registry_instance_id, ref?.namespace_id, id],
    anchor: pullOffset,
    enabled: repo?.kind === "hosted" && repo.ready && tab === "git",
    rowHeight: 44,
    load: (limit, offset, signal) => {
      const query = new URLSearchParams({ limit: String(limit), offset: String(offset) });
      return api<ResourcePage<components["schemas"]["PullRequest"]>>(
        `/catalog/repositories/${encodeURIComponent(id!)}/pulls?${query}`, { signal },
      );
    },
    onOffsetChange: changePullOffset,
  });
  async function createPull(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = event.currentTarget;
    const data = new FormData(form);
    setBusy(true);
    setError(undefined);
    try {
      await api(`/catalog/repositories/${id}/pulls`, {
        method: "POST",
        body: JSON.stringify({
          title: data.get("title"),
          source_branch: data.get("source_branch"),
          target_branch: data.get("target_branch"),
          description: "",
        }),
      });
      changePullOffset(0, true);
      await cache.invalidateQueries({
        queryKey: [
          "catalog-pulls",
          ref?.registry_instance_id,
          ref?.namespace_id,
          id,
        ],
      });
      form.reset();
      setShowPullForm(false);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Не удалось создать PR");
    } finally {
      setBusy(false);
    }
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
    withNamespaceLocation(projectViewPath(path, params.toString(), projectId), repo.namespace ?? null);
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
        actions={repo.namespace && (
          <Button asChild size="sm" variant="outline">
            <Link to={repositoryHref(workspaceDeliveryPath(repo.namespace, "pipelines", { repository_id: repo.id }))}>CI/CD</Link>
          </Button>
        )}
      />
      <SectionNavigation aria-label="Разделы репозитория">
        {[
          ["git", "Git / PR"],
          ...(repo.kind === "hosted" ? [["files", "Файлы и история"]] : []),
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
      {!["git", "files", "sync", "configurations"].includes(
        tab,
      ) && <ErrorState message="Раздел репозитория не найден." />}
      {tab === "files" && repo.kind === "external" && (
        <Notice role="status" tone="neutral" appearance="inline">
          Файлы внешнего репозитория доступны у Git-провайдера.
        </Notice>
      )}
      {tab === "files" &&
        repo.kind === "hosted" &&
        repo.storage_name &&
        (repo.availability ? (
          <ErrorState message="Git-хранилище недоступно." />
        ) : (
          <RepositoryBrowserPage repositoryName={repo.public_name} embedded />
        ))}
      {tab === "sync" && (
        canSync ? (
          <RepositorySyncPage namespace={repo.namespace ?? null} projectView={context.project ? context.view : undefined} />
        ) : <ErrorState message="Синхронизации репозитория недоступны." />
      )}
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
      <div hidden={tab !== "git"} className="space-y-5">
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
        {repo.kind === "hosted" && (
          <section className="space-y-3">
            <SectionHeader
              title={<>Pull requests</>}
              actions={
                <>
                  {repo.state === "active" && !repo.availability && (
                    <Button type="button" onClick={() => setShowPullForm(true)}>
                      Создать PR
                    </Button>
                  )}
                </>
              }
            />
            <div ref={pullListRef} className="flex flex-col gap-3" style={{ height: pullListHeight }}>
              <div data-page-viewport className={pulls.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}>
                {pulls.pending ? (
                  <LoadingState message="Загружаем PR…" />
                ) : pulls.error ? (
                  <Notice role="alert" tone="danger" appearance="inline">
                    PR недоступны.
                    <Button type="button" variant="outline" size="sm" onClick={pulls.retry}>{t("common.retry")}</Button>
                  </Notice>
                ) : pulls.items.length === 0 ? (
                  <EmptyState message="PR пока нет." />
                ) : (
                  <ResourceList asChild>
                    <ul data-page-rows>
                      {pulls.items.map((pr) => (
                        <ResourceListRow asChild key={pr.id}>
                          <li>
                            <TextLink asChild>
                              <Link
                                className="block"
                                to={withNamespaceLocation(
                                  `/catalog/repositories/${id}/pulls/${pr.number}${intent}`, ref,
                                )}
                              >
                                #{pr.number} {pr.title} ·{" "}
                                {{ open: "Открыт", closed: "Закрыт", merged: "Слит" }[pr.status] ?? pr.status}
                              </Link>
                            </TextLink>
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
                if (!busy) setShowPullForm(open);
              }}
            >
              <DialogContent aria-describedby={undefined}>
                <DialogTitle>Создать PR</DialogTitle>
                <Card asChild className="max-w-xl">
                  <form onSubmit={createPull}>
                    <CardContent className="space-y-3">
                      <Label htmlFor="pr-title">Название</Label>
                      <Input id="pr-title" name="title" required />
                      <Label htmlFor="pr-source">Исходная ветка</Label>
                      <Input id="pr-source" name="source_branch" required />
                      <Label htmlFor="pr-target">Целевая ветка</Label>
                      <Input
                        id="pr-target"
                        name="target_branch"
                        defaultValue="main"
                        required
                      />
                      <Button disabled={busy}>Создать PR</Button>
                    </CardContent>
                  </form>
                </Card>
              </DialogContent>
            </Dialog>
          )}
      </div>
    </div>
  );
}
