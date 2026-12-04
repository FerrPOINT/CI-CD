import { useEffect, useRef, useState, type FormEvent } from "react";
import { useSearchParams } from "react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ActionGroup,
  DescriptionItem,
  AdaptivePageNavigation,
  SectionHeader,
  TextLink,
  Button,
  Card,
  CardContent,
  CardTitle,
  ErrorState,
  Input,
  Label,
  LoadingState,
  Notice,
  SearchableSelect,
  Select,
  NamespaceLink as Link,
  usePlatformServices,
} from "@pdlc/ui/ui";
import { readViewSelection, transportViewSelection, useViewSearch, type NamespaceLocation } from "@pdlc/ui/lib";
import { ApiError } from "@/api/client";
import { projectReference } from "@/api/view-catalog";
import {
  developmentWorkspaces as service,
  developmentWorkspaceKeys as keys,
  type WorkspaceCommand,
  type OperationRequest,
  type RegisterWorkspace,
  type WorkspaceTrackerProject,
} from "@/api/development-workspaces";
import { useOffsetResults } from "@/shared/lib/offset-results";

const stateNames: Record<string, string> = {
  unprepared: "Не подготовлено",
  prepared: "Подготовлено",
  degraded: "Требует внимания",
  unknown: "Неизвестно",
  stopped: "Выключено",
  starting: "Включается",
  running: "Работает",
  stopping: "Выключается",
  queued: "В очереди",
  succeeded: "Успешно",
  failed: "Ошибка",
};
const stateName = (value: string) => stateNames[value] ?? value;
const message = (error: unknown) =>
  error instanceof ApiError && error.kind === "network"
    ? "Сервер недоступен. Результат отправленной операции нужно прочитать по исходному ключу."
    : error instanceof Error
      ? error.message
      : "Действие не выполнено";
const object = (value: unknown): Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
const records = (value: unknown) =>
  Array.isArray(value) ? value.map(object) : [];
const active = (state?: string) =>
  !!state && ["queued", "running", "unknown"].includes(state);

export function DevelopmentWorkspacesPage({ namespace: ref, projectView }: {
  namespace: NamespaceLocation;
  projectView?: string;
}) {
  const [params, setParams] = useSearchParams();
  const headerView = useViewSearch();
  const view = projectView ?? headerView;
  const selection = readViewSelection(view);
  const selectedProjects = selection.ok ? selection.selection.projects : [];
  const projects = new URLSearchParams(view).get("view_projects");
  const projectFilter = projects === null ? "" : `&${new URLSearchParams({ view_projects: projects })}`;
  const project = params.get("workspace_configuration") ?? "";
  const selected = params.get("development_workspace") ?? "";
  const offset = Math.max(
    0,
    Number(params.get("development_workspace_offset")) || 0,
  );
  const [search, setSearch] = useState("");
  const [configOffset, setConfigOffset] = useState(0);
  const configurations = useQuery({
    queryKey: keys.configurations(ref, search, configOffset, view),
    queryFn: ({ signal }) =>
      service.configurations(ref, search, configOffset, view, signal),
  });
  const onlyConfigurationId =
    !search &&
    configOffset === 0 &&
    configurations.isSuccess &&
    configurations.data.total === 1
      ? configurations.data.items[0]?.id
      : undefined;
  useEffect(() => {
    if (!project && onlyConfigurationId) {
      setParams(
        (current) => {
          const next = new URLSearchParams(current);
          next.set("workspace_configuration", onlyConfigurationId);
          return next;
        },
        { replace: true },
      );
    }
  }, [onlyConfigurationId, project, setParams]);
  const configuration = useQuery({
    queryKey: keys.configuration(project),
    enabled: !!project,
    queryFn: ({ signal }) => service.configuration(project, signal),
    retry: false,
  });
  const repositoryId = configuration.data?.repository_id ?? "";
  const repository = useQuery({
    queryKey: keys.repository(repositoryId),
    enabled: !!repositoryId,
    queryFn: ({ signal }) => service.repository(repositoryId, signal),
    retry: false,
  });
  const correctProject =
    selection.ok &&
    selectedProjects?.length !== 0 &&
    !configuration.isError &&
    !repository.isError &&
    repository.data?.namespace?.namespace_id === ref.namespace_id &&
    repository.data?.namespace?.registry_instance_id ===
      ref.registry_instance_id;
  const {
    ref: listRef,
    minHeight,
    ...list
  } = useOffsetResults({
    key: keys.list(project, projectFilter),
    anchor: offset,
    rowHeight: 171,
    enabled: !!project && correctProject,
    load: (limit, at, signal) => service.list(project, limit, at, projectFilter, signal),
    refetchInterval: 10000,
    onOffsetChange: (value, replace) =>
      select("development_workspace_offset", value ? String(value) : "", replace),
  });
  function select(key: string, value: string, replace = false) {
    setParams((current) => {
      const next = new URLSearchParams(current);
      if (value) next.set(key, value);
      else next.delete(key);
      if (key === "workspace_configuration") {
        next.delete("development_workspace");
        next.delete("development_workspace_offset");
      }
      return next;
    }, { replace });
  }
  return (
    <section className="space-y-5" aria-label="Рабочие окружения">
      <SectionHeader
        title="Рабочие окружения"
        context="Здесь можно открыть workspace и перейти к списку стендов проекта."
      />
      <SearchableSelect
        label="Конфигурация проекта"
        placeholder="Выберите конфигурацию"
        value={project}
        selectedLabel={
          (correctProject ? configuration.data?.name : undefined) ??
          configurations.data?.items.find((item) => item.id === project)?.name
        }
        options={(configurations.data?.items ?? []).map((item) => ({
          value: item.id,
          label: `${item.repository_name ?? "Репозиторий"} / ${item.name}`,
        }))}
        search={search}
        onSearch={(value) => {
          setSearch(value);
          setConfigOffset(0);
        }}
        offset={configOffset}
        onPage={setConfigOffset}
        pageSize={20}
        total={configurations.data?.total ?? 0}
        loading={configurations.isFetching}
        error={
          configurations.isError ? message(configurations.error) : undefined
        }
        onRetry={() => void configurations.refetch()}
        onChange={(value) => select("workspace_configuration", value)}
      />
      {correctProject && (
        <TextLink asChild>
          <Link
            to={`/delivery-configs/${encodeURIComponent(project)}/environments`}
          >
            Стенды и адреса приложений
          </Link>
        </TextLink>
      )}
      {project && (configuration.isError || repository.isError) && (
        <ErrorState message="Конфигурация проекта недоступна." />
      )}
      {project &&
        repository.data &&
        !repository.isError &&
        !configuration.isError &&
        !correctProject && (
          <ErrorState message="Выбранная конфигурация принадлежит другому проекту. Выберите конфигурацию текущего проекта." />
        )}
      {project && correctProject && (
        <Registration
          key={project + projectFilter}
          project={project}
          projectFilter={projectFilter}
          onRegistered={(id) => select("development_workspace", id)}
        />
      )}
      {project && correctProject && (
        <div
          ref={listRef}
          className="flex flex-col gap-3"
          style={{ height: minHeight }}
        >
          <div
            data-page-viewport
            className={list.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}
          >
          {list.pending && <LoadingState message="Загружаем окружения…" />}
          {list.unavailable && (
            <ErrorState message={message(list.error)} onRetry={list.retry} />
          )}
          {!list.pending && !list.unavailable && (
            <>
              <div
                className="grid gap-3 md:grid-cols-2 xl:grid-cols-3"
                data-page-rows={list.items.length > 0 || undefined}
              >
                {list.items.map((workspace) => (
                  <Card key={workspace.id}>
                    <CardContent className="space-y-3">
                      <CardTitle>{workspace.name}</CardTitle>
                      <p>
                        {workspace.retired_at ? (
                          "Закрыт"
                        ) : (
                          <>
                            {stateName(workspace.runtime)} ·{" "}
                            {stateName(workspace.preparation)}
                          </>
                        )}
                      </p>
                      <p className="text-sm text-text-muted">
                        Профиль{" "}
                        {String(
                          object(workspace.profile).name ??
                            workspace.profile_id,
                        )}
                      </p>
                      <Button
                        variant="outline"
                        onClick={() =>
                          select("development_workspace", workspace.id)
                        }
                      >
                        Открыть окружение
                      </Button>
                    </CardContent>
                  </Card>
                ))}
              </div>
              {!list.total && (
                <Notice tone="neutral" appearance="inline">
                  Рабочих окружений пока нет. Подключите существующее или
                  создайте из опубликованного профиля.
                </Notice>
              )}
            </>
          )}
          </div>
          {list.first && (list.total > 0 || list.navigation.mobile) && (
            <AdaptivePageNavigation
              {...list.navigation}
              className="shrink-0"
              compact
              summary={`Найдено ${list.total}`}
              label="Страницы окружений"
            />
          )}
        </div>
      )}
      {selected && correctProject && !list.unavailable && (
        <WorkspaceCard key={selected} id={selected} configuration={project} selectedProjects={selectedProjects} />
      )}
    </section>
  );
}

function Registration({
  project,
  projectFilter,
  onRegistered,
}: {
  project: string;
  projectFilter: string;
  onRegistered: (id: string) => void;
}) {
  const cache = useQueryClient();
  const targets = useQuery({
    queryKey: keys.targets(project),
    queryFn: ({ signal }) => service.targets(project, signal),
    retry: false,
  });
  const [target, setTarget] = useState("");
  const [trackerProject, setTrackerProject] =
    useState<WorkspaceTrackerProject>();
  const [projectOffset, setProjectOffset] = useState(0);
  const projects = useQuery({
    queryKey: keys.trackerProjects(project, projectOffset, projectFilter),
    enabled: targets.data?.can_register === true,
    queryFn: ({ signal }) =>
      service.trackerProjects(project, projectOffset, projectFilter, signal),
    retry: false,
  });
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef<RegisterWorkspace | null>(null);
  const [pendingRequest, setPendingRequest] =
    useState<RegisterWorkspace | null>(null);
  const choice = targets.data?.items.find((item) => item.id === target);
  const canSubmit =
    targets.data?.can_register === true &&
    (pendingRequest !== null ||
      Boolean(choice && trackerProject && name.trim() && projects.isSuccess));
  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy || !canSubmit || !choice || !trackerProject) return;
    setBusy(true);
    setError("");
    const request = pending.current ?? {
      id: crypto.randomUUID(),
      operation_id: crypto.randomUUID(),
      catalog_target_id: target,
      tracker_project: trackerProject.project,
      name: name.trim(),
      create: choice.kind === "template",
    };
    pending.current = request;
    setPendingRequest(request);
    try {
      await service.register(project, request);
      pending.current = null;
      setPendingRequest(null);
      await cache.invalidateQueries({
        queryKey: ["development-workspaces", project],
      });
      onRegistered(request.id);
    } catch (error) {
      setError(message(error));
      if (
        error instanceof ApiError &&
        [400, 403, 404, 409, 422].includes(error.status)
      ) {
        pending.current = null;
        setPendingRequest(null);
      }
    } finally {
      setBusy(false);
    }
  }
  return (
    <form onSubmit={(event) => void submit(event)} className="space-y-3">
      {targets.isError && (
        <Notice role="alert" tone="warning" appearance="inline">
          Профили недоступны: {message(targets.error)}
        </Notice>
      )}
      {!targets.isError && targets.data && (
        <>
          <Label htmlFor="workspace-target">Профиль и место размещения</Label>
          <Select
            id="workspace-target"
            value={target}
            disabled={busy || !!pendingRequest}
            onValueChange={setTarget}
            options={targets.data.items.map((item) => ({
              value: item.id,
              label: `${item.name} · ${item.kind === "existing" ? "подключить" : "создать"}`,
            }))}
          />
          {targets.data.can_register && (
            <SearchableSelect
              id="workspace-tracker-project"
              label="Проект Tracker"
              placeholder="Выберите проект"
              value={trackerProject?.project.project_id ?? ""}
              selectedLabel={
                trackerProject &&
                `${trackerProject.key} · ${trackerProject.name}`
              }
              options={(projects.data?.items ?? []).map((item) => ({
                value: item.project.project_id,
                label: `${item.key} · ${item.name}${item.archived ? " · В архиве" : ""}`,
                disabled: item.archived,
              }))}
              offset={projectOffset}
              onPage={setProjectOffset}
              pageSize={20}
              total={projects.data?.total ?? 0}
              loading={projects.isFetching}
              error={projects.isError ? message(projects.error) : undefined}
              onRetry={() => void projects.refetch()}
              disabled={busy || !!pendingRequest}
              onChange={(value) =>
                setTrackerProject(
                  projects.data?.items.find(
                    (item) =>
                      item.project.project_id === value && !item.archived,
                  ),
                )
              }
            />
          )}
          <Label htmlFor="workspace-name">Название окружения</Label>
          <Input
            id="workspace-name"
            value={name}
            maxLength={128}
            disabled={busy || !!pendingRequest}
            onChange={(event) => setName(event.target.value)}
          />
          <Button
            type="submit"
            disabled={busy || !canSubmit}
            title={targets.data.denied_reason ?? undefined}
          >
            {busy
              ? "Отправляем…"
              : choice?.kind === "existing"
                ? "Подключить окружение"
                : "Создать окружение"}
          </Button>
          {targets.data.denied_reason && (
            <p className="text-sm text-text-muted">
              {targets.data.denied_reason}
            </p>
          )}
          {!targets.data.items.length && (
            <p>Оператор ещё не опубликовал профили для этой конфигурации.</p>
          )}
        </>
      )}
      {error && (
        <Notice role="alert" tone="warning" appearance="inline">
          {error}
          {pendingRequest && (
            <p>
              Исходная операция: {pendingRequest.operation_id}. Повторная
              отправка сохранит этот ключ.
            </p>
          )}
        </Notice>
      )}
    </form>
  );
}

function WorkspaceCard({
  id,
  configuration,
  selectedProjects,
}: {
  id: string;
  configuration: string;
  selectedProjects: readonly string[] | null;
}) {
  const { services } = usePlatformServices();
  const view = useViewSearch();
  const cache = useQueryClient();
  const detail = useQuery({
    queryKey: keys.detail(id),
    queryFn: ({ signal }) => service.detail(id, signal),
    retry: false,
    refetchInterval: (query) =>
      active(query.state.data?.latest_operation?.state) ? 3000 : 15000,
  });
  const currentWorkspace = detail.data?.workspace;
  const inScope = currentWorkspace?.project_id === configuration &&
    (selectedProjects === null || selectedProjects.includes(projectReference({
      tracker_instance_id: currentWorkspace.tracker_instance_id,
      project_id: currentWorkspace.tracker_project_id,
    })));
  const history = useQuery({
    queryKey: keys.operations(id),
    enabled: inScope,
    queryFn: ({ signal }) => service.operations(id, signal),
    retry: false,
    refetchInterval: 10000,
  });
  const [task, setTask] = useState("");
  const [recipe, setRecipe] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef<OperationRequest | null>(null);
  const [pendingRequest, setPendingRequest] = useState<OperationRequest | null>(
    null,
  );
  if (detail.isPending) return <LoadingState message="Загружаем карточку…" />;
  if (detail.isError) return <ErrorState message={message(detail.error)} />;
  if (!inScope)
    return <ErrorState message="Окружение не входит в выбранный проект и конфигурацию." />;
  const data = detail.data,
    workspace = data.workspace,
    session = data.session,
    operation = data.latest_operation;
  const sources = records(workspace.sources);
  const trackerOrigin = services.find(
    (service) => service.key === "task-tracker",
  )?.ui_url;
  const commit = sources.find(
    (source) => source.repository_id === workspace.repository_id,
  )?.commit;
  const checks = records(object(workspace.profile).checks).filter(
    (check) =>
      check.executor !== "interactive-browser" && check.key !== "build",
  );
  const capability = (action: string) =>
    data.actions.find((item) => item.action === action);
  const disabled = (action: string) =>
    busy || !!pendingRequest || !capability(action)?.allowed;
  async function submit(command: WorkspaceCommand) {
    if (busy) return;
    setBusy(true);
    setError("");
    const request = pending.current ?? {
      operation_id: crypto.randomUUID(),
      expected_version: workspace.version,
      command,
    };
    pending.current = request;
    setPendingRequest(request);
    try {
      await service.submit(id, request);
      pending.current = null;
      setPendingRequest(null);
      await refresh();
    } catch (error) {
      setError(message(error));
      if (
        error instanceof ApiError &&
        [400, 403, 404, 409, 422].includes(error.status)
      ) {
        pending.current = null;
        setPendingRequest(null);
      }
    } finally {
      setBusy(false);
    }
  }
  async function refresh() {
    await Promise.all([
      cache.invalidateQueries({ queryKey: keys.detail(id) }),
      cache.invalidateQueries({ queryKey: keys.operations(id) }),
      cache.invalidateQueries({
        queryKey: ["environments", workspace.project_id],
      }),
      cache.invalidateQueries({
        queryKey: ["development-workspaces", workspace.project_id],
      }),
    ]);
  }
  async function readPending() {
    if (!pending.current) return;
    setBusy(true);
    try {
      await service.operation(id, pending.current.operation_id);
      pending.current = null;
      setPendingRequest(null);
      setError("");
      await refresh();
    } catch (error) {
      setError(message(error));
    } finally {
      setBusy(false);
    }
  }
  async function reconcile() {
    if (!operation || busy) return;
    setBusy(true);
    setError("");
    try {
      await service.reconcile(id, operation.id);
      await refresh();
    } catch (error) {
      setError(message(error));
    } finally {
      setBusy(false);
    }
  }
  const button = (action: string, label: string, onClick: () => void) => (
    <span className="inline-flex flex-col gap-1">
      <Button
        disabled={disabled(action)}
        title={capability(action)?.reason ?? undefined}
        onClick={onClick}
      >
        {label}
      </Button>
      {capability(action)?.reason && (
        <span className="max-w-xs text-xs text-text-muted">
          {capability(action)?.reason}
        </span>
      )}
    </span>
  );
  return (
    <Card>
      <CardContent className="space-y-5">
        <CardTitle>{workspace.name}</CardTitle>
        {workspace.retired_at && (
          <Notice tone="neutral" appearance="inline">
            Workspace закрыт. История операций доступна ниже.
          </Notice>
        )}
        <p className="break-words text-sm text-text-muted">
          Владелец окружения: {workspace.owner_name ?? workspace.created_by}
        </p>
        {workspace.public_origin && (
          <TextLink
            href={workspace.public_origin}
            target="_blank"
            rel="noreferrer"
          >
            Открыть приложение
          </TextLink>
        )}
        <dl className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
          <DescriptionItem label="Подготовленность">
            {stateName(workspace.preparation)}
          </DescriptionItem>
          <DescriptionItem label="Окружение">
            {stateName(workspace.runtime)}
          </DescriptionItem>
          <DescriptionItem label="Занятость">
            {active(operation?.state)
              ? "Выполняется операция"
              : session
                ? "В работе"
                : data.busy
                  ? "Занято проверкой, сборкой или доставкой"
                  : "Свободно"}
          </DescriptionItem>
          <DescriptionItem label="Последнее наблюдение">
            {workspace.observed_at
              ? new Date(workspace.observed_at).toLocaleString("ru-RU")
              : "Ещё не подтверждено"}
          </DescriptionItem>
        </dl>
        {(workspace.runtime === "unknown" ||
          detail.dataUpdatedAt - Date.parse(workspace.observed_at ?? "") >
            60000) && (
          <Notice tone="warning" appearance="inline">
            Состояние требует свежего наблюдения. Успешный запуск процессов не
            подтверждает готовность разработки или прохождение тестов.
          </Notice>
        )}
        {error && (
          <Notice role="alert" tone="warning" appearance="inline">
            {error}
          </Notice>
        )}
        {pendingRequest && (
          <Notice tone="warning" appearance="panel">
            Ответ команды ещё не подтверждён. Операция{" "}
            {pendingRequest.operation_id}.
            <Button disabled={busy} onClick={() => void readPending()}>
              Прочитать исходную операцию
            </Button>
            <Button
              disabled={busy}
              onClick={() => void submit(pendingRequest!.command)}
            >
              Повторить исходный запрос
            </Button>
          </Notice>
        )}
        <ActionGroup>
          {button(
            "observe",
            "Обновить состояние",
            () => void submit({ action: "observe" }),
          )}
          {button("start", "Включить", () => void submit({ action: "start" }))}
          {button("stop", "Выключить", () => void submit({ action: "stop" }))}
          {!workspace.retired_at &&
            capability("close")?.allowed &&
            button(
              "close",
              "Закрыть workspace",
              () => void submit({ action: "close" }),
            )}
          {!workspace.retired_at &&
            capability("convert_to_stand")?.allowed &&
            button(
              "convert_to_stand",
              "Перевести в стенд",
              () => void submit({ action: "convert_to_stand" }),
            )}
        </ActionGroup>
        <section className="space-y-3">
          <SectionHeader level={4} title="Рабочая сессия" />
          {session ? (
            <>
              <p className="break-words">
                Владелец: {session.actor_name ?? session.actor_id} · задача{" "}
                {trackerOrigin ? (
                  <TextLink
                    href={transportViewSelection(
                      `${trackerOrigin.replace(/\/$/, "")}/issues/${encodeURIComponent(session.task_ref)}`,
                      view,
                    )}
                  >
                    {session.task_ref}
                  </TextLink>
                ) : (
                  session.task_ref
                )}{" "}
                · с {new Date(session.started_at).toLocaleString("ru-RU")}
              </p>
              <ActionGroup>
                {button(
                  "end_session",
                  "Закончить работу",
                  () =>
                    void submit({
                      action: "end_session",
                      session_id: session.id,
                    }),
                )}
                {button(
                  "recover_session",
                  "Восстановить занятую сессию",
                  () =>
                    void submit({
                      action: "recover_session",
                      session_id: session.id,
                    }),
                )}
              </ActionGroup>
            </>
          ) : (
            <>
              <Label htmlFor={`task-${id}`}>Задача Tracker</Label>
              <Input
                id={`task-${id}`}
                value={task}
                placeholder="Например, R1-7"
                onChange={(event) => setTask(event.target.value)}
              />
              <Button
                disabled={disabled("begin_session") || !task.trim()}
                title={capability("begin_session")?.reason ?? undefined}
                onClick={() =>
                  void submit({ action: "begin_session", task: task.trim() })
                }
              >
                Начать работу
              </Button>
              {capability("begin_session")?.reason && (
                <p>{capability("begin_session")?.reason}</p>
              )}
            </>
          )}
        </section>
        <section className="space-y-3">
          <SectionHeader level={4} title="Исходники и инструменты" />
          <p>
            Профиль{" "}
            {String(object(workspace.profile).name ?? workspace.profile_id)} ·{" "}
            {workspace.profile_hash}
          </p>
          {sources.map((source) => (
            <p className="break-all" key={String(source.key)}>
              {String(source.key)} · {String(source.commit)}
            </p>
          ))}
          <p className="text-sm text-text-muted">
            Локальные checkout подготавливаются командой cicd-cli dev-workspace
            prepare. Выбирайте полный commit каждого репозитория;
            незакоммиченные файлы остаются локально.
          </p>
          <ActionGroup>
            {button(
              "prepare",
              "Проверить подготовленность",
              () =>
                void submit({
                  action: "prepare",
                  sources: workspace.sources as Extract<
                    WorkspaceCommand,
                    { action: "prepare" }
                  >["sources"],
                  local: workspace.local_preparation as Extract<
                    WorkspaceCommand,
                    { action: "prepare" }
                  >["local"],
                }),
            )}
          </ActionGroup>
          <p>
            <TextLink
              href="https://github.com/FerrPOINT/services-base/blob/main/docs/platform/WORKSPACES.md"
              target="_blank"
              rel="noreferrer"
            >
              Документация workspace
            </TextLink>
          </p>
        </section>
        <section className="space-y-3">
          <SectionHeader level={4} title="Проверки и сборка" />
          <Label htmlFor={`recipe-${id}`}>Опубликованный рецепт</Label>
          <Select
            id={`recipe-${id}`}
            value={recipe}
            onValueChange={setRecipe}
            options={checks.map((check) => ({
              value: String(check.key),
              label: String(check.key),
            }))}
          />
          <ActionGroup>
            <Button
              disabled={
                disabled("check") || !recipe || typeof commit !== "string"
              }
              title={capability("check")?.reason ?? undefined}
              onClick={() =>
                typeof commit === "string" &&
                void submit({ action: "check", recipe, source_commit: commit })
              }
            >
              Запустить проверку
            </Button>
            <Button
              disabled={disabled("build") || typeof commit !== "string"}
              title={capability("build")?.reason ?? undefined}
              onClick={() =>
                typeof commit === "string" &&
                void submit({ action: "build", source_commit: commit })
              }
            >
              Собрать приложение
            </Button>
          </ActionGroup>
          {capability("check")?.reason && <p>{capability("check")?.reason}</p>}
        </section>
        {operation && (
          <section className="space-y-3">
            <SectionHeader level={4} title="Текущая операция" />
            <p>
              {String(object(operation.request).action ?? "")} ·{" "}
              {stateName(operation.state)} · {operation.id}
            </p>
            {operation.state === "unknown" && (
              <>
                <Notice tone="warning" appearance="inline">
                  Исход операции неизвестен. Новое изменение окружения запрещено
                  до сверки.
                </Notice>
                <Button
                  disabled={busy || !capability("reconcile")?.allowed}
                  title={capability("reconcile")?.reason ?? undefined}
                  onClick={() => void reconcile()}
                >
                  Восстановить исходную операцию
                </Button>
              </>
            )}
            {operation.pipeline_id && (
              <TextLink asChild>
                <Link to={`/pipelines/${operation.pipeline_id}`}>
                  Открыть результат и логи
                </Link>
              </TextLink>
            )}
          </section>
        )}
        <section className="space-y-2">
          <SectionHeader level={4} title="История операций" />
          {history.isError && (
            <Notice tone="warning" appearance="inline">
              История недоступна: {message(history.error)}
            </Notice>
          )}
          {history.data?.map((item) => (
            <p className="break-all" key={item.id}>
              {new Date(item.created_at).toLocaleString("ru-RU")} ·{" "}
              {String(object(item.request).action ?? "")} ·{" "}
              {stateName(item.state)}
              {item.pipeline_id && (
                <>
                  {" "}
                  ·{" "}
                  <TextLink asChild>
                    <Link to={`/pipelines/${item.pipeline_id}`}>
                      Результат и логи
                    </Link>
                  </TextLink>
                </>
              )}
            </p>
          ))}
        </section>
      </CardContent>
    </Card>
  );
}
