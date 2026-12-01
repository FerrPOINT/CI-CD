import { useApplicationAccess } from "@pdlc/ui/auth";
import { useState } from "react";
import {
  ResourceListDescription,
  EmptyState,
  AdaptivePageNavigation,
  PageHeader,
  CardTitle,
  Card,
  CardContent,
  Input,
  NamespaceLink as Link,
  LoadingState,
  ErrorState,
  TextLink,
} from "@pdlc/ui/ui";
import { transportViewSelection, withNamespaceLocation } from "@pdlc/ui/lib";
import { useViewSearch } from "@pdlc/ui/lib";
import { api } from "@/api/client";
import type { components } from "@/api/schema";
import { useOffsetResults } from "@/shared/lib/offset-results";
export function RepositoriesPage() {
  const canAdmin = useApplicationAccess()?.permits([], true) === true;
  const view = useViewSearch();
  const [page, setPage] = useState({ view, offset: 0 });
  const offset = page.view === view ? page.offset : 0;
  const setOffset = (offset: number) => setPage({ view, offset });
  const [search, setSearch] = useState("");
  const { ref: listRef, minHeight, ...catalog } = useOffsetResults({
    key: ["repository-catalog", view, search],
    anchor: offset,
    rowHeight: 72,
    measureRows: true,
    onOffsetChange: setOffset,
    load: (limit, offset, signal) =>
      api<components["schemas"]["CatalogPage"]>(
        transportViewSelection(
          `/catalog/repositories?limit=${limit}&offset=${offset}&search=${encodeURIComponent(search)}`,
          view,
        ),
        { signal },
      ),
  });
  return (
    <div className="space-y-5">
      <PageHeader
        title="Репозитории"
        actions={
          <>
            {canAdmin && (
              <TextLink asChild>
                <Link to="/spaces">Добавить репозиторий в проект</Link>
              </TextLink>
            )}
          </>
        }
      />
      <Input
        className="max-w-md"
        aria-label="Поиск репозиториев"
        placeholder="Поиск репозиториев…"
        value={search}
        onChange={(event) => {
          setSearch(event.target.value);
          setOffset(0);
        }}
      />
      <div
        ref={listRef}
        className="flex flex-col"
        style={{ height: minHeight }}
      >
        <div
          data-page-viewport
          className={
            catalog.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"
          }
        >
          {catalog.pending ? (
            <LoadingState message="Загружаем репозитории…" />
          ) : catalog.unavailable ? (
            <ErrorState message="Каталог недоступен." onRetry={catalog.retry} />
          ) : (
            <div
              className="grid gap-3 md:grid-cols-2 xl:grid-cols-3"
              data-page-rows={catalog.items.length > 0 || undefined}
            >
              {catalog.items.map((repo) => (
                <Card asChild interactive key={repo.id}>
                  <Link
                    to={withNamespaceLocation(
                      `/catalog/repositories/${repo.id}`,
                      repo.namespace ?? null,
                    )}
                  >
                    <CardContent>
                      <CardTitle asChild>
                        <h2>{repo.public_name}</h2>
                      </CardTitle>
                      <ResourceListDescription asChild>
                        <p className="mt-2">
                          {repo.kind === "hosted" ? "Git в Forge" : "Внешний Git"}{" "}
                          ·{" "}
                          {repo.availability
                            ? "Хранилище недоступно"
                            : !repo.namespace
                              ? "Не подключён к проекту"
                              : repo.state === "archived"
                                ? "В архиве"
                                : repo.ready
                                  ? "Подключён"
                                  : "Инициализируется"}
                        </p>
                      </ResourceListDescription>
                    </CardContent>
                  </Link>
                </Card>
              ))}
              {!catalog.items.length && (
                <EmptyState message="Репозиториев пока нет." />
              )}
            </div>
          )}
        </div>
        {(catalog.total > 0 || catalog.navigation.mobile) && (
          <AdaptivePageNavigation
            {...catalog.navigation}
            className="shrink-0"
            compact
            summary={`Найдено ${catalog.total}`}
            label="Страницы репозиториев"
            previousLabel="Назад"
            nextLabel="Далее"
          />
        )}
      </div>
    </div>
  );
}
