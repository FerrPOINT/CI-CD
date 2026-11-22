import { useForgePermissions } from "@/shared/auth/application-policy";
import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  ResourceListDescription,
  EmptyState,
  PageNavigation,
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
export function RepositoriesPage() {
  const canAdmin = useForgePermissions()?.permits([], true) === true;
  const view = useViewSearch();
  const [page, setPage] = useState({ view, offset: 0 });
  const offset = page.view === view ? page.offset : 0;
  const setOffset = (offset: number) => setPage({ view, offset });
  const [search, setSearch] = useState("");
  const catalog = useQuery({
    queryKey: ["repository-catalog", view, search, offset],
    queryFn: ({ signal }) =>
      api<components["schemas"]["CatalogPage"]>(
        transportViewSelection(`/catalog/repositories?limit=50&offset=${offset}&search=${encodeURIComponent(search)}`, view),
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
                <Link to="/spaces">
                  Добавить репозиторий в проект
                </Link>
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
      {catalog.isPending ? (
        <LoadingState message="Загружаем репозитории…" />
      ) : catalog.isError ? (
        <ErrorState message="Каталог недоступен." />
      ) : (
        <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
          {catalog.data.items.map((repo) => (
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
                    {repo.kind === "hosted" ? "Git в Forge" : "Внешний Git"} ·{" "}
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
          {!catalog.data.items.length && (
            <EmptyState message="Репозиториев пока нет." />
          )}
        </div>
      )}
      <PageNavigation
        page={Math.ceil(offset / 50) + 1}
        hasNext={!!catalog.data && offset + 50 < catalog.data.total}
        onPageChange={(nextPage) =>
          setOffset(
            nextPage < Math.ceil(offset / 50) + 1
              ? Math.max(0, offset - 50)
              : offset + 50,
          )
        }
        label="Страницы репозиториев"
        previousLabel="Назад"
        nextLabel="Далее"
      />
    </div>
  );
}
