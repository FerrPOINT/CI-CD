import {
  ResourceListDescription,
  EmptyState,
  AdaptivePageNavigation,
  CardTitle,
  Card,
  CardContent,
  LoadingState,
  NamespaceLink as Link,
  Button,
  Input,
  Select,
  Dialog,
  DialogContent,
  DialogTitle,
  Notice,
  TextLink,
  FormField,
} from "@pdlc/ui/ui";
import { useState, type FormEvent } from "react";
import { useSearchParams } from "react-router";

import { useQueryClient } from "@tanstack/react-query";

import {
  type NamespaceLocation,
  useSessionCommand,
  withNamespaceLocation,
} from "@pdlc/ui/lib";
import { api } from "@/api/client";
import { useViewSearch } from "@pdlc/ui/lib";
import { transportViewSelection } from "@pdlc/ui/lib";
import { catalogErrorMessage } from "@/api/catalog-errors";
import { useAuth } from "@/shared/auth/auth-provider";
import type { components } from "@/api/schema";
import { AttachRepository } from "./attach-repository";
import { useOffsetResults } from "@/shared/lib/offset-results";
type CreateRepository = components["schemas"]["CreateRepository"];
export function WorkspaceRepositories({
  namespace,
  groupId,
  writable,
}: {
  namespace: NamespaceLocation;
  groupId: string;
  writable: boolean;
}) {
  const cache = useQueryClient();
  const { session } = useAuth();
  const [params, setParams] = useSearchParams();
  const view = useViewSearch();
  const requestedOffset = Number(params.get("repository_offset"));
  const offset =
    Number.isSafeInteger(requestedOffset) && requestedOffset >= 0
      ? requestedOffset
      : 0;
  const search = params.get("repository_search") ?? "";
  function setOffset(value: number, replace?: boolean) {
    setParams((current) => {
      const next = new URLSearchParams(current);
      if (value) next.set("repository_offset", String(value));
      else next.delete("repository_offset");
      return next;
    }, { replace });
  }
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [kind, setKind] = useState<"hosted" | "external" | "existing">(
    "hosted",
  );
  const journal = useSessionCommand<CreateRepository>(
    `forge:repository-create:${session?.subject}:${namespace.registry_instance_id}:${namespace.namespace_id}`,
  );
  const [adding, setAdding] = useState(() => Boolean(journal.command));
  const effectiveKind = journal.command?.kind ?? kind;
  const { ref: listRef, minHeight, ...repositories } = useOffsetResults({
    key: [
      "namespace-repositories",
      namespace.registry_instance_id,
      namespace.namespace_id,
      groupId,
      search,
      view,
    ],
    anchor: offset,
    rowHeight: 84,
    measureRows: true,
    onOffsetChange: setOffset,
    load: (limit, offset, signal) =>
      api<components["schemas"]["CatalogPage"]>(
        transportViewSelection(
          `/git-groups/${groupId}/repositories?limit=${limit}&offset=${offset}&search=${encodeURIComponent(search)}`,
          view,
        ),
        { signal },
      ),
  });
  async function create(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = event.currentTarget;
    if (!writable) {
      setError("Изменения репозиториев в этом пространстве приостановлены.");
      return;
    }
    if (!session?.subject) {
      setError("Для создания требуется действующая SSO-сессия");
      return;
    }
    const data = new FormData(form);
    const command = journal.capture({
      id: crypto.randomUUID(),
      slug: String(data.get("slug")),
      kind,
      visibility: String(data.get("visibility")),
      external_url:
        kind === "external" ? String(data.get("external_url")) : null,
      provider_refs: {},
    });
    setBusy(true);
    setError(undefined);
    try {
      await api(`/git-groups/${groupId}/repositories`, {
        method: "POST",
        body: JSON.stringify(command),
      });
      journal.clear(command);
      form.reset();
      setAdding(false);
      await cache.invalidateQueries({
        queryKey: [
          "namespace-repositories",
          namespace.registry_instance_id,
          namespace.namespace_id,
        ],
      });
      await cache.invalidateQueries({
        queryKey: [
          "workspace-summary",
          namespace.registry_instance_id,
          namespace.namespace_id,
        ],
      });
    } catch (e) {
      setError(catalogErrorMessage(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="text-sm text-text-muted">
          {writable
            ? "Репозитории пространства"
            : "Изменения репозиториев в этом пространстве приостановлены."}
        </p>
        {writable && (
          <Button type="button" onClick={() => setAdding(true)}>
            {journal.command ? "Проверить создание" : "Добавить репозиторий"}
          </Button>
        )}
      </div>
      <Input
        aria-label="Поиск репозиториев проекта"
        placeholder="Поиск репозиториев…"
        value={search}
        onChange={(event) => {
          setParams(
            (current) => {
              const next = new URLSearchParams(current);
              if (event.target.value)
                next.set("repository_search", event.target.value);
              else next.delete("repository_search");
              next.delete("repository_offset");
              return next;
            },
            { replace: true },
          );
        }}
        className="max-w-md"
      />
      <div
        ref={listRef}
        className="flex flex-col"
        style={{ height: minHeight }}
      >
        <div
          data-page-viewport
          className={
            repositories.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"
          }
        >
          {repositories.pending ? (
            <LoadingState message="Загружаем репозитории…" />
          ) : repositories.unavailable ? (
            <Notice
              role="alert"
              tone="danger"
              appearance="inline"
              actions={
                <Button type="button" variant="outline" onClick={repositories.retry}>
                  Повторить
                </Button>
              }
            >
              Каталог репозиториев недоступен.
            </Notice>
          ) : (
            <div
              className="grid gap-3 md:grid-cols-2 xl:grid-cols-3"
              data-page-rows={repositories.items.length > 0 || undefined}
            >
              {repositories.items.map((repo) => (
                <Card asChild key={repo.id}>
                  <article>
                    <CardContent className="space-y-3">
                      <CardTitle asChild>
                        <h2>
                          <TextLink asChild>
                            <Link
                              to={withNamespaceLocation(
                                `/catalog/repositories/${repo.id}`,
                                namespace,
                              )}
                            >
                              {repo.public_name}
                            </Link>
                          </TextLink>
                        </h2>
                      </CardTitle>
                      <ResourceListDescription asChild>
                        <p className="mt-2">
                          {repo.kind === "hosted" ? "Git в Forge" : "Внешний Git"}{" "}
                          ·{" "}
                          {repo.availability
                            ? "Git-хранилище недоступно"
                            : repo.ready
                              ? "Подключён"
                              : "Инициализируется"}
                        </p>
                      </ResourceListDescription>
                      <div className="flex flex-wrap gap-3 text-sm">
                        {[
                          ["pipelines", "Пайплайны"],
                          ["deployments", "Деплои"],
                          ["configurations", "CI-конфигурации"],
                        ].map(([tab, label]) => (
                          <TextLink asChild>
                            <Link
                              key={tab}

                              to={withNamespaceLocation(
                                `/catalog/repositories/${repo.id}?tab=${tab}`,
                                namespace,
                              )}
                            >
                              {label}
                            </Link>
                          </TextLink>
                        ))}
                      </div>
                    </CardContent>
                  </article>
                </Card>
              ))}
              {repositories.items.length === 0 && (
                <EmptyState
                  message={
                    search ? "Репозитории не найдены." : "Репозиториев пока нет."
                  }
                  action={
                    search && (
                      <Button
                        variant="outline"
                        onClick={() =>
                          setParams((current) => {
                            const next = new URLSearchParams(current);
                            next.delete("repository_search");
                            next.delete("repository_offset");
                            return next;
                          })
                        }
                      >
                        Сбросить поиск
                      </Button>
                    )
                  }
                />
              )}
            </div>
          )}
        </div>
        {(repositories.total > 0 || repositories.navigation.mobile) && (
          <AdaptivePageNavigation
            {...repositories.navigation}
            className="shrink-0"
            compact
            summary={`Найдено ${repositories.total}`}
            label="Страницы репозиториев"
            previousLabel="Назад"
            nextLabel="Далее"
          />
        )}
      </div>
      {writable && (
        <Dialog
          open={adding}
          onOpenChange={(open) => {
            if (!busy) setAdding(open);
          }}
        >
          <DialogContent aria-describedby={undefined}>
            <DialogTitle>
              {journal.command
                ? "Проверить создание репозитория"
                : "Добавить репозиторий"}
            </DialogTitle>
            <FormField id="repository-action" label={"Действие"}>
              {(baseFieldAttrs) => (
                <Select
                  {...baseFieldAttrs}
                  value={effectiveKind}
                  disabled={busy || !!journal.command}
                  onValueChange={(nextValue) =>
                    setKind(nextValue as typeof kind)
                  }
                  options={[
                    { value: "hosted", label: "Создать Git в Forge" },
                    { value: "external", label: "Подключить внешний Git" },
                    {
                      value: "existing",
                      label: "Подключить существующий репозиторий Forge",
                    },
                  ]}
                />
              )}
            </FormField>
            {effectiveKind === "existing" ? (
              <AttachRepository
                groupId={groupId}
                namespace={namespace}
                onAttached={() => setAdding(false)}
              />
            ) : (
              <Card asChild className="max-w-xl">
                <form onSubmit={create}>
                  <CardContent className="space-y-4">
                    <FormField id="repo-slug" label={"Имя репозитория"}>
                      {(baseFieldAttrs) => (
                        <Input
                          {...baseFieldAttrs}
                          name="slug"
                          required
                          defaultValue={journal.command?.slug}
                          disabled={busy || !!journal.command}
                        />
                      )}
                    </FormField>
                    {effectiveKind === "external" && (
                      <FormField id="external-url" label={"Git URL"}>
                        {(baseFieldAttrs) => (
                          <Input
                            {...baseFieldAttrs}
                            name="external_url"
                            required
                            defaultValue={journal.command?.external_url ?? ""}
                            disabled={busy || !!journal.command}
                          />
                        )}
                      </FormField>
                    )}
                    <FormField id="visibility" label={"Видимость Git"}>
                      {(baseFieldAttrs) => (
                        <Select
                          {...baseFieldAttrs}
                          name="visibility"
                          defaultValue={
                            journal.command?.visibility ?? "private"
                          }
                          disabled={busy || !!journal.command}
                          options={[
                            { value: "private", label: "По авторизации" },
                            { value: "public", label: "Публичное чтение" },
                          ]}
                        />
                      )}
                    </FormField>
                    {error && (
                      <Notice role="alert" tone="danger" appearance="inline">
                        {error}. Проверьте результат создания, прежде чем
                        продолжить.
                      </Notice>
                    )}
                    <Button disabled={busy}>
                      {busy
                        ? "Добавляем…"
                        : journal.command
                          ? "Проверить создание"
                          : "Добавить"}
                    </Button>
                  </CardContent>
                </form>
              </Card>
            )}
          </DialogContent>
        </Dialog>
      )}
    </div>
  );
}
