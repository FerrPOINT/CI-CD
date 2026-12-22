import { useOffsetResults } from "@/shared/lib/offset-results";
import { ContentSection, ListFilterPreference, type ApplyListFilters } from "@pdlc/ui/ui";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { useParams, useSearchParams, type BlockerFunction } from "react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowDownToLine,
  ArrowUpFromLine,
  ArrowLeft,
  ArrowLeftRight,
  CirclePause,
  Plus,
  RefreshCw,
} from "lucide-react";
import {
  ActionGroup,
  EmptyState,
  Checkbox,
  Fieldset,
  PageHeader,
  SectionHeader,
  Select,
  Button,
  Input,
  Label,
  NamespaceLink as Link,
  PaginatedResults,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  Radio,
  ErrorState,
  Notice,
  LoadingState,
  ResourceStateView,
  TextLink,
  FormField,
  UnsavedChangesGuard,
} from "@pdlc/ui/ui";
import { resolveNamespaceLocation, withNamespaceLocation, type NamespaceLocation } from "@pdlc/ui/lib";
import { ApiError } from "@/api/client";
import { useViewSearch } from "@pdlc/ui/lib";
import {
  repositorySync,
  type SaveSync,
  type SyncConnection,
  type SyncRun,
  type SyncSettings,
} from "./api";

const modes = [
  {
    value: "disabled",
    title: "Отключено",
    detail: "Подключение сохранено, обмен остановлен.",
    icon: CirclePause,
  },
  {
    value: "pull",
    title: "Внешний → Forge",
    detail: "Получать ветки и теги.",
    icon: ArrowDownToLine,
  },
  {
    value: "push",
    title: "Forge → внешний",
    detail: "Отправлять ветки и теги.",
    icon: ArrowUpFromLine,
  },
  {
    value: "both",
    title: "В обе стороны",
    detail: "Получать и отправлять изменения.",
    icon: ArrowLeftRight,
  },
] as const;
const launchModes = [
  { automatic: false, title: "Вручную", detail: "По кнопке «Синхронизировать сейчас»." },
  {
    automatic: true,
    title: "Автоматически",
    detail: "По расписанию сервера; запуск после изменений зависит от настроек сервера.",
  },
] as const;
const states: Record<string, string> = {
  queued: "В очереди",
  running: "Выполняется",
  stopping: "Останавливается",
  reconciling: "Уточняется результат",
  success: "Успешно",
  partial: "Частично выполнено",
  conflict: "Конфликт",
  failed: "Ошибка",
  canceled: "Остановлено",
  applied: "Передано",
  unchanged: "Без изменений",
  blocked: "Защита ветки",
  unknown: "Неизвестный результат",
  planned: "Ожидает передачи",
};
const runState = (run: SyncRun) =>
  run.cancel_requested && !run.finished_at
    ? `Останавливается${run.state === "reconciling" ? " · сверка refs" : ""}`
    : (states[run.state] ?? "Неизвестное состояние");
const sources: Record<string, string> = {
  manual: "Вручную",
  schedule: "По расписанию",
  git_change: "Изменения в Forge",
};
const remote = (settings: SyncSettings) =>
  `${settings.instance_url}/${settings.repository_path}.git`;
const time = (value: string) => new Date(value).toLocaleString("ru-RU");
const diagnostics: Record<string, string> = {
  git_access_denied: "Ошибка доступа: проверьте токен и права на репозиторий.",
  git_tls_failed: "Не удалось проверить TLS-сертификат провайдера.",
  git_network_failed: "Провайдер недоступен.",
  git_outcome_unknown: "Результат Git-операции уточняется.",
  namespace_admission_lost:
    "Не удалось подтвердить доступ к репозиторию. Результат синхронизации уточняется.",
  sync_version_conflict: "Сохранённая версия настроек изменилась.",
  sync_running:
    "Настройки нельзя менять во время запуска; доступно отключение.",
};
const message = (error: unknown) =>
  error instanceof ApiError && error.kind === "network"
    ? "Не удалось связаться с сервером."
    : error instanceof Error
      ? (diagnostics[error.message] ?? error.message)
      : "Не удалось выполнить действие";
const offsetOf = (value: string | null) => {
  const offset = Number(value);
  return Number.isSafeInteger(offset) && offset >= 0 ? offset : 0;
};

function syncRange({ offset, size, total }: { offset: number; size: number; total: number }) {
  return offset < total ? (offset + 1) + "–" + Math.min(offset + size, total) + " из " + total : "Нет записей";
}

const syncRunStates = ["queued", "running", "stopping", "reconciling", "success", "partial", "conflict", "failed", "canceled"];
const syncFilters = {
  provider: (value: string) => value === "github" || value === "gitlab",
  state: (value: string) => ["enabled", "disabled"].includes(value) || syncRunStates.includes(value),
};

type RepositorySyncListProps = {
  repositoryId?: string;
  namespace?: NamespaceLocation | null;
  malformed: boolean;
  projectView?: string;
};

export function RepositorySyncsPage(props: RepositorySyncListProps) {
  return (
    <ListFilterPreference
      fields={syncFilters}
      explicit={["search", "offset"]}
      context={props.repositoryId ?? "monitoring"}
    >
      {(applyFilters) => <RepositorySyncList {...props} applyFilters={applyFilters} />}
    </ListFilterPreference>
  );
}

function RepositorySyncList({
  repositoryId,
  namespace,
  malformed,
  projectView,
  applyFilters,
}: RepositorySyncListProps & { applyFilters: ApplyListFilters }) {
  const [params, setParams] = useSearchParams();
  const headerView = useViewSearch();
  const view = projectView ?? headerView;
  const [newConnection] = useState(() => crypto.randomUUID());
  const query = new URLSearchParams(view);
  for (const key of ["search", "provider", "state"])
    if (params.get(key)) query.set(key, params.get(key)!);
  if (repositoryId) query.set("repository_id", repositoryId);
  const enabled = !malformed;
  const { ref: listRef, minHeight: listHeight, ...list } = useOffsetResults({
    key: ["repository-syncs", query.toString()],
    anchor: offsetOf(params.get("offset")),
    enabled,
    rowHeight: 84,
    load: (limit, offset, signal) => {
      const page = new URLSearchParams(query);
      page.set("limit", String(limit));
      page.set("offset", String(offset));
      return repositorySync.list(page, signal);
    },
    refetchInterval: 5000,
    retainOnRefreshFailure: true,
    onOffsetChange: (next) => update("offset", next ? String(next) : ""),
  });
  function update(key: string, value: string) {
    const next = new URLSearchParams(params);
    if (value) next.set(key, value);
    else next.delete(key);
    if (["search", "provider", "state"].includes(key)) next.delete("offset");
    if (key === "provider" || key === "state") applyFilters(() => next);
    else setParams(next, { replace: key.endsWith("search") });
  }
  const location = (
    id: string,
    history = false,
    namespace?: SyncConnection["namespace"],
    connectionId?: string,
  ) => {
    const next = new URLSearchParams(params);
    if (!repositoryId)
      for (const key of ["search", "provider", "state", "offset"]) next.delete(key);
    next.set("tab", "sync");
    next.set("connection_id", connectionId ?? newConnection);
    next.delete("run_id");
    next.delete("runs_offset");
    next.delete("refs_offset");
    if (history) next.set("sync_tab", "history");
    else next.delete("sync_tab");
    return withNamespaceLocation(
      `/catalog/repositories/${id}?${next}`,
      namespace ?? null,
    );
  };
  if (malformed) return <ErrorState message="Некорректная ссылка на проект." />;
  return (
    <div className="space-y-5">
      {repositoryId ? (
        <SectionHeader title="Синхронизации" actions={
          <Button asChild size="sm">
            <Link to={location(repositoryId, false, namespace)}>
              <Plus aria-hidden size={16} />
              Добавить синхронизацию
            </Link>
          </Button>
        } />
      ) : (
        <PageHeader title="Синхронизации" context="Подключения репозиториев Forge к GitLab и GitHub.com." />
      )}
      <div className="grid gap-3 sm:grid-cols-[minmax(0,1fr)_auto_auto]">
        <div>
          <Label htmlFor="sync-search">Поиск</Label>
          <Input
            id="sync-search"
            type="search"
            value={params.get("search") ?? ""}
            onChange={(event) => update("search", event.target.value)}
            placeholder="Репозиторий или внешний адрес"
          />
        </div>
        <div>
          <Label htmlFor="provider-filter">Провайдер</Label>
          <Select
            id="provider-filter"
            className="w-full"
            value={params.get("provider") ?? ""}
            onValueChange={(nextValue) => update("provider", nextValue)}
            options={[
              { value: "", label: "Все провайдеры" },
              { value: "github", label: "GitHub.com" },
              { value: "gitlab", label: "Свой GitLab" },
            ]}
          />
        </div>
        <div>
          <Label htmlFor="state-filter">Состояние</Label>
          <Select
            id="state-filter"
            className="w-full"
            value={params.get("state") ?? ""}
            onValueChange={(nextValue) => update("state", nextValue)}
            options={[
              { value: "", label: "Все подключения" },
              { value: "enabled", label: "Включённые" },
              { value: "disabled", label: "Отключённые" },
              ...syncRunStates.map((value) => ({
                value,
                label: String(states[value]),
              })),
            ]}
          />
        </div>
      </div>
      {(params.has("search") || params.has("provider") || params.has("state")) && (
        <Button
          variant="ghost"
          onClick={() => applyFilters((next) => {
            for (const key of ["search", "provider", "state", "offset"]) next.delete(key);
            return next;
          })}
        >
          Сбросить фильтры
        </Button>
      )}
      <PaginatedResults ref={listRef} height={listHeight}
        navigation={list.first && list.total > list.size ? {
          ...list.navigation,
          label: "Синхронизации репозиториев",
          summary: syncRange(list),
        } : undefined}>
      {(list.unavailable || list.refreshError) && (
        <Notice
          role="alert"
          tone="warning"
          appearance="panel"
          actions={
            <Button variant="outline" onClick={list.retry}>
              Повторить
            </Button>
          }
        >
          Список не удалось обновить.{" "}
          {list.refreshError && "Показаны последние загруженные данные."}
        </Notice>
      )}
      {list.pending && <LoadingState message="Загружаем синхронизации…" />}
      {list.first && (
        <>
          <Table
            className="min-w-[64rem]"
            tabIndex={0}
            aria-label="Подключения синхронизации"
          >
            <caption className="sr-only">Список синхронизаций</caption>
            <TableHeader>
              <TableRow>
                {[
                  "Репозиторий Forge",
                  "Внешний репозиторий",
                  "Направление",
                  "Запуск",
                  "Состояние",
                  "Последний результат",
                  "История",
                ].map((title) => (
                  <TableHead key={title}>{title}</TableHead>
                ))}
              </TableRow>
            </TableHeader>
            <TableBody data-page-rows>
              {list.items.map((connection) => (
                <TableRow key={connection.id}>
                  <TableCell>
                    <TextLink asChild>
                      <Link
                        className="font-medium"
                        to={location(
                          connection.repository_id,
                          false,
                          connection.namespace,
                          connection.id,
                        )}
                      >
                        {connection.repository_name}
                      </Link>
                    </TextLink>
                  </TableCell>
                  <TableCell>
                    <span className="block">
                      {connection.settings.provider === "github"
                        ? "GitHub.com"
                        : "Свой GitLab"}
                    </span>
                    <span className="block max-w-72 break-all text-xs text-text-secondary">
                      {remote(connection.settings)}
                    </span>
                  </TableCell>
                  <TableCell>
                    {
                      modes.find(
                        (mode) => mode.value === connection.settings.direction,
                      )?.title
                    }
                  </TableCell>
                  <TableCell>
                    {connection.settings.automatic
                      ? "Автоматически"
                      : "Вручную"}
                  </TableCell>
                  <TableCell>
                    {connection.paused_reason
                      ? "Приостановлена"
                      : connection.active_run
                        ? runState(connection.active_run)
                        : connection.settings.direction === "disabled"
                          ? "Отключена"
                          : "Включена"}
                  </TableCell>
                  <TableCell>
                    {connection.last_run ? (
                      <>
                        {runState(connection.last_run)}
                        <span className="block text-xs text-text-muted">
                          {time(connection.last_run.created_at)}
                        </span>
                      </>
                    ) : (
                      "Запусков ещё нет"
                    )}
                  </TableCell>
                  <TableCell>
                    <TextLink asChild>
                      <Link
                        to={location(
                          connection.repository_id,
                          true,
                          connection.namespace,
                          connection.id,
                        )}
                      >
                        История
                      </Link>
                    </TextLink>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
          {!list.total && (
            <EmptyState
              message={
                repositoryId
                  ? "Синхронизации не найдены. Измените фильтры или добавьте подключение."
                  : "Синхронизации не найдены."
              }
            />
          )}
        </>
      )}
      </PaginatedResults>
    </div>
  );
}

export function RepositorySyncPage({ namespace, projectView }: {
  namespace: NamespaceLocation | null;
  projectView?: string;
}) {
  const { id = "" } = useParams();
  const [params] = useSearchParams();
  const connectionId = params.get("connection_id");
  return connectionId ? (
    <RepositorySyncDetail repositoryId={id} connectionId={connectionId} namespace={namespace} />
  ) : (
    <RepositorySyncsPage repositoryId={id} namespace={namespace} malformed={false} projectView={projectView} />
  );
}

function RepositorySyncDetail({ repositoryId: id, connectionId, namespace: ref }: {
  repositoryId: string;
  connectionId: string;
  namespace: NamespaceLocation | null;
}) {
  const connection = useQuery({
    queryKey: ["repository-sync", id, connectionId],
    queryFn: ({ signal }) => repositorySync.get(id, signal, connectionId),
    refetchInterval: 3000,
  });
  if (
    connection.data &&
    ref &&
    (connection.data.namespace?.namespace_id !== ref.namespace_id ||
      connection.data.namespace?.registry_instance_id !==
        ref.registry_instance_id)
  )
    return <ErrorState message="Репозиторий принадлежит другому проекту." />;
  if (!connection.data)
    return (
      <ResourceStateView
        state={
          connection.isError
            ? { kind: "error", message: "Подключение недоступно." }
            : { kind: "loading", message: "Загружаем подключение…" }
        }
      />
    );
  return (
    <>
      <RepositorySyncEditor
        key={`${id}:${connectionId}`}
        connection={connection.data}
        reload={() => connection.refetch()}
      />
      {connection.isError && (
        <Notice role="alert" tone="warning" appearance="inline">
          Не удалось обновить состояние. Показаны последние загруженные данные.
        </Notice>
      )}
    </>
  );
}

export function RepositorySyncEditor({
  connection,
  reload,
  backLocation,
  shouldBlockNavigation,
}: {
  connection: SyncConnection;
  reload: () => Promise<unknown>;
  backLocation?: string;
  /** Additional parent-owned boundaries that unmount this editor without changing its route. */
  shouldBlockNavigation?: BlockerFunction;
}) {
  const [params, setParams] = useSearchParams();
  const cache = useQueryClient();
  const [draft, setDraft] = useState(connection.settings);
  const [version, setVersion] = useState(connection.version);
  const [token, setToken] = useState("");
  const [operation, setOperation] = useState<"save" | "check" | "start" | null>(
    null,
  );
  const busy = operation !== null;
  const heading = useRef<HTMLHeadingElement>(null);
  const [feedback, setFeedback] = useState("");
  const [conflict, setConflict] = useState(false);
  const [uncertain, setUncertain] = useState(false);
  const [runUncertain, setRunUncertain] = useState(false);
  const pending = useRef<{ key: string; payload: SaveSync } | null>(null);
  const runKey = useRef<string | null>(null);
  const activeTab = params.get("sync_tab") === "history" ? "history" : "connection";
  const requestedTab = useRef(activeTab);
  useEffect(() => {
    requestedTab.current = activeTab;
  }, [activeTab]);
  const policyEditable = connection.settings.protected_branch_updates !== "source_fast_forward"
    || connection.can_manage_protected_branch_updates === true;
  const writable = connection.writable && policyEditable && !busy && !uncertain;
  const endpointChanged =
    draft.provider !== connection.settings.provider ||
    draft.instance_url !== connection.settings.instance_url;
  const dirty =
    version === 0 ||
    token !== "" ||
    JSON.stringify(draft) !== JSON.stringify(connection.settings);
  const unconfirmedWrite =
    uncertain || runUncertain || operation === "save" || operation === "start";
  function patch(next: Partial<SyncSettings>) {
    const updated = { ...draft, ...next };
    if (updated.direction !== "pull") updated.protected_branch_updates = "blocked";
    setDraft(updated);
    pending.current = null;
    setFeedback("");
  }
  async function save(event?: FormEvent) {
    event?.preventDefault();
    setOperation("save");
    setFeedback("");
    setConflict(false);
    pending.current ??= {
      key: crypto.randomUUID(),
      payload: {
        expected_version: version,
        settings: draft,
        ...(token ? { token } : {}),
      },
    };
    try {
      const saved = await repositorySync.save(
        connection.repository_id,
        pending.current.payload,
        pending.current.key,
        connection.id,
      );
      setVersion(saved.version);
      setDraft(saved.settings);
      setToken("");
      pending.current = null;
      setUncertain(false);
      cache.setQueryData(
        ["repository-sync", connection.repository_id, connection.id],
        saved,
      );
      void cache.invalidateQueries({ queryKey: ["repository-syncs"] });
      setFeedback("Подключение сохранено");
    } catch (error) {
      setFeedback(message(error));
      const unknown =
        !(error instanceof ApiError) ||
        error.kind === "network" ||
        error.status >= 500;
      setUncertain(unknown);
      if (!unknown) pending.current = null;
      setConflict(error instanceof ApiError && error.status === 409);
    } finally {
      setOperation(null);
    }
  }
  async function check() {
    setOperation("check");
    setFeedback("");
    try {
      const result = await repositorySync.check(
        connection.repository_id,
        {
          settings: draft,
          ...(token ? { token } : {}),
        },
        connection.id,
      );
      setFeedback(result.message);
    } catch (error) {
      setFeedback(message(error));
    } finally {
      setOperation(null);
    }
  }
  async function start() {
    setOperation("start");
    setFeedback("");
    runKey.current ??= crypto.randomUUID();
    try {
      await repositorySync.start(
        connection.repository_id,
        runKey.current,
        connection.id,
      );
      runKey.current = null;
      setRunUncertain(false);
      await reload();
      setFeedback("Запуск поставлен в очередь");
    } catch (error) {
      setFeedback(message(error));
      if (
        error instanceof ApiError &&
        error.status >= 400 &&
        error.status < 500
      ) {
        runKey.current = null;
        setRunUncertain(false);
      } else setRunUncertain(true);
    } finally {
      setOperation(null);
    }
  }
  function tab(value: string) {
    // Pointer focus and mousedown can both activate Radix before the URL commits.
    if (requestedTab.current === value) return;
    requestedTab.current = value;
    const next = new URLSearchParams(params);
    next.set("sync_tab", value);
    setParams(next);
  }
  const back = new URLSearchParams(params);
  for (const key of [
    "sync_tab",
    "run_id",
    "runs_offset",
    "refs_offset",
    "connection_id",
  ])
    back.delete(key);
  back.set("tab", "sync");
  return (
    <div className="space-y-4">
      <UnsavedChangesGuard
        when={dirty || unconfirmedWrite}
        fallbackFocusRef={heading}
        description={
          unconfirmedWrite
            ? "Результат сохранения или запуска ещё не подтверждён. Переход закроет локальную сверку; операция на сервере может продолжиться. Проверьте результат или подтвердите уход."
            : undefined
        }
        shouldBlockNavigation={(navigation) => {
          const { currentLocation, nextLocation } = navigation;
          if (
            currentLocation.pathname !== nextLocation.pathname ||
            shouldBlockNavigation?.(navigation)
          )
            return true;
          const currentParams = new URLSearchParams(currentLocation.search);
          const nextParams = new URLSearchParams(nextLocation.search);
          if (["tab", "connection_id", "project"].some((key) => currentParams.get(key) !== nextParams.get(key)))
            return true;
          const current = resolveNamespaceLocation(currentLocation.search);
          const next = resolveNamespaceLocation(nextLocation.search);
          return (
            current.malformed ||
            next.malformed ||
            current.ref?.registry_instance_id !==
              next.ref?.registry_instance_id ||
            current.ref?.namespace_id !== next.ref?.namespace_id
          );
        }}
      />
      <PageHeader
        title="Внешний репозиторий"
        headingRef={heading}
        headingTabIndex={-1}
        leading={
          <>
            <Button asChild variant="ghost" size="icon">
              <Link
                to={
                  backLocation ??
                  withNamespaceLocation(
                    `/catalog/repositories/${connection.repository_id}?${back}`,
                    connection.namespace ?? null,
                  )
                }
                aria-label="Синхронизации репозитория"
                title="Синхронизации репозитория"
              >
                <ArrowLeft aria-hidden size={20} />
              </Link>
            </Button>
          </>
        }
        context={<>{connection.repository_name}</>}
        actions={
          <>
            <Button
              disabled={
                !connection.writable ||
                !connection.worker_enabled ||
                busy ||
                dirty ||
                connection.settings.direction === "disabled" ||
                !!connection.active_run
              }
              onClick={() => void start()}
            >
              <RefreshCw aria-hidden size={16} />
              Синхронизировать сейчас
            </Button>
          </>
        }
      />
      <ContentSection asChild dividers="both" density="compact">
        <div className="flex flex-wrap justify-between gap-2 text-sm">
          <div>
            <strong>
              {
                modes.find(
                  (mode) => mode.value === connection.settings.direction,
                )?.title
              }
            </strong>
            {connection.version > 0 && (
              <span className="mt-1 block break-all text-text-secondary">
                {remote(connection.settings)}
              </span>
            )}
          </div>
          <span>
            {connection.active_run
              ? runState(connection.active_run)
              : connection.last_run
                ? `${runState(connection.last_run)} · ${time(connection.last_run.created_at)}`
                : "Запусков ещё нет"}
          </span>
        </div>
      </ContentSection>
      {connection.paused_reason && (
        <Notice role="status" tone="warning" appearance="inline">
          Синхронизация приостановлена:{" "}
          {connection.paused_reason === "namespace_read_only"
            ? "проект в архиве"
            : "хранилище недоступно"}
          .
        </Notice>
      )}
      {!connection.worker_enabled && (
        <Notice role="status" tone="warning" appearance="inline">
          Исполнитель отключён оператором. Настройки и история сохранены.
        </Notice>
      )}
      {!connection.writable && (
        <Notice role="status" tone="warning" appearance="inline">
          Доступно только чтение.
        </Notice>
      )}
      <Tabs value={activeTab} onValueChange={tab}>
        <TabsList>
          <TabsTrigger value="connection">Подключение</TabsTrigger>
          <TabsTrigger value="history">История запусков</TabsTrigger>
        </TabsList>
        <TabsContent value="connection">
          <form onSubmit={(event) => void save(event)} className="space-y-4">
            <Fieldset
              disabled={!writable}
              className="grid gap-4 sm:grid-cols-2"
            >
              <FormField id="provider" label={"Провайдер"}>
                {(baseFieldAttrs) => (
                  <Select
                    {...baseFieldAttrs}
                    disabled={!!connection.active_run}
                    className="w-full"
                    value={draft.provider}
                    onValueChange={(nextValue) =>
                      patch({
                        provider: nextValue as SyncSettings["provider"],
                        instance_url:
                          nextValue === "github" ? "https://github.com" : "",
                      })
                    }
                    options={[
                      { value: "github", label: "GitHub.com" },
                      { value: "gitlab", label: "Свой GitLab" },
                    ]}
                  />
                )}
              </FormField>
              <FormField
                id="instance"
                label={
                  draft.provider === "gitlab"
                    ? "Адрес инстанса GitLab"
                    : "Адрес GitHub"
                }
              >
                {(baseFieldAttrs) => (
                  <Input
                    {...baseFieldAttrs}
                    disabled={!!connection.active_run}
                    type="url"
                    required
                    value={draft.instance_url}
                    readOnly={draft.provider === "github"}
                    onChange={(event) =>
                      patch({ instance_url: event.target.value })
                    }
                    placeholder="https://gitlab.example.org"
                  />
                )}
              </FormField>
              <div className="space-y-1">
                <Label htmlFor="repository-path">
                  {draft.provider === "github"
                    ? "Владелец / репозиторий"
                    : "Группа / репозиторий"}
                </Label>
                <Input
                  id="repository-path"
                  disabled={!!connection.active_run}
                  required
                  value={draft.repository_path}
                  onChange={(event) =>
                    patch({ repository_path: event.target.value })
                  }
                  placeholder="team/service-api"
                />
                <p className="text-xs text-text-muted">
                  Все ветки и теги; удаления не распространяются.
                </p>
              </div>
              <div className="space-y-1">
                <Label htmlFor="sync-token">Токен доступа</Label>
                <Input
                  id="sync-token"
                  disabled={
                    !!connection.active_run &&
                    connection.settings.direction !== "disabled"
                  }
                  type="password"
                  autoComplete="new-password"
                  required={!connection.has_credential || endpointChanged}
                  value={token}
                  onChange={(event) => {
                    setToken(event.target.value);
                    pending.current = null;
                  }}
                  placeholder={
                    connection.has_credential && !endpointChanged
                      ? "Токен сохранён · введите новый для замены"
                      : "Новый токен"
                  }
                />
                <p className="text-xs text-text-muted">
                  {draft.provider === "github"
                    ? "Доступ к выбранному репозиторию: Contents read/write по направлению."
                    : "Git scopes: read_repository / write_repository по направлению."}
                </p>
              </div>
            </Fieldset>
            {connection.active_run &&
              connection.settings.direction === "disabled" && (
                <Notice role="status" appearance="inline">
                  Можно заменить токен для сверки незавершённого запуска.
                  Синхронизация останется отключённой; новые изменения
                  отправляться не будут.
                </Notice>
              )}
            <Fieldset
              disabled={!writable}
              className="space-y-2"
              legend={"Направление синхронизации"}
            >
              <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-4">
                {modes.map((mode) => (
                  <Radio
                    key={mode.value}
                    appearance="card"
                    name="direction"
                    aria-label={`${mode.title} ${mode.detail}`}
                    disabled={
                      !!connection.active_run && mode.value !== "disabled"
                    }
                    value={mode.value}
                    checked={draft.direction === mode.value}
                    onCheckedChange={() => patch({ direction: mode.value })}
                  >
                    <span className="min-w-0">
                      <strong className="flex items-center gap-2 text-sm">
                        <mode.icon aria-hidden size={14} />
                        {mode.title}
                      </strong>
                      <span className="text-xs text-text-secondary">
                        {mode.detail}
                      </span>
                    </span>
                  </Radio>
                ))}
              </div>
            </Fieldset>
            <Fieldset disabled={!writable || !!connection.active_run} legend="Ветки синхронизации">
              <FormField id="sync-branch" label="Одна ветка" hint="Укажите основную ветку, например main или master. Пустое поле — все ветки и теги.">
                {(baseFieldAttrs) => (
                  <Input {...baseFieldAttrs} value={draft.branch ?? ""}
                    onChange={(event) => patch({ branch: event.target.value || undefined })} />
                )}
              </FormField>
            </Fieldset>
            {connection.can_manage_protected_branch_updates === true && (
              <Fieldset disabled={!writable || !!connection.active_run || draft.direction !== "pull"}
                legend="Ветки проекта">
                <Checkbox
                  label="Обновлять защищённые ветки из доверенного источника"
                  checked={draft.protected_branch_updates === "source_fast_forward"}
                  onCheckedChange={(checked) => patch({ protected_branch_updates: checked === true ? "source_fast_forward" : "blocked" })}
                />
                <p className="text-xs text-text-secondary">Только получение и fast-forward; расходящаяся история требует PR.</p>
              </Fieldset>
            )}
            {!policyEditable && (
              <Notice>Подключением к доверенному источнику управляет администратор. Запуск синхронизации доступен по вашим правам.</Notice>
            )}
            <Fieldset
              disabled={!writable || !!connection.active_run}
              legend={"Способ запуска"}
            >
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                {launchModes.map(({ automatic, title, detail }) => (
                  <Radio
                    key={String(automatic)}
                    appearance="card"
                    name="automatic"
                    aria-label={`${title} ${detail}`}
                    checked={draft.automatic === automatic}
                    onCheckedChange={() => patch({ automatic })}
                  >
                    <span>
                      <strong className="block text-sm">{title}</strong>
                      <span className="text-xs text-text-secondary">{detail}</span>
                    </span>
                  </Radio>
                ))}
              </div>
            </Fieldset>
            <p className="text-xs text-text-secondary">
              {draft.protected_branch_updates === 'source_fast_forward'
                ? 'Защищённые ветки обновляет доверенный источник, только fast-forward.'
                : 'Защищённые ветки принимают изменения через обычный PR.'}
              Расходящаяся история и отличающиеся теги требуют ручного
              разрешения.
            </p>
            <ActionGroup align="start">
              <Button type="submit" disabled={!writable || !dirty}>
                Сохранить подключение
              </Button>
              <Button
                type="button"
                variant="outline"
                disabled={
                  !writable ||
                  (!token && (!connection.has_credential || endpointChanged))
                }
                onClick={() => void check()}
              >
                Проверить доступ
              </Button>
              {connection.active_run &&
                connection.settings.direction !== "disabled" && (
                  <Button
                    type="button"
                    variant="outline"
                    disabled={!writable}
                    onClick={() => {
                      setToken("");
                      patch({ ...connection.settings, direction: "disabled" });
                    }}
                  >
                    Отключить синхронизацию
                  </Button>
                )}
            </ActionGroup>
          </form>
        </TabsContent>
        <TabsContent value="history">
          <SyncHistory
            repository={connection.repository_id}
            connectionId={connection.id}
            active={!!connection.active_run}
          />
        </TabsContent>
      </Tabs>
      {feedback && (
        <Notice role="status" tone="neutral" appearance="inline">
          {feedback}
        </Notice>
      )}
      {runUncertain && (
        <Notice
          role="alert"
          tone="warning"
          appearance="panel"
          actions={
            <Button disabled={busy} onClick={() => void start()}>
              Проверить результат запуска
            </Button>
          }
        >
          <p>Ответ запуска неизвестен. Получите результат той же операции.</p>
        </Notice>
      )}
      {uncertain && (
        <Notice
          role="alert"
          tone="warning"
          appearance="panel"
          actions={
            <Button disabled={busy} onClick={() => void save()}>
              Проверить результат сохранения
            </Button>
          }
        >
          <p>
            Ответ сохранения неизвестен. Повторите ту же операцию для получения
            сохранённого результата.
          </p>
        </Notice>
      )}
      {conflict && (
        <Notice
          role="alert"
          tone="warning"
          appearance="panel"
          actions={
            <Button
              variant="outline"
              onClick={async () => {
                try {
                  const saved = await repositorySync.get(
                    connection.repository_id,
                    undefined,
                    connection.id,
                  );
                  cache.setQueryData(
                    [
                      "repository-sync",
                      connection.repository_id,
                      connection.id,
                    ],
                    saved,
                  );
                  setVersion(saved.version);
                  pending.current = null;
                  setConflict(false);
                } catch (error) {
                  setFeedback(message(error));
                }
              }}
            >
              Обновить сохранённую версию
            </Button>
          }
        >
          <p>
            Черновик сохранён на экране. Обновите сохранённую версию, проверьте
            изменения и повторите сохранение.
          </p>
        </Notice>
      )}
    </div>
  );
}

function SyncHistory({
  repository,
  connectionId,
  active,
}: {
  repository: string;
  connectionId: string;
  active: boolean;
}) {
  const cache = useQueryClient();
  const wasActive = useRef(active);
  const [params, setParams] = useSearchParams();
  const view = useViewSearch();
  const offset = offsetOf(params.get("runs_offset"));
  const runId = params.get("run_id") ?? "";
  const refsOffset = offsetOf(params.get("refs_offset"));
  const { ref: runsRef, minHeight: runsHeight, ...runs } = useOffsetResults({
    key: ["sync-runs", repository, connectionId, view],
    anchor: offset,
    rowHeight: 66,
    load: (limit, at, signal) => repositorySync.runs(repository, limit, at, signal, connectionId, view),
    refetchInterval: active ? 3000 : undefined,
    retainOnRefreshFailure: !view,
    onOffsetChange: (value) => update("runs_offset", String(value)),
  });
  const { ref: refsRef, minHeight: refsHeight, ...refs } = useOffsetResults({
    key: ["sync-refs", repository, connectionId, runId],
    anchor: refsOffset,
    enabled: !!runId,
    rowHeight: 64,
    load: async (limit, at, signal) => {
      const page = await repositorySync.refs(repository, runId, limit, at, signal, connectionId);
      return { ...page, items: page.items.map((item) => ({ ...item, id: item.ref_name })) };
    },
    refetchInterval: active ? 3000 : undefined,
    retainOnRefreshFailure: true,
    onOffsetChange: (value) => update("refs_offset", String(value)),
  });
  useEffect(() => {
    if (wasActive.current && !active) {
      void cache.invalidateQueries({ queryKey: ["sync-runs", repository] });
      void cache.invalidateQueries({ queryKey: ["sync-refs", repository] });
    }
    wasActive.current = active;
  }, [active, cache, repository]);
  function update(key: string, value: string) {
    const next = new URLSearchParams(params);
    next.set(key, value);
    if (key === "run_id") next.delete("refs_offset");
    setParams(next);
  }
  return (
    <div className="space-y-4">
      <PaginatedResults ref={runsRef} height={runsHeight}
        className="sm:max-h-[max(15rem,calc(100dvh_-_12rem))]"
        navigation={runs.first && runs.total > runs.size ? {
          ...runs.navigation,
          label: "История синхронизации",
          summary: syncRange(runs),
        } : undefined}>
      {(runs.unavailable || runs.refreshError) && (
        <Notice
          role="alert"
          tone="danger"
          appearance="panel"
          actions={
            <Button variant="outline" onClick={runs.retry}>
              Повторить
            </Button>
          }
        >
          История недоступна.{" "}
        </Notice>
      )}
      {runs.pending && <LoadingState message="Загружаем историю…" />}
      {runs.first && (
        <>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Запуск</TableHead>
                <TableHead>Источник</TableHead>
                <TableHead>Результат</TableHead>
                <TableHead>Подключение</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody data-page-rows>
              {runs.items.map((run: SyncRun) => (
                <TableRow key={run.id}>
                  <TableCell>
                    <Button
                      variant="link"
                      type="button"
                      className="text-left"
                      onClick={() => update("run_id", run.id)}
                    >
                      {time(run.created_at)}
                    </Button>
                  </TableCell>
                  <TableCell>{sources[run.source] ?? run.source}</TableCell>
                  <TableCell>
                    {runState(run)}
                    {run.message && (
                      <p className="text-xs">
                        {diagnostics[run.message] ?? run.message}
                      </p>
                    )}
                  </TableCell>
                  <TableCell>
                    <span className="break-all text-xs">
                      {remote(run.settings)} · v{run.connection_version}
                    </span>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </>
      )}
      </PaginatedResults>
      {runId && (
        <section className="space-y-3">
          <SectionHeader title={<>Результаты веток и тегов</>} />
          <PaginatedResults ref={refsRef} height={refsHeight}
            className="sm:max-h-[max(15rem,calc(100dvh_-_12rem))]"
            navigation={refs.first && refs.total > refs.size ? {
              ...refs.navigation,
              label: "Результаты веток и тегов",
              summary: syncRange(refs),
            } : undefined}>
          {(refs.unavailable || refs.refreshError) && (
            <Notice
              role="alert"
              tone="danger"
              appearance="panel"
              actions={
                <Button variant="outline" onClick={refs.retry}>
                  Повторить
                </Button>
              }
            >
              Результаты недоступны.{" "}
            </Notice>
          )}
          {refs.pending && <LoadingState message="Загружаем результаты…" />}
          {refs.first && (
            <>
              <Table
                className="min-w-[45rem]"
                tabIndex={0}
                aria-label="Результаты веток и тегов"
              >
                <TableHeader>
                  <TableRow>
                    <TableHead>Ref</TableHead>
                    <TableHead>Передача</TableHead>
                    <TableHead>Сравнение SHA</TableHead>
                    <TableHead>Результат</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody data-page-rows>
                  {refs.items.map((reference) => (
                    <TableRow key={reference.ref_name}>
                      <TableCell className="min-w-60 break-all">
                        {reference.ref_name}
                      </TableCell>
                      <TableCell>
                        {reference.direction === "pull"
                          ? "Внешний → Forge"
                          : reference.direction === "push"
                            ? "Forge → внешний"
                            : "—"}
                      </TableCell>
                      <TableCell technical size="sm">
                        {reference.old_sha?.slice(0, 12) ?? "∅"} →{" "}
                        {reference.new_sha?.slice(0, 12) ?? "∅"}
                      </TableCell>
                      <TableCell>
                        {states[reference.state] ?? "Неизвестный результат"}
                        {reference.reason && (
                          <p className="text-xs">
                            {reference.reason === "protected_branch" ||
                            reference.reason === "provider_protected_branch"
                              ? "Нужен обычный PR"
                              : reference.reason === "access_denied"
                                ? "Проверьте права токена на запись"
                                : reference.reason === "ci_non_commit_tag"
                                  ? "Тег без коммита: пайплайн не запускается"
                                  : reference.reason === "outcome_unknown"
                                    ? "Ожидается сверка фактического SHA"
                                    : "Изменения требуют проверки"}
                          </p>
                        )}
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </>
          )}
          </PaginatedResults>
        </section>
      )}
    </div>
  );
}
