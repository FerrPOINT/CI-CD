import { readConfiguration } from "@/api/delivery-configurations";
import { useQuery } from "@tanstack/react-query";
import { useSearchParams } from "react-router";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  ResourceListDescription,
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
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  usePlatformServices,
  Notice,
  LoadingState,
  PaginatedResults,
  ListFilterPreference,
  type ApplyListFilters,
} from "@pdlc/ui/ui";
import { type NamespaceLocation, transportViewSelection, useViewSearch, withNamespaceLocation } from "@pdlc/ui/lib";
import type { components } from "@/api/schema";
import { api, ApiError } from "@/api/client";
import { useOffsetResults } from "@/shared/lib/offset-results";
import { workspaceKey, workspacePath } from "@/api/workspaces";
import { projectViewPath } from "@/shared/lib/project-view";
import { trackerIssueUrl } from "@/shared/lib/tracker-issue-url";
import { executionBoundary } from "@/api/execution-filters";
import {
  executionFilterKeys,
  ExecutionFilterForm,
  readExecutionFilters,
  selectedResourceKey,
} from "./execution-filters";

type Execution = components["schemas"]["ExecutionRow"];

function statusTone(status: string) {
  if (status === "success") return "success";
  if (status === "failed") return "danger";
  return ["running", "queued", "pending"].includes(status) ? "warning" : "muted";
}

function elapsedSeconds(row: Execution) {
  if (!row.started_at || !row.finished_at) return undefined;
  return Math.max(0, Math.round((Date.parse(row.finished_at) - Date.parse(row.started_at)) / 1000));
}

type ExecutionListProps = {
  namespace?: NamespaceLocation;
  deployment?: boolean;
  preview?: boolean;
  projectView?: string;
  project?: string | null;
  projectPipelines?: boolean;
};

const isResourceId = (value: string) => /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i.test(value);
const isDate = (value: string) => Number.isFinite(Date.parse(value));
const executionPreferences = {
  repository_id: isResourceId,
  configuration_id: isResourceId,
  status: (value: string) => /^(queued|pending|running|success|failed|canceled)$/.test(value),
  since: isDate,
  until: isDate,
};
const deploymentPreferences = {
  ...executionPreferences,
  environment_id: isResourceId,
  approval_state: (value: string) => /^(pending|approved|rejected|not_required)$/.test(value),
};

export function ExecutionList(props: ExecutionListProps) {
  if (props.preview || !props.namespace) return <ExecutionResults {...props} />;

  return (
    <ListFilterPreference
      fields={props.deployment ? deploymentPreferences : executionPreferences}
      explicit={["offset", "git_ref", "history"]}
      context={`${props.deployment ? "deployments" : "pipelines"}:${props.project ?? ""}`}
    >
      {(applyFilters) => <ExecutionResults {...props} applyFilters={applyFilters} />}
    </ListFilterPreference>
  );
}

function ExecutionResults({
  namespace,
  deployment = false,
  preview = false,
  projectView,
  project = null,
  projectPipelines = false,
  applyFilters,
}: ExecutionListProps & { applyFilters?: ApplyListFilters }) {
  const { t } = useTranslation();
  const [params, setParams] = useSearchParams();
  const headerView = useViewSearch();
  const view = projectView ?? headerView;
  const [filtersOpen, setFiltersOpen] = useState(false);
  const latest = projectPipelines && params.get("history") !== "1";
  const applied = readExecutionFilters(
    preview ? new URLSearchParams() : params,
  );
  const activeKeys = executionFilterKeys.filter((key) => applied[key]);
  const requestedOffset = Number(params.get("offset"));
  const offset =
    preview || !Number.isSafeInteger(requestedOffset)
      ? 0
      : Math.max(0, requestedOffset);
  const query = new URLSearchParams();
  if (latest) query.set("latest", "true");
  for (const key of executionFilterKeys)
    if (applied[key])
      query.set(
        key,
        ["since", "until"].includes(key)
          ? executionBoundary(applied[key], key === "until")
          : applied[key],
      );
  const path = namespace
    ? `/workspace-spaces/${workspaceKey(namespace)}/${deployment ? "deployments" : "pipelines"}`
    : "/workspace-pipelines";
  const list = useOffsetResults({
    key: ["executions", namespace?.registry_instance_id, namespace?.namespace_id, deployment, query.toString(), view, preview],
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
      view,
    ],
    enabled: list.first?.total === 0 && !activeKeys.length,
    queryFn: ({ signal }) => {
      const scope = namespace
        ? `&registry_instance_id=${namespace.registry_instance_id}&namespace_id=${namespace.namespace_id}`
        : "";
      return api<components["schemas"]["ConfigPage"]>(
        transportViewSelection(`/delivery-configurations?limit=1&managed=true${scope}`, view),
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
  const apply = applyFilters ?? setParams;
  function reset() {
    apply((current) => {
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
          namespace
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
          className={!namespace ? "[&_.base-page-actions]:w-auto!" : undefined}
          title={deployment ? "История выкладок" : projectPipelines ? (latest ? "Последние запуски" : "История запусков") : "Пайплайны"}
          context={projectPipelines
            ? latest
              ? "По одному запуску на CI-конфигурацию. Откройте запуск, чтобы посмотреть шаги, результаты и журналы."
              : "Все запуски сборок, проверок и других шагов CI по выбранным фильтрам."
            : undefined}
          actions={
            <>
              {projectPipelines && (
                <Button type="button" variant="outline" onClick={() => setParams((current) => {
                  const next = new URLSearchParams(current);
                  if (latest) next.set("history", "1");
                  else next.delete("history");
                  next.delete("offset");
                  return next;
                })}>
                  {latest ? "Все запуски" : "Последние по конфигурациям"}
                </Button>
              )}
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
            deployment={deployment}
            onCancel={() => setFiltersOpen(false)}
            onApply={(draft) => {
              apply((current) => {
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
      <PaginatedResults ref={list.ref} height={preview ? undefined : list.minHeight} card={!namespace}
        navigation={!preview && list.first && list.total > list.size ? {
          ...list.navigation,
          label: deployment ? "Страницы деплоев" : "Страницы пайплайнов",
          summary: `Найдено ${list.total}`,
        } : undefined}>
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
            {!!list.items.length && (!deployment && !preview ? (
              <PipelineTable rows={list.items} view={headerView} project={project} statusLabel={statusLabel} compact={!projectPipelines} />
            ) : (
              <ResourceList asChild variant="bordered" density="comfortable">
                <ul data-page-rows={!preview || undefined}>
                  {list.items.map((row) => {
                    const target = deployment
                      ? `/delivery-configs/${row.configuration_id}/environments?environment_id=${row.environment_id}&deployment_id=${row.id}`
                      : `/pipelines/${row.pipeline_id ?? row.id}`;
                    const seconds = elapsedSeconds(row);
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
                                {deployment ? "Деплой" : "Пайплайн"} #{row.id.slice(0, 8)}
                              </Link>
                            </TextLink>
                            <div className="mt-1 flex flex-wrap gap-x-2 text-sm">
                              <TextLink asChild>
                                <Link
                                  to={withNamespaceLocation(
                                    projectViewPath(`/catalog/repositories/${row.repository_id}`, headerView, project),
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
                                        projectViewPath(
                                          `/catalog/repositories/${row.repository_id}?tab=files&ref=${encodeURIComponent(row.commit_sha)}`,
                                          headerView, project,
                                        ),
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
                            <Badge tone={statusTone(row.status)}>{statusLabel(row.status)}</Badge>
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
            ))}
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
      </PaginatedResults>
    </section>
  );
}

const launchDate = new Intl.DateTimeFormat("ru", { dateStyle: "medium", timeStyle: "short" });

function PipelineTable({ rows, view, project, statusLabel, compact }: {
  rows: Execution[];
  view: string;
  project: string | null;
  statusLabel: (status: string) => string;
  compact: boolean;
}) {
  const { services } = usePlatformServices();
  const trackerUrl = services.find((service) => service.key === "task-tracker")?.ui_url;
  const detailColumn = compact ? "hidden md:table-cell" : undefined;
  return (
    <Table aria-label="Запуски пайплайнов" className={compact
      ? "w-full table-fixed md:table-auto [--base-control-padding-block:0.375rem] max-md:[--base-control-padding-inline:0.5rem]"
      : "min-w-[42rem]"}>
      <TableHeader>
        <TableRow>
          <TableHead scope="col" className={compact ? "max-md:w-[46%]" : undefined}>Пайплайн</TableHead>
          <TableHead scope="col" className={detailColumn}>Задача</TableHead>
          <TableHead scope="col" className={detailColumn}>Ветка и коммит</TableHead>
          <TableHead scope="col" className={compact ? "max-md:w-[27%]" : undefined}>Запуск</TableHead>
          <TableHead scope="col">Результат</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody data-page-rows>
        {rows.map((row) => {
          const seconds = elapsedSeconds(row);
          const repository = `/catalog/repositories/${row.repository_id}`;
          const repositoryHref = (suffix = "") =>
            withNamespaceLocation(projectViewPath(repository + suffix, view, project), row.namespace);
          return (
            <TableRow key={row.id}>
              <TableCell>
                <TextLink asChild>
                  <Link className={compact ? "block truncate font-semibold" : "font-semibold"}
                    title={row.configuration_name}
                    to={withNamespaceLocation(`/pipelines/${row.pipeline_id ?? row.id}`, row.namespace)}>
                    {row.configuration_name}
                  </Link>
                </TextLink>
                <p className={compact ? "truncate text-sm" : "break-all text-sm"} title={row.repository_name}>
                  <TextLink asChild><Link to={repositoryHref()}>{row.repository_name}</Link></TextLink>
                </p>
                {!compact && !!row.stages?.length && <p className="line-clamp-1 text-sm text-text-muted" title={row.stages.join(" → ")}>{row.stages.join(" → ")}</p>}
              </TableCell>
              <TableCell className={detailColumn}>
                {row.tasks?.length ? (
                  <ul className="space-y-1">
                    {row.tasks.map(({ task, task_key }) => (
                      <li key={`${task.tracker_instance_id}:${task.task_id}`}>
                        {trackerUrl
                          ? <TextLink href={withNamespaceLocation(trackerIssueUrl(trackerUrl, task.task_id), row.namespace, view)}>
                              {task_key ?? "Открыть задачу"}
                            </TextLink>
                          : <span>{task_key ?? task.task_id}</span>}
                      </li>
                    ))}
                  </ul>
                ) : <span aria-label="Задача не привязана" className="text-text-muted">—</span>}
              </TableCell>
              <TableCell className={detailColumn}>
                <p className="break-all">{row.git_ref}</p>
                {row.commit_sha && (
                  <TextLink asChild>
                    <Link className="font-mono" to={repositoryHref(`?tab=files&ref=${encodeURIComponent(row.commit_sha)}`)}>
                      {row.commit_sha.slice(0, 8)}
                    </Link>
                  </TextLink>
                )}
              </TableCell>
              <TableCell>
                <time dateTime={row.created_at} className={compact ? "block text-xs md:whitespace-nowrap md:text-sm" : "whitespace-nowrap"}>
                  {launchDate.format(new Date(row.created_at))}
                </time>
                {seconds !== undefined && <p className="text-sm text-text-muted">{seconds} с</p>}
              </TableCell>
              <TableCell><Badge tone={statusTone(row.status)}>{statusLabel(row.status)}</Badge></TableCell>
            </TableRow>
          );
        })}
      </TableBody>
    </Table>
  );
}
