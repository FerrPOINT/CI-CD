import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useInfiniteQuery } from "@tanstack/react-query";
import { Navigate, useParams } from "react-router";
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
import { readViewSelection, transportViewSelection, useViewSearch, withNamespaceLocation } from "@pdlc/ui/lib";
import { ApiError, api } from "@/api/client";
import { sessionRevision } from "@/api/auth";
import type { components } from "@/api/schema";
import { readWorkspaceSection, workspaceLocation, workspacePath } from "@/api/workspaces";
import { WorkspaceLinks } from "@/widgets/workspace-links";
export function SpacesPage() {
  const { section } = useParams();
  const view = useViewSearch();
  const selected = readViewSelection(view);
  const target = readWorkspaceSection(section === "overview" ? "" : section);
  if (section && (target === undefined || !selected.ok || selected.selection.projects?.length !== 1)) {
    return <ErrorState message="Некорректная ссылка на раздел проекта." />;
  }
  return <SpaceCatalog key={section ? view : "spaces"} section={section ? target : undefined} view={view} />;
}

function SpaceCatalog({ section, view }: { section?: string; view: string }) {
  const { t } = useTranslation();
  const [search, setSearch] = useState("");
  const { ref: resultsRef, size, height, mobile, ready } = usePageCapacity(72, 100);
  const [page, setPage] = useState({ view, offset: 0 });
  const offset = alignPageOffset(page.view === view ? page.offset : 0, size);
  const setOffset = (offset: number) => setPage({ view, offset });
  const currentPage = offset / size + 1;
  const catalog = useInfiniteQuery({
    queryKey: [
      "workspace-spaces",
      sessionRevision(),
      view,
      search,
      mobile,
      mobile ? 0 : offset,
      mobile ? 0 : size,
    ],
    enabled: ready,
    initialPageParam: mobile ? 0 : offset,
    queryFn: ({ pageParam, signal }) =>
      api<components["schemas"]["WorkspaceSpacePage"]>(
        transportViewSelection(
          `/workspace-spaces?limit=${size}&offset=${pageParam}&search=${encodeURIComponent(search)}`,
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
  const pending = catalog.isPending || (!mobile && catalog.isFetching);
  const pages = unavailable || pending ? [] : (catalog.data?.pages ?? []);
  const spaces = Array.from(
    new Map(
      pages
        .flatMap((data) => data.items)
        .map((space) => [workspacePath(workspaceLocation(space)), space]),
    ).values(),
  );
  const total = pages[0]?.total ?? 0;
  if (section !== undefined && total === 1 && !search && spaces.length === 1) {
    const ref = workspaceLocation(spaces[0]);
    return <Navigate replace to={transportViewSelection(workspacePath(ref, section), view)} />;
  }
  return (
    <div className="space-y-5">
      <PageHeader
        title={section === undefined ? "Пространства" : "Пространства проекта"}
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
        ref={resultsRef}
        className="flex flex-col"
        style={{ minHeight: mobile ? undefined : height }}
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
                          workspacePath(workspaceLocation(space), section),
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
              <EmptyState message={section === undefined
                ? "В каталоге Forge пока нет пространств."
                : "Нет доступных пространств проекта."} />
            )}
          </>
        )}
        <div className="mt-auto">
          <AdaptivePageNavigation
            mobile={mobile}
            page={mobile ? pages.length : currentPage}
            hasNext={catalog.hasNextPage}
            pending={catalog.isFetching}
            loadMore={() => void catalog.fetchNextPage()}
            loadMoreError={loadMoreError}
            onPageChange={(nextPage) =>
              setOffset((nextPage - 1) * size)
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
