import { readConfiguration } from "@/api/delivery-configurations";
import { useQuery } from "@tanstack/react-query";
import { useSearchParams } from "react-router";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  ResourceListDescription,
  AdaptivePageNavigation,
  TextLink,
  EmptyState,
  Badge,
  SectionHeader,
  Button,
  NamespaceLink as Link,
  Dialog,
  DialogContent,
  DialogTitle,
  DialogDescription,
  ResourceList,
  ResourceListRow,
  Notice,
  LoadingState,
} from "@pdlc/ui/ui";
import { type NamespaceLocation, transportViewSelection, useViewSearch, withNamespaceLocation } from "@pdlc/ui/lib";
import type { components } from "@/api/schema";
import { api, ApiError } from "@/api/client";
import { useOffsetResults } from "@/shared/lib/offset-results";
import { workspaceKey, workspacePath } from "@/api/workspaces";
import { projectViewPath } from "@/shared/lib/project-view";
import { executionBoundary } from "@/api/execution-filters";
import {
  executionFilterKeys,
  ExecutionFilterForm,
  readExecutionFilters,
  selectedResourceKey,
} from "./execution-filters";

export function ExecutionList({
  namespace,
  repositoryId,
  deployment = false,
  preview = false,
  projectView,
  project = null,
}: {
  namespace?: NamespaceLocation;
  repositoryId?: string;
  deployment?: boolean;
  preview?: boolean;
  projectView?: string;
  project?: string | null;
}) {
  const { t } = useTranslation();
  const [params, setParams] = useSearchParams();
  const headerView = useViewSearch();
  const view = projectView ?? headerView;
  const [filtersOpen, setFiltersOpen] = useState(false);
  const applied = readExecutionFilters(
    preview ? new URLSearchParams() : params,
  );
  const activeKeys = executionFilterKeys.filter(
    (key) => applied[key] && !(repositoryId && key === "repository_id"),
  );
  const requestedOffset = Number(params.get("offset"));
  const offset =
    preview || !Number.isSafeInteger(requestedOffset)
      ? 0
      : Math.max(0, requestedOffset);
  const query = new URLSearchParams();
  for (const key of executionFilterKeys)
    if (applied[key])
      query.set(
        key,
        ["since", "until"].includes(key)
          ? executionBoundary(applied[key], key === "until")
          : applied[key],
      );
  const path = repositoryId
    ? `/catalog/repositories/${repositoryId}/${deployment ? "deployments" : "pipelines"}`
    : namespace
      ? `/workspace-spaces/${workspaceKey(namespace)}/${deployment ? "deployments" : "pipelines"}`
      : "/workspace-pipelines";
  const { ref: resultsRef, minHeight, ...list } = useOffsetResults({
    key: ["executions", namespace?.registry_instance_id, namespace?.namespace_id, repositoryId, deployment, query.toString(), view, preview],
    anchor: offset,
    rowHeight: 76,
    rowLimit: preview ? 5 : 100,
    load: (limit, offset, signal) => {
      const page = new URLSearchParams(query);
      page.set("limit", String(limit));
      page.set("offset", String(offset));
      return api<components["schemas"]["ExecutionPage"]>(
        transportViewSelection(path + "?" + page.toString(), view), { signal },
      );
    },
    retainOnRefreshFailure: !view,
    isActive: (row) => ["queued", "running", "pending"].includes(row.status),
    onOffsetChange: (offset, replace) => setParams((current) => {
      const next = new URLSearchParams(current);
      if (offset) next.set("offset", String(offset));
      else next.delete("offset");
      return next;
    }, { replace }),
  });
  const emptyConfigurations = useQuery({
    queryKey: [
      "execution-empty-configurations",
      namespace?.registry_instance_id,
      namespace?.namespace_id,
      repositoryId,
      view,
    ],
    enabled: list.first?.total === 0 && !activeKeys.length,
    queryFn: ({ signal }) => {
      const scope = namespace
        ? `&registry_instance_id=${namespace.registry_instance_id}&namespace_id=${namespace.namespace_id}`
        : "";
      return api<components["schemas"]["ConfigPage"]>(
        transportViewSelection(`${repositoryId ? `/catalog/repositories/${repositoryId}/delivery-configs` : "/delivery-configurations"}?limit=1&managed=true${scope}`, view),
        { signal },
      );
    },
  });
  const selectedRepository = useQuery({
    queryKey: selectedResourceKey(
      "repository",
      namespace,
      applied.repository_id,
    ),
    enabled: !!applied.repository_id,
    queryFn: ({ signal }) =>
      api<components["schemas"]["CatalogRepository"]>(
        `/catalog/repositories/${applied.repository_id}`,
        { signal },
      ).then((item) => item.public_name),
  });
  const selectedConfiguration = useQuery({
    queryKey: selectedResourceKey(
      "configuration",
      namespace,
      applied.configuration_id,
    ),
    enabled: !!applied.configuration_id,
    queryFn: ({ signal }) =>
      readConfiguration(applied.configuration_id!, signal).then(
        (item) =>
          `${item.name}${item.repository_name ? ` · ${item.repository_name}` : ""}`,
      ),
  });
  const display = list.first;
  const statusLabel = (status: string) =>
    t(
      deployment
        ? `deployments.status${status[0].toUpperCase()}${status.slice(1)}`
        : `pipelines.${status}`,
      { defaultValue: status },
    );
  const approvalLabel = (state: string) =>
    ({
      pending: "Ожидает подтверждения",
      approved: "Подтверждено",
      rejected: "Отклонено",
      not_required: "Не требуется",
    })[state] ?? state;
  function reset() {
    setParams((current) => {
      const next = new URLSearchParams(current);
      executionFilterKeys.forEach((key) => next.delete(key));
      next.delete("offset");
      return next;
    });
  }
  const emptyAction = activeKeys.length ? (
    <Button type="button" variant="outline" onClick={reset}>
      Сбросить фильтры
    </Button>
  ) : (
    <Button asChild variant="link">
      <Link
        to={
          repositoryId
            ? `/catalog/repositories/${repositoryId}?tab=configurations`
            : namespace
              ? projectViewPath(workspacePath(namespace, "repositories"), headerView, project)
              : "/repositories"
        }
      >
        Открыть репозитории и CI-конфигурации
      </Link>
    </Button>
  );
  const denied = list.error instanceof ApiError && [401, 403].includes(list.error.status);
  const errorMessage = denied
    ? "Нет доступа к этому списку."
    : list.error?.message === "invalid_execution_period"
      ? "Дата начала позже даты окончания. Измените период."
      : list.error?.message?.includes("mismatch")
        ? "Выбранные ресурсы не соответствуют проекту. Измените фильтры."
        : "Не удалось загрузить список. Повторите запрос.";
  return (
    <section
      className="min-w-0 space-y-4"
      aria-label={deployment ? "Список деплоев" : "Список пайплайнов"}
      aria-busy={list.navigation.pending || undefined}
    >
      {!preview && (
        <SectionHeader
          title={<>{deployment ? "Деплои" : "Пайплайны"}</>}
          actions={
            <>
              <Button
                type="button"
                variant="outline"
                onClick={() => setFiltersOpen(true)}
              >
                Фильтры{activeKeys.length ? ` (${activeKeys.length})` : ""}
              </Button>
              <Button
                type="button"
                variant="outline"
                disabled={list.navigation.pending}
                onClick={list.retry}
              >
                Обновить
              </Button>
            </>
          }
        />
      )}
      {!!activeKeys.length && (
        <div className="flex flex-wrap items-center gap-2 text-sm">
          {activeKeys.map((key) => (
            <Badge key={key}>
              {key === "repository_id"
                ? (selectedRepository.data ?? "Репозиторий недоступен")
                : key === "configuration_id"
                  ? (selectedConfiguration.data ?? "Конфигурация недоступна")
                  : key === "status"
                    ? statusLabel(applied[key])
                    : key === "approval_state"
                      ? approvalLabel(applied[key])
                      : key === "environment_id"
                        ? "Выбрано окружение"
                        : `${({ git_ref: "Git", since: "С", until: "По" } as Record<string, string>)[key]}: ${applied[key]}`}
            </Badge>
          ))}
          <Button type="button" variant="ghost" onClick={reset}>
            Сбросить
          </Button>
        </div>
      )}
      <Dialog open={filtersOpen} onOpenChange={setFiltersOpen}>
        <DialogContent className="max-w-2xl">
          <DialogTitle>
            Фильтры {deployment ? "деплоев" : "пайплайнов"}
          </DialogTitle>
          <DialogDescription>
            Изменения применяются после нажатия «Применить».
          </DialogDescription>
          <ExecutionFilterForm
            view={view}
            key={params.toString()}
            params={params}
            namespace={namespace}
            repositoryId={repositoryId}
            deployment={deployment}
            onCancel={() => setFiltersOpen(false)}
            onApply={(draft) => {
              setParams((current) => {
                const next = new URLSearchParams(current);
                executionFilterKeys.forEach((key) => {
                  if (draft[key].trim()) next.set(key, draft[key].trim());
                  else next.delete(key);
                });
                next.delete("offset");
                return next;
              });
              setFiltersOpen(false);
            }}
          />
        </DialogContent>
      </Dialog>
      <div ref={resultsRef} className="flex flex-col gap-3" style={{ height: preview ? undefined : minHeight }}>
      <div
        data-page-viewport={!preview || undefined}
        className={preview || list.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}
      >
      {(list.unavailable || list.refreshError) && (
        <Notice
          role="alert"

          tone="danger"
          appearance="panel"
          actions={
            <Button
              type="button"
              variant="outline"
              onClick={list.retry}
            >
              Повторить
            </Button>
          }
        >
          <p>
            {display
              ? "Не удалось обновить. Показаны последние загруженные данные."
              : errorMessage}
          </p>
        </Notice>
      )}
      {list.pending ? (
        <LoadingState message="Загружаем запуски…" />
      ) : (
        display && (
          <>
            {!!list.items.length && (
              <ResourceList asChild variant="bordered" density="comfortable">
                <ul data-page-rows={!preview || undefined}>
                  {list.items.map((row) => {
                    const target = deployment
                      ? `/delivery-configs/${row.configuration_id}/environments?environment_id=${row.environment_id}&deployment_id=${row.id}`
                      : `/pipelines/${row.pipeline_id ?? row.id}`;
                    const tone =
                      row.status === "success"
                        ? "success"
                        : row.status === "failed"
                          ? "danger"
                          : ["running", "queued", "pending"].includes(
                                row.status,
                              )
                            ? "warning"
                            : "muted";
                    const seconds =
                      row.started_at && row.finished_at
                        ? Math.max(
                            0,
                            Math.round(
                              (Date.parse(row.finished_at) -
                                Date.parse(row.started_at)) /
                                1000,
                            ),
                          )
                        : undefined;
                    return (
                      <ResourceListRow asChild key={row.id}>
                        <li className="flex min-w-0 flex-wrap items-start justify-between gap-3">
                          <div className="min-w-0 flex-1">
                            <TextLink asChild>
                              <Link
                                className="font-semibold"
                                to={withNamespaceLocation(
                                  target,
                                  row.namespace,
                                )}
                              >
                                {deployment ? "Деплой" : "Пайплайн"} #
                                {row.id.slice(0, 8)}
                              </Link>
                            </TextLink>
                            <div className="mt-1 flex flex-wrap gap-x-2 text-sm">
                              <TextLink asChild>
                                <Link
                                  to={withNamespaceLocation(
                                    `/catalog/repositories/${row.repository_id}`,
                                    row.namespace,
                                  )}
                                >
                                  {row.repository_name}
                                </Link>
                              </TextLink>
                              <span aria-hidden>·</span>
                              <TextLink asChild>
                                <Link
                                  to={withNamespaceLocation(
                                    `/delivery-configs/${row.configuration_id}/settings`,
                                    row.namespace,
                                  )}
                                >
                                  {row.configuration_name}
                                </Link>
                              </TextLink>
                            </div>
                            <ResourceListDescription asChild>
                              <p className="mt-1 break-words">
                                {row.git_ref} ·{" "}
                                <time dateTime={row.created_at}>
                                  {new Date(row.created_at).toLocaleString()}
                                </time>
                                {row.environment_name
                                  ? ` · ${row.environment_name}`
                                  : ""}
                                {seconds !== undefined ? ` · ${seconds} с` : ""}
                              </p>
                            </ResourceListDescription>
                            {row.commit_sha && (
                              <ResourceListDescription asChild className="mt-1">
                                <p>
                                  Коммит{" "}
                                  <TextLink asChild>
                                    <Link
                                      className="font-mono"
                                      to={withNamespaceLocation(
                                        `/catalog/repositories/${row.repository_id}?tab=files&ref=${encodeURIComponent(row.commit_sha)}`,
                                        row.namespace,
                                      )}
                                    >
                                      {row.commit_sha.slice(0, 8)}
                                    </Link>
                                  </TextLink>
                                </p>
                              </ResourceListDescription>
                            )}
                          </div>
                          <div className="flex flex-wrap items-center gap-2">
                            <Badge tone={tone}>{statusLabel(row.status)}</Badge>
                            {row.approval_state && (
                              <ResourceListDescription asChild>
                                <span>{approvalLabel(row.approval_state)}</span>
                              </ResourceListDescription>
                            )}
                            <Button asChild variant="link">
                              <Link
                                to={withNamespaceLocation(
                                  target,
                                  row.namespace,
                                )}
                              >
                                Открыть
                              </Link>
                            </Button>
                            {deployment && row.pipeline_id && (
                              <Button asChild variant="link">
                                <Link
                                  to={withNamespaceLocation(
                                    `/pipelines/${row.pipeline_id}`,
                                    row.namespace,
                                  )}
                                >
                                  Пайплайн
                                </Link>
                              </Button>
                            )}
                          </div>
                        </li>
                      </ResourceListRow>
                    );
                  })}
                </ul>
              </ResourceList>
            )}
            {!list.items.length && (
              <EmptyState
                message={
                  activeKeys.length
                    ? "По выбранным фильтрам ничего не найдено."
                    : emptyConfigurations.data?.total === 0
                      ? "Нет CI-конфигураций."
                      : `${deployment ? "Деплоев" : "Пайплайнов"} пока нет.`
                }
                description={
                  activeKeys.length
                    ? "Измените условия или сбросьте фильтры."
                    : emptyConfigurations.data?.total === 0
                      ? "Создайте CI-конфигурацию в репозитории."
                      : "Запустите настроенную CI-конфигурацию в репозитории."
                }
                action={!preview ? emptyAction : undefined}
              />
            )}
          </>
        )
      )}
      </div>
      {!preview && display && (list.total > 0 || list.navigation.mobile) && (
        <AdaptivePageNavigation
          className="shrink-0"
          {...list.navigation}
          compact
          summary={`Найдено ${list.total}`}
          label={deployment ? "Страницы деплоев" : "Страницы пайплайнов"}
          previousLabel="Назад"
          nextLabel="Далее"
        />
      )}
      </div>
    </section>
  );
}
