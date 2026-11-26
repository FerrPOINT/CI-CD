import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useInfiniteQuery } from "@tanstack/react-query";
import {
  Button,
  ResourceListDescription,
  EmptyState,
  ResourceListTitle,
  AdaptivePageNavigation,
  usePageCapacity,
  alignPageOffset,
  PageHeader,
  Input,
  ProjectAvatar,
  NamespaceLink as Link,
  ResourceList,
  ResourceListRow,
  LoadingState,
  ErrorState,
} from "@pdlc/ui/ui";
import { transportViewSelection, withNamespaceLocation } from "@pdlc/ui/lib";
import { useViewSearch } from "@pdlc/ui/lib";
import { ApiError, api } from "@/api/client";
import { sessionRevision } from "@/api/auth";
import type { components } from "@/api/schema";
import { workspaceLocation, workspacePath } from "@/api/workspaces";
import { WorkspaceLinks } from "@/widgets/workspace-links";
export function SpacesPage() {
  const { t } = useTranslation();
  const [search, setSearch] = useState("");
  const view = useViewSearch();
  const capacity = usePageCapacity(72, 100);
  const [page, setPage] = useState({ view, offset: 0 });
  const offset = alignPageOffset(page.view === view ? page.offset : 0, capacity.size);
  const setOffset = (offset: number) => setPage({ view, offset });
  const currentPage = Math.ceil(offset / capacity.size) + 1;
  const catalog = useInfiniteQuery({
    queryKey: [
      "workspace-spaces",
      sessionRevision(),
      view,
      search,
      capacity.mobile,
      capacity.mobile ? 0 : offset,
      capacity.mobile ? 0 : capacity.size,
    ],
    enabled: capacity.ready,
    initialPageParam: capacity.mobile ? 0 : offset,
    queryFn: ({ pageParam, signal }) =>
      api<components["schemas"]["WorkspaceSpacePage"]>(
        transportViewSelection(
          `/workspace-spaces?limit=${capacity.size}&offset=${pageParam}&search=${encodeURIComponent(search)}`,
          view,
        ),
        { signal },
      ),
    getNextPageParam: (last, _pages, pageOffset) => {
      const next = pageOffset + last.items.length;
      return next > pageOffset && next < last.total ? next : undefined;
    },
  });
  const loadMoreError =
    catalog.isFetchNextPageError &&
    catalog.error instanceof ApiError &&
    (catalog.error.kind === "network" || catalog.error.status >= 500);
  const unavailable = catalog.isError && !loadMoreError;
  const pending = catalog.isPending || (!capacity.mobile && catalog.isFetching);
  const pages = unavailable || pending ? [] : (catalog.data?.pages ?? []);
  const spaces = Array.from(
    new Map(
      pages
        .flatMap((data) => data.items)
        .map((space) => [workspacePath(workspaceLocation(space)), space]),
    ).values(),
  );
  const total = pages[0]?.total ?? 0;
  return (
    <div className="space-y-5">
      <PageHeader
        title="Пространства"
        actions={
          <>
            <WorkspaceLinks />
          </>
        }
      />
      <Input
        aria-label="Поиск пространств"
        placeholder="Поиск по имени или ключу…"
        value={search}
        onChange={(event) => {
          setSearch(event.target.value);
          setOffset(0);
        }}
        className="max-w-md"
      />
      <div
        ref={capacity.ref}
        className="flex flex-col"
        style={{ minHeight: capacity.mobile ? undefined : capacity.height }}
      >
        {pending ? (
          <LoadingState message="Загружаем пространства…" />
        ) : unavailable ? (
          <ErrorState
            message="Каталог пространств недоступен"
            onRetry={() => void catalog.refetch()}
          />
        ) : (
          <>
            <ResourceList asChild variant="bordered" density="comfortable">
              <ul>
                {spaces.map((space) => (
                  <ResourceListRow
                    asChild
                    key={workspacePath(workspaceLocation(space))}
                  >
                    <li className="flex flex-wrap items-center gap-3">
                      <Link
                        className="flex min-w-0 flex-1 flex-wrap items-center gap-3"
                        to={withNamespaceLocation(
                          workspacePath(workspaceLocation(space)),
                          workspaceLocation(space),
                        )}
                      >
                        <ProjectAvatar projectKey={space.slug} size="md" />
                        <div className="min-w-0 flex-1">
                          <ResourceListTitle asChild>
                            <span>{space.name}</span>
                          </ResourceListTitle>
                          <ResourceListDescription asChild>
                            <p>
                              {space.slug} ·{" "}
                              {space.state === "archiving"
                                ? "Архивируется"
                                : "Активно"}
                            </p>
                          </ResourceListDescription>
                        </div>
                        <ResourceListDescription asChild>
                          <span>
                            {space.group_id ? (
                              <>
                                {space.repositories != null &&
                                  `Репозитории: ${space.repositories} · `}
                                Git-группа {space.group_slug}
                              </>
                            ) : (
                              "Git не подключён"
                            )}
                          </span>
                        </ResourceListDescription>
                        <ResourceListDescription asChild>
                          <span>
                            {space.latest_status
                              ? t(`pipelines.${space.latest_status}`, {
                                  defaultValue: space.latest_status,
                                })
                              : "Нет запусков"}
                          </span>
                        </ResourceListDescription>
                      </Link>
                      <Button asChild variant="outline" size="sm">
                        <Link
                          aria-label={`Стенды и workspace пространства ${space.slug}`}
                          to={withNamespaceLocation(
                            workspacePath(
                              workspaceLocation(space),
                              "development-workspaces",
                            ),
                            workspaceLocation(space),
                          )}
                        >
                          Стенды и workspace
                        </Link>
                      </Button>
                    </li>
                  </ResourceListRow>
                ))}
              </ul>
            </ResourceList>
            {spaces.length === 0 && (
              <EmptyState message="В каталоге Forge пока нет пространств." />
            )}
          </>
        )}
        <div className="mt-auto">
          <AdaptivePageNavigation
            mobile={capacity.mobile}
            page={capacity.mobile ? pages.length : currentPage}
            hasNext={catalog.hasNextPage}
            pending={catalog.isFetching}
            loadMore={() => void catalog.fetchNextPage()}
            loadMoreError={loadMoreError}
            onPageChange={(nextPage) =>
              setOffset(
                nextPage < currentPage
                  ? Math.max(0, offset - capacity.size)
                  : offset + capacity.size,
              )
            }
            label="Страницы пространств"
            previousLabel="Назад"
            nextLabel="Далее"
            summary={
              pending
                ? "Загрузка…"
                : unavailable
                  ? "Число пространств недоступно"
                  : `Показано ${spaces.length} из ${total}`
            }
          />
        </div>
      </div>
    </div>
  );
}
