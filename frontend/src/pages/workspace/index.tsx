import { useParams } from "react-router";
import { useQuery } from "@tanstack/react-query";
import {
  Card,
  CardContent,
  Metric,
  PageHeader,
  SectionHeader,
  NamespaceLink as Link,
  ProjectAvatar,
  SectionNavigation,
  SectionNavigationItem,
  Button,
  ErrorState,
  LoadingState,
  Notice,
  TextLink,
} from "@pdlc/ui/ui";
import { withNamespaceLocation } from "@pdlc/ui/lib";
import { useWorkspace, workspaceKey, workspacePath } from "@/api/workspaces";
import { api } from "@/api/client";
import type { components } from "@/api/schema";
import { useNamespaceRef } from "@/widgets/namespace-context";
import { WorkspaceLinks } from "@/widgets/workspace-links";
import { ExecutionList } from "@/widgets/execution-list";
import { RepositorySyncsPage } from "@/pages/repository-syncs";
import { DevelopmentWorkspacesPage } from "@/pages/development-workspaces";
import { WorkspaceRepositories } from "./repositories";
export function WorkspacePage() {
  const { ref, malformed, all } = useNamespaceRef();
  const { "*": section = "" } = useParams();
  const project = useWorkspace(malformed ? null : ref);
  const summary = useQuery({
    queryKey: [
      "workspace-summary",
      ref?.registry_instance_id,
      ref?.namespace_id,
    ],
    enabled: section === "" && !!ref && !!project.data?.group_id,
    queryFn: ({ signal }) =>
      api<components["schemas"]["WorkspaceSummary"]>(
        `/workspace-spaces/${workspaceKey(ref!)}/summary`,
        { signal },
      ),
    refetchInterval: (current) =>
      current.state.data &&
      (current.state.data.queued || current.state.data.running)
        ? 3000
        : false,
  });
  if (malformed || !ref)
    return <ErrorState message="Некорректная ссылка на пространство." />;
  if (project.isPending) return <LoadingState message="Загружаем пространство…" />;
  if (project.isError)
    return (
      <ErrorState message={"Пространство недоступно: " + project.error.message} />
    );
  const data = project.data;
  const sections = [
    ["", "Обзор"],
    ["repositories", "Репозитории"],
    ["syncs", "Синхронизации"],
    ["pipelines", "Пайплайны"],
    ["deployments", "Деплои"],
    ["development-workspaces", "Рабочие окружения"],
  ];
  return (
    <div className="space-y-5">
      <TextLink asChild>
        <Link to="/spaces?project_scope=all">Все пространства</Link>
      </TextLink>
      <PageHeader
        title={data.name}
        leading={
          <>
            <ProjectAvatar projectKey={data.slug} size="md" />
          </>
        }
        context={
          <>
            {data.slug} ·{" "}
            {data.state === "archived" ? "В архиве" : data.state === "archiving" ? "Архивируется" : "Активно"} ·{" "}
            {data.group_id
              ? `Git-группа: ${data.group_slug}`
              : "Git не подключён"}
          </>
        }
      />
      <WorkspaceLinks space={data} />
      <SectionNavigation aria-label="Разделы пространства">
        {sections.map(([path, label]) => (
          <SectionNavigationItem asChild active={section === path} key={path}>
            <Link
              key={path}
              to={withNamespaceLocation(
                workspacePath(ref, path) + (all ? "?project_scope=all" : ""),
                ref,
              )}
            >
              {label}
            </Link>
          </SectionNavigationItem>
        ))}
      </SectionNavigation>
      {!data.group_id ? (
        <p>
          Git не подключён. Подключите группу репозиториев в настройках проекта
          Admin.
        </p>
      ) : section === "repositories" ? (
        <WorkspaceRepositories
          key={workspaceKey(ref)}
          namespace={ref}
          groupId={data.group_id}
          writable={data.state === "active"}
        />
      ) : section === "syncs" ? (
        <RepositorySyncsPage groupId={data.group_id} />
      ) : section === "development-workspaces" ? (
        <DevelopmentWorkspacesPage key={workspaceKey(ref)} />
      ) : section === "pipelines" ? (
        <ExecutionList key={workspaceKey(ref) + section} namespace={ref} />
      ) : section === "deployments" ? (
        <ExecutionList
          key={workspaceKey(ref) + section}
          namespace={ref}
          deployment
        />
      ) : section === "" ? (
        <>
          {summary.isError && !summary.data ? (
            <Notice
              role="alert"
              tone="danger"
              appearance="panel"
              actions={
                <Button
                  variant="outline"
                  onClick={() => void summary.refetch()}
                >
                  Повторить
                </Button>
              }
            >
              <p>Сводка недоступна.</p>
            </Notice>
          ) : summary.isPending ? (
            <LoadingState message="Загружаем сводку…" />
          ) : (
            <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-5">
              {[
                ["Репозитории", summary.data.repositories, "repositories"],
                [
                  "CI-конфигурации",
                  summary.data.configurations,
                  "repositories",
                ],
                ["В очереди", summary.data.queued, "pipelines?status=queued"],
                [
                  "Выполняются",
                  summary.data.running,
                  "pipelines?status=running",
                ],
                ["С ошибкой", summary.data.failed, "pipelines?status=failed"],
              ].map(([label, count, target]) => (
                <Card asChild interactive key={label}>
                  <Link
                    to={withNamespaceLocation(
                      workspacePath(ref, String(target)) +
                        (all
                          ? String(target).includes("?")
                            ? "&project_scope=all"
                            : "?project_scope=all"
                          : ""),
                      ref,
                    )}
                  >
                    <CardContent>
                      <Metric appearance="inline" label={label} value={count} />
                    </CardContent>
                  </Link>
                </Card>
              ))}
            </div>
          )}
          <p className="text-sm text-text-muted">
            Сводка по всем репозиториям пространства за всё время.
          </p>
          {summary.isError && summary.data && (
            <Notice role="alert" tone="warning" appearance="inline">
              Не удалось обновить сводку. Показаны последние загруженные данные.
            </Notice>
          )}
          <SectionHeader
            title={<>Последние пайплайны</>}
            actions={
              <>
                <TextLink asChild>
                  <Link
                    to={withNamespaceLocation(
                      workspacePath(ref, "pipelines") +
                        (all ? "?project_scope=all" : ""),
                      ref,
                    )}
                  >
                    Все пайплайны
                  </Link>
                </TextLink>
              </>
            }
          />
          <ExecutionList key={workspaceKey(ref)} namespace={ref} preview />
        </>
      ) : (
        <ErrorState message="Раздел не найден." />
      )}
    </div>
  );
}
