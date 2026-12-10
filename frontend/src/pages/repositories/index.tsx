import { useApplicationAccess } from "@pdlc/ui/auth";
import { useCallback, useEffect, useState } from "react";
import {
  ResourceListDescription,
  EmptyState,
  PaginatedResults,
  PageHeader,
  CardTitle,
  Card,
  CardContent,
  Button,
  SearchInput,
  Notice,
  NamespaceLink as Link,
  LoadingState,
  ErrorState,
  TextLink,
} from "@pdlc/ui/ui";
import { transportViewSelection, useDebouncedValue, useViewSearch, withNamespaceLocation } from "@pdlc/ui/lib";
import { api } from "@/api/client";
import type { components } from "@/api/schema";
import { useOffsetResults } from "@/shared/lib/offset-results";
export function RepositoriesPage() {
  const canAdmin = useApplicationAccess()?.permits([], true) === true;
  const view = useViewSearch();
  const [page, setPage] = useState({ view, offset: 0, search: "" });
  const offset = page.view === view ? page.offset : 0;
  const setOffset = (offset: number) => setPage((current) => ({ ...current, view, offset }));
  const [searchInput, setSearchInput] = useState("");
  const settledSearch = useDebouncedValue(searchInput, 300);
  const applySearch = useCallback((search: string) => {
    setPage((current) => current.search === search ? current : { view, offset: 0, search });
  }, [view]);
  useEffect(() => {
    if (settledSearch === searchInput) applySearch(settledSearch);
  }, [applySearch, searchInput, settledSearch]);
  const changeSearchInput = (value: string) => {
    setSearchInput(value);
    if (!value) applySearch(value);
  };
  const { ref: listRef, minHeight, ...catalog } = useOffsetResults({
    key: ["repository-catalog", view],
    search: page.search,
    anchor: offset,
    rowHeight: 72,
    retainOnRefreshFailure: true,
    onOffsetChange: setOffset,
    load: (limit, offset, signal) =>
      api<components["schemas"]["CatalogPage"]>(
        transportViewSelection(
          `/catalog/repositories?limit=${limit}&offset=${offset}&search=${encodeURIComponent(page.search)}`,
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
      <SearchInput
        containerClassName="max-w-md"
        aria-label="Поиск репозиториев"
        placeholder="Поиск репозиториев…"
        value={searchInput}
        onChange={(event) => changeSearchInput(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !event.nativeEvent.isComposing) applySearch(searchInput);
        }}
        clear={searchInput ? { label: "Очистить поиск", onClear: () => changeSearchInput("") } : undefined}
      />
      <PaginatedResults
        ref={listRef}
        height={minHeight}
        navigation={catalog.total > catalog.size ? {
          ...catalog.navigation,
          summary: `Найдено ${catalog.total}`,
          label: "Страницы репозиториев",
          previousLabel: "Назад",
          nextLabel: "Далее",
        } : undefined}
      >
          {catalog.refreshError && (
            <Notice role="alert" appearance="inline" tone="warning">
              Не удалось обновить список репозиториев.
              <Button variant="outline" size="sm" onClick={catalog.retry}>Повторить</Button>
            </Notice>
          )}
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
      </PaginatedResults>
    </div>
  );
}
