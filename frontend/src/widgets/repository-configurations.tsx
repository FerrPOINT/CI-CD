import { RequireAdministrator } from "@pdlc/ui/auth";
import { useState, type FormEvent } from "react";
import { useSearchParams } from "react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ResourceListDescription,
  Prose,
  ResourceListTitle,
  AdaptivePageNavigation,
  FormField,
  CardContent,
  Card,
  SectionHeader,
  Button,
  Input,
  Label,
  NamespaceLink as Link,
  SearchableSelect,
  Dialog,
  DialogContent,
  DialogTitle,
  ResourceList,
  ResourceListRow,
  LoadingState,
  Notice,
  TextLink,
} from "@pdlc/ui/ui";
import { useSessionCommand, useViewSearch } from "@pdlc/ui/lib";
import { api, ApiError } from "@/api/client";
import { catalogErrorMessage } from "@/api/catalog-errors";
import { listConfigurations, type Configuration } from "@/api/workspaces";
import { useOffsetResults } from "@/shared/lib/offset-results";
import type { components } from "@/api/schema";
import { useAuth } from "@/shared/auth/auth-provider";
type Command = components["schemas"]["CreateConfig"];
export function RepositoryConfigurations(props: {
  repositoryId: string;
  writable: boolean;
}) {
  return (
    <RequireAdministrator>
      <AdministrativeRepositoryConfigurations {...props} />
    </RequireAdministrator>
  );
}
function AdministrativeRepositoryConfigurations({
  repositoryId,
  writable,
}: {
  repositoryId: string;
  writable: boolean;
}) {
  const { session } = useAuth();
  const journal = useSessionCommand<Command>(
    `forge:config:${session?.subject}:${repositoryId}`,
  );
  const [management, setManagement] = useState<
    "create" | "attach" | "push" | null
  >(() => (journal.command ? "create" : null));
  const [params, setParams] = useSearchParams();
  const view = useViewSearch();
  const requestedOffset = Number(params.get("offset"));
  const { ref: listRef, minHeight, ...configs } = useOffsetResults({
    key: ["delivery-configurations", repositoryId, view],
    anchor: Number.isSafeInteger(requestedOffset) ? Math.max(0, requestedOffset) : 0,
    rowHeight: 72,
    measureRows: true,
    onOffsetChange: (offset, replace) => setParams((current) => {
      const next = new URLSearchParams(current);
      if (offset) next.set("offset", String(offset));
      else next.delete("offset");
      return next;
    }, { replace }),
    load: (limit, offset, signal) =>
      listConfigurations(repositoryId, limit, offset, "", view, signal),
  });
  const [unboundOffset, setUnboundOffset] = useState(0);
  const [unboundSearch, setUnboundSearch] = useState("");
  const unbound = useQuery({
    queryKey: [
      "delivery-configurations",
      undefined,
      unboundOffset,
      unboundSearch,
    ],
    enabled: writable && management === "attach",
    queryFn: ({ signal }) =>
      listConfigurations(
        undefined,
        50,
        unboundOffset,
        unboundSearch,
        "",
        signal,
      ),
  });
  const [attachConfiguration, setAttachConfiguration] = useState("");
  const [pushDraft, setPushDraft] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [choiceOffset, setChoiceOffset] = useState(0);
  const choices = useQuery({
    queryKey: ["push-config-choices", repositoryId, search, choiceOffset],
    enabled: writable && management === "push",
    queryFn: ({ signal }) =>
      listConfigurations(repositoryId, 50, choiceOffset, search, "", signal),
  });
  const push = useQuery({
    queryKey: ["push-config", repositoryId],
    enabled: writable && management === "push",
    queryFn: ({ signal }) =>
      api<components["schemas"]["PushConfig"]>(
        `/catalog/repositories/${repositoryId}/push-config`,
        { signal },
      ),
  });
  const cache = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const selectedPush = pushDraft ?? push.data?.configuration_id ?? "";
  const selected = useQuery({
    queryKey: ["delivery-config-label", selectedPush],
    enabled: writable && management === "push" && !!selectedPush,
    queryFn: ({ signal }) =>
      api<Configuration>(`/delivery-configurations/${selectedPush}`, {
        signal,
      }),
  });
  const selectedAttach = useQuery({
    queryKey: ["delivery-config-label", attachConfiguration],
    enabled: writable && management === "attach" && !!attachConfiguration,
    queryFn: ({ signal }) =>
      api<Configuration>(`/delivery-configurations/${attachConfiguration}`, {
        signal,
      }),
  });
  async function refresh() {
    await Promise.all([
      cache.invalidateQueries({ queryKey: ["delivery-configurations"] }),
      cache.invalidateQueries({
        queryKey: ["push-config-choices", repositoryId],
      }),
      cache.invalidateQueries({ queryKey: ["push-config", repositoryId] }),
      cache.invalidateQueries({ queryKey: ["workspace-summary"] }),
      cache.invalidateQueries({ queryKey: ["execution-empty-configurations"] }),
    ]);
  }
  async function execute(action: () => Promise<unknown>) {
    setBusy(true);
    setError(undefined);
    try {
      await action();
      await refresh();
    } catch (failure) {
      setError(catalogErrorMessage(failure));
    } finally {
      setBusy(false);
    }
  }
  async function create(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = event.currentTarget;
    const data = new FormData(form);
    const command = journal.capture({
      operation_id: crypto.randomUUID(),
      name: String(data.get("name")),
      default_branch: String(data.get("branch")),
    });
    await execute(async () => {
      try {
        await api<Configuration>(
          `/catalog/repositories/${repositoryId}/delivery-config-operations/${command.operation_id}`,
        );
      } catch (failure) {
        if (!(failure instanceof ApiError) || failure.status !== 404)
          throw failure;
        await api<Configuration>(
          `/catalog/repositories/${repositoryId}/delivery-configs`,
          {
            method: "POST",
            body: JSON.stringify(command),
          },
        );
      }
      journal.clear(command);
      form.reset();
      setManagement(null);
    });
  }
  return (
    <section className="space-y-4">
      <SectionHeader
        title={<>CI-конфигурации</>}
        actions={
          <>
            <Button
              type="button"
              disabled={!writable && !journal.command}
              onClick={() => {
                setError(undefined);
                setManagement("create");
              }}
            >
              {journal.command ? "Проверить создание" : "Создать конфигурацию"}
            </Button>
            {writable && (
              <>
                <Button
                  type="button"
                  variant="outline"
                  onClick={() => {
                    setError(undefined);
                    setManagement("attach");
                  }}
                >
                  Подключить конфигурацию
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  onClick={() => {
                    setError(undefined);
                    setManagement("push");
                  }}
                >
                  Автозапуск
                </Button>
              </>
            )}
          </>
        }
      />
      <div
        ref={listRef}
        className="flex flex-col"
        style={{ height: minHeight }}
      >
        <div
          data-page-viewport
          className={
            configs.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"
          }
        >
          {configs.pending ? (
            <LoadingState message="Загружаем конфигурации…" />
          ) : configs.unavailable ? (
            <Notice
              role="alert"
              tone="danger"
              appearance="inline"
              actions={
                <Button type="button" variant="outline" onClick={configs.retry}>
                  Повторить
                </Button>
              }
            >
              Конфигурации недоступны.
            </Notice>
          ) : (
            <ResourceList asChild variant="bordered" density="comfortable">
              <ul data-page-rows={configs.items.length > 0 || undefined}>
                {configs.items.map((config) => (
                  <ResourceListRow asChild key={config.id}>
                    <li className="flex flex-wrap items-center justify-between gap-3">
                      <div>
                        <ResourceListTitle asChild>
                          <p>{config.name}</p>
                        </ResourceListTitle>
                        <ResourceListDescription asChild technical>
                          <p>Ветка: {config.default_branch}</p>
                        </ResourceListDescription>
                      </div>
                      <div className="flex flex-wrap gap-3 text-sm">
                        {[
                          ["settings", "Настройки"],
                          ["pipelines", "Запуски"],
                          ["secrets", "Секреты"],
                          ["environments", "Окружения"],
                          ["schedules", "Расписания"],
                          ["webhooks", "Вебхуки"],
                          ["reports", "Отчёты"],
                        ].map(([path, label]) => (
                          <TextLink key={path} asChild>
                            <Link to={`/delivery-configs/${config.id}/${path}`}>
                              {label}
                            </Link>
                          </TextLink>
                        ))}
                      </div>
                    </li>
                  </ResourceListRow>
                ))}
                {!configs.total && (
                  <ResourceListRow asChild>
                    <li className="text-text-muted">Конфигураций пока нет.</li>
                  </ResourceListRow>
                )}
              </ul>
            </ResourceList>
          )}
        </div>
        {(configs.total > 0 || configs.navigation.mobile) && (
          <AdaptivePageNavigation
            {...configs.navigation}
            className="shrink-0"
            compact
            summary={`Найдено ${configs.total}`}
            label="Страницы CI-конфигураций"
            previousLabel="Назад"
            nextLabel="Далее"
          />
        )}
      </div>
      {error && management === null && (
        <Notice role="alert" tone="danger" appearance="inline">
          {error}
        </Notice>
      )}
      <Dialog
        open={management !== null}
        onOpenChange={(open) => {
          if (!open && !busy) setManagement(null);
        }}
      >
        <DialogContent aria-describedby={undefined}>
          <DialogTitle>
            {management === "create"
              ? "Создать CI-конфигурацию"
              : management === "attach"
                ? "Подключить CI-конфигурацию"
                : "Автозапуск при Git push"}
          </DialogTitle>
          {management === "create" && (
            <Card asChild className="max-w-xl">
              <form onSubmit={create}>
                <CardContent className="space-y-3">
                  <Label htmlFor="config-name">Название</Label>
                  <Input
                    id="config-name"
                    name="name"
                    required
                    maxLength={255}
                    disabled={!writable || busy || !!journal.command}
                    defaultValue={journal.command?.name}
                  />
                  <Label htmlFor="config-branch">Ветка по умолчанию</Label>
                  <Input
                    id="config-branch"
                    name="branch"
                    required
                    defaultValue={journal.command?.default_branch ?? "main"}
                    disabled={!writable || busy || !!journal.command}
                  />
                  {journal.command && (
                    <Notice tone="warning" appearance="inline">
                      Сначала проверим результат предыдущей операции.
                    </Notice>
                  )}
                  <Button disabled={busy || (!writable && !journal.command)}>
                    {journal.command ? "Проверить и продолжить" : "Создать"}
                  </Button>
                </CardContent>
              </form>
            </Card>
          )}
          {writable && (
            <>
              {management === "push" && (
                <Card asChild className="max-w-xl">
                  <form
                    onSubmit={(event) => {
                      event.preventDefault();
                      void execute(() =>
                        api(
                          `/catalog/repositories/${repositoryId}/push-config`,
                          {
                            method: "PUT",
                            body: JSON.stringify({
                              configuration_id: selectedPush || null,
                            }),
                          },
                        ).then(() => {
                          setPushDraft(null);
                          setManagement(null);
                        }),
                      );
                    }}
                  >
                    <CardContent className="space-y-3">
                      <Prose asChild>
                        <p>
                          Push запускает одну выбранную конфигурацию. Остальные
                          доступны вручную и по расписанию.
                        </p>
                      </Prose>
                      {push.isError || choices.isError ? (
                        <Notice role="alert" tone="danger" appearance="inline">
                          Настройки автозапуска недоступны.
                        </Notice>
                      ) : !push.data || !choices.data ? (
                        <LoadingState message="Загружаем настройки…" />
                      ) : (
                        <FormField
                          id={"push-configuration-" + repositoryId}
                          label={"Конфигурация"}
                        >
                          {(attrs) => (
                            <SearchableSelect
                              {...attrs}
                              label="Конфигурация автозапуска"
                              value={selectedPush}
                              selectedLabel={selected.data?.name}
                              placeholder="Отключён"
                              options={choices.data.items.map((config) => ({
                                value: config.id,
                                label: config.name,
                              }))}
                              search={search}
                              onSearch={(value) => {
                                setSearch(value);
                                setChoiceOffset(0);
                              }}
                              offset={choiceOffset}
                              pageSize={50}
                              total={choices.data.total}
                              onPage={setChoiceOffset}
                              onChange={setPushDraft}
                              disabled={busy}
                            />
                          )}
                        </FormField>
                      )}
                      <Button
                        disabled={
                          busy ||
                          !push.data ||
                          !choices.data ||
                          selectedPush === (push.data.configuration_id ?? "")
                        }
                      >
                        Сохранить автозапуск
                      </Button>
                    </CardContent>
                  </form>
                </Card>
              )}
              {management === "attach" && (
                <Card asChild className="max-w-xl">
                  <form
                    onSubmit={(event) => {
                      event.preventDefault();
                      void execute(() =>
                        api(
                          `/catalog/repositories/${repositoryId}/delivery-configs/${attachConfiguration}`,
                          { method: "PUT" },
                        ).then(() => {
                          setAttachConfiguration("");
                          setManagement(null);
                        }),
                      );
                    }}
                  >
                    <CardContent className="space-y-3">
                      <Prose asChild>
                        <p>Прежняя история и настройки сохраняются.</p>
                      </Prose>
                      {unbound.isError ? (
                        <Notice role="alert" tone="danger" appearance="inline">
                          Конфигурации недоступны.
                        </Notice>
                      ) : (
                        <FormField
                          id={"attach-configuration-" + repositoryId}
                          label={"Конфигурация"}
                        >
                          {(attrs) => (
                            <SearchableSelect
                              {...attrs}
                              label="Конфигурация подключения"
                              placeholder="Выберите конфигурацию"
                              allowEmpty={false}
                              value={attachConfiguration}
                              selectedLabel={selectedAttach.data?.name}
                              onChange={setAttachConfiguration}
                              options={(unbound.data?.items ?? []).map(
                                (config) => ({
                                  value: config.id,
                                  label: config.name,
                                }),
                              )}
                              loading={unbound.isPending}
                              search={unboundSearch}
                              onSearch={(value) => {
                                setUnboundSearch(value);
                                setUnboundOffset(0);
                              }}
                              offset={unboundOffset}
                              pageSize={50}
                              total={unbound.data?.total ?? 0}
                              onPage={setUnboundOffset}
                              disabled={busy}
                            />
                          )}
                        </FormField>
                      )}
                      <div className="flex gap-2">
                        <Button disabled={busy || !attachConfiguration}>
                          Подключить
                        </Button>
                      </div>
                    </CardContent>
                  </form>
                </Card>
              )}
            </>
          )}
          {error && (
            <Notice role="alert" tone="danger" appearance="inline">
              {error}
            </Notice>
          )}
        </DialogContent>
      </Dialog>
    </section>
  );
}
