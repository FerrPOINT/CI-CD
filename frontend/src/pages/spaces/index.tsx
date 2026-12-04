import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Navigate, useLocation, useParams } from "react-router";
import {
  Button,
  ResourceListDescription,
  EmptyState,
  ResourceListTitle,
  AdaptivePageNavigation,
  PageHeader,
  Input,
  ProjectAvatar,
  NamespaceLink as Link,
  ResourceList,
  ResourceListRow,
  LoadingState,
  ErrorState,
} from "@pdlc/ui/ui";
import { transportViewSelection, useViewSearch, withNamespaceLocation } from "@pdlc/ui/lib";
import { api } from "@/api/client";
import type { components } from "@/api/schema";
import { readWorkspaceSection, workspaceKey, workspaceLocation, workspacePath } from "@/api/workspaces";
import { useOffsetResults } from "@/shared/lib/offset-results";
import { WorkspaceLinks } from "@/widgets/workspace-links";
import { projectViewPath, readProjectView } from "@/shared/lib/project-view";
export function SpacesPage() {
  const { section } = useParams();
  const view = useViewSearch();
  const { search } = useLocation();
  if (!section) return <SpaceCatalog view={view} search={search} project={null} />;
  const selected = readProjectView(search);
  const target = readWorkspaceSection(section === "overview" ? "" : section);
  if (target === undefined || !selected.ok || !selected.project) {
    return <ErrorState message="Некорректная ссылка на раздел проекта." />;
  }
  return <SpaceCatalog key={selected.view} section={target} view={selected.view} search={search} project={selected.project} />;
}

function SpaceCatalog({ section, view, search: locationSearch, project }: {
  section?: string;
  view: string;
  search: string;
  project: string | null;
}) {
  const { t } = useTranslation();
  const [search, setSearch] = useState("");
  const [page, setPage] = useState({ view, offset: 0 });
  const setOffset = (offset: number) => setPage({ view, offset });
  const { ref: resultsRef, minHeight, ...catalog } = useOffsetResults({
    key: ["workspace-spaces", "catalog", view, search],
    anchor: page.view === view ? page.offset : 0,
    rowHeight: 72,
    onOffsetChange: setOffset,
    load: async (limit, offset, signal) => {
      const result = await api<components["schemas"]["WorkspaceSpacePage"]>(
        transportViewSelection(
          `/workspace-spaces?limit=${limit}&offset=${offset}&search=${encodeURIComponent(search)}`,
          view,
        ),
        { signal },
      );
      return {
        ...result,
        items: result.items.map((space) => ({
          ...space,
          id: workspaceKey(workspaceLocation(space)),
        })),
      };
    },
  });
  if (section !== undefined && catalog.total === 1 && !search && catalog.items.length === 1) {
    const ref = workspaceLocation(catalog.items[0]);
    return <Navigate replace to={projectViewPath(workspacePath(ref, section), locationSearch, project)} />;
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
        style={{ height: minHeight }}
      >
        <div
          data-page-viewport
          className={catalog.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}
        >
        {catalog.pending ? (
          <LoadingState message="Загружаем пространства…" />
        ) : catalog.unavailable ? (
          <ErrorState
            message="Каталог пространств недоступен"
            onRetry={catalog.retry}
          />
        ) : (
          <>
            <ResourceList asChild variant="bordered" density="comfortable">
              <ul data-page-rows={catalog.items.length > 0 || undefined}>
                {catalog.items.map((space) => (
                  <ResourceListRow
                    asChild
                    key={space.id}
                  >
                    <li className="flex flex-wrap items-center gap-3">
                      <Link
                        className="flex min-w-0 flex-1 flex-wrap items-center gap-3"
                        to={withNamespaceLocation(
                          projectViewPath(workspacePath(workspaceLocation(space), section), locationSearch, project),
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
                            projectViewPath(
                              workspacePath(workspaceLocation(space), "development-workspaces"),
                              locationSearch,
                              project,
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
            {catalog.items.length === 0 && (
              <EmptyState message={section === undefined
                ? "В каталоге Forge пока нет пространств."
                : "Нет доступных пространств проекта."} />
            )}
          </>
        )}
        </div>
        {catalog.first && (catalog.total > 0 || catalog.navigation.mobile) && (
          <AdaptivePageNavigation
            {...catalog.navigation}
            className="shrink-0"
            compact
            label="Страницы пространств"
            previousLabel="Назад"
            nextLabel="Далее"
            summary={`Найдено ${catalog.total}`}
          />
        )}
      </div>
    </div>
  );
}
