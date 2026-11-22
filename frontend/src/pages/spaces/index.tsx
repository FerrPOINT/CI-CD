import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useQuery } from "@tanstack/react-query";
import {
  Button,
  ResourceListDescription,
  EmptyState,
  ResourceListTitle,
  PageNavigation,
  PageHeader,
  Input,
  ProjectAvatar,
  NamespaceLink as Link,
  ResourceList,
  ResourceListRow,
  LoadingState,
  ErrorState,
} from "@pdlc/ui/ui";
import { withNamespaceLocation } from "@pdlc/ui/lib";
import { api } from "@/api/client";
import type { components } from "@/api/schema";
import { workspaceLocation, workspacePath } from "@/api/workspaces";
import { WorkspaceLinks } from "@/widgets/workspace-links";
export function SpacesPage() {
  const { t } = useTranslation();
  const [search, setSearch] = useState("");
  const [offset, setOffset] = useState(0);
  const catalog = useQuery({
    queryKey: ["workspace-spaces", search, offset],
    queryFn: ({ signal }) =>
      api<components["schemas"]["WorkspaceSpacePage"]>(
        `/workspace-spaces?limit=50&offset=${offset}&search=${encodeURIComponent(search)}`,
        { signal },
      ),
  });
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
      {catalog.isPending ? (
        <LoadingState message="Загружаем пространства…" />
      ) : catalog.isError ? (
        <ErrorState
          message={"Каталог пространств недоступен: " + catalog.error.message}
          onRetry={() => void catalog.refetch()}
        />
      ) : (
        <>
          <ResourceList asChild variant="bordered" density="comfortable">
            <ul>
              {catalog.data.items.map((space) => (
                <ResourceListRow asChild key={workspacePath(workspaceLocation(space))}>
                  <li className="flex flex-wrap items-center gap-3">
                    <Link
                      className="flex min-w-0 flex-1 flex-wrap items-center gap-3"
                      to={withNamespaceLocation(
                        workspacePath(workspaceLocation(space)) + "?project_scope=all",
                        workspaceLocation(space),
                      )}
                    >
                      <ProjectAvatar
                        projectKey={space.slug}
                        size="md"
                      />
                      <div className="min-w-0 flex-1">
                        <ResourceListTitle asChild><span >{space.name}</span></ResourceListTitle>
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
                        {space.group_id
                          ? `Репозитории: ${space.repositories} · Git-группа ${space.group_slug}`
                          : "Git не подключён"}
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
                          workspacePath(workspaceLocation(space), "development-workspaces") +
                            "?project_scope=all",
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
          {!catalog.data.total && (
            <EmptyState message="В каталоге Forge пока нет пространств." />
          )}
          <p className="text-sm text-text-muted">
            Показано: {catalog.data.items.length}
          </p>
        </>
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
        label="Страницы проектов"
        previousLabel="Назад"
        nextLabel="Далее"
      />
    </div>
  );
}
