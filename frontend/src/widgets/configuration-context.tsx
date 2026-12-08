import { useApplicationAccess } from "@pdlc/ui/auth";
import { createContext, type ReactNode } from "react";
import { useParams, useLocation } from "react-router";
import { useQuery } from "@tanstack/react-query";
import {
  NamespaceLink as Link,
  ProjectAvatar,
  SectionNavigation,
  SectionNavigationItem,
  ErrorState,
  LoadingState,
  TextLink,
} from "@pdlc/ui/ui";
import { withNamespaceLocation } from "@pdlc/ui/lib";
import { api } from "@/api/client";
import { useConfiguration } from "@/api/delivery-configurations";
import {
  useWorkspace,
  workspaceKey,
  workspaceLocation,
  workspacePath,
} from "@/api/workspaces";
import { useNamespaceRef } from "./namespace-context";
import type { components } from "@/api/schema";

export const ConfigurationRepositoryContext = createContext<
  components["schemas"]["CatalogRepository"] | undefined
>(undefined);

export function ConfigurationContext({
  children,
  configurationId,
  showSettings = true,
}: {
  children: ReactNode;
  configurationId?: string;
  showSettings?: boolean;
}) {
  const { projectId: routeId } = useParams();
  const location = useLocation();
  const canAdmin = useApplicationAccess()?.permits([], true) === true;
  const projectId = configurationId ?? routeId;
  const { ref, malformed } = useNamespaceRef();
  const config = useConfiguration(canAdmin ? projectId : undefined, ref);
  const repository = useQuery({
    queryKey: [
      "catalog-repository",
      ref?.registry_instance_id,
      ref?.namespace_id,
      config.data?.repository_id,
    ],
    enabled: !!config.data?.repository_id,
    queryFn: ({ signal }) =>
      api<components["schemas"]["CatalogRepository"]>(
        `/catalog/repositories/${config.data!.repository_id}`,
        { signal },
      ),
  });
  const namespace = repository.data?.namespace ?? null;
  const project = useWorkspace(namespace);
  if (
    malformed ||
    (ref &&
      repository.data &&
      (!namespace || workspaceKey(ref) !== workspaceKey(namespace)))
  )
    return <ErrorState message="Конфигурация принадлежит другому проекту." />;
  if (config.isError || repository.isError)
    return <ErrorState message="Конфигурация недоступна." />;
  if (canAdmin && (config.isPending || (config.data.repository_id && repository.isPending)))
    return <LoadingState message="Загружаем конфигурацию…" />;
  const space = project.data ? workspaceLocation(project.data) : null;
  return (
    <div className="space-y-4">
      {config.data && <nav
        aria-label="Контекст CI-конфигурации"
        className="flex flex-wrap items-center gap-2 text-sm"
      >
        {project.data && space && (
          <>
            <ProjectAvatar projectKey={project.data.slug} size="xs" />
            <TextLink asChild>
              <Link
                to={withNamespaceLocation(
                  workspacePath(space),
                  space,
                )}
              >
                {project.data.name} · {project.data.slug}
              </Link>
            </TextLink>
            <span>/</span>
          </>
        )}
        {repository.data ? (
          <>
            <TextLink asChild>
              <Link
                to={withNamespaceLocation(
                  `/catalog/repositories/${repository.data.id}`,
                  namespace,
                )}
              >
                {repository.data.public_name}
              </Link>
            </TextLink>
            <span>/</span>
          </>
        ) : (
          <TextLink asChild>
            <Link to="/delivery-configs">Непривязанные конфигурации /</Link>
          </TextLink>
        )}
        <span>CI: {config.data.name}</span>
      </nav>}
      {showSettings && (
        <SectionNavigation aria-label="Разделы CI-конфигурации">
          {[
            ["settings", "Настройки"],
            ["pipelines", "Запуски"],
            ["secrets", "Секреты"],
            ["environments", "Окружения"],
            ["schedules", "Расписания"],
            ["webhooks", "Вебхуки"],
            ["reports", "Отчёты"],
          ]
            .filter(
              ([section]) =>
                canAdmin || ["pipelines", "reports"].includes(section),
            )
            .map(([section, label]) => (
              <SectionNavigationItem
                asChild
                key={section}
                active={
                  location.pathname ===
                    `/delivery-configs/${projectId}/${section}` ||
                  (section === "reports" &&
                    location.pathname === `/delivery-configs/${projectId}/reports/architecture`)
                }
              >
                <Link
                  key={section}
                  to={withNamespaceLocation(
                    `/delivery-configs/${projectId}/${section}`,
                    namespace ?? ref,
                  )}
                >
                  {label}
                </Link>
              </SectionNavigationItem>
            ))}
        </SectionNavigation>
      )}
      <ConfigurationRepositoryContext.Provider key={projectId} value={repository.data}>
        {children}
      </ConfigurationRepositoryContext.Provider>
    </div>
  );
}
