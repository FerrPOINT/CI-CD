import { useLocation, useParams } from "react-router";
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
import { transportViewSelection, useViewSearch, withNamespaceLocation } from "@pdlc/ui/lib";
import { readWorkspaceSection, useWorkspace, workspaceKey, workspacePath, workspaceSections } from "@/api/workspaces";
import { api, ApiError } from "@/api/client";
import type { components } from "@/api/schema";
import { useNamespaceRef } from "@/widgets/namespace-context";
import { WorkspaceLinks } from "@/widgets/workspace-links";
import { ExecutionList } from "@/widgets/execution-list";
import { RepositorySyncsPage } from "@/features/repository-sync";
import { DevelopmentWorkspacesPage } from "@/features/development-workspaces";
import { WorkspaceRepositories } from "./repositories";
import { projectViewPath, readProjectView } from "@/shared/lib/project-view";
export function WorkspacePage() {
  const { search } = useLocation();
  const { ref, malformed } = useNamespaceRef();
  const projectView = readProjectView(search, ref ? workspaceKey(ref) : undefined);
  const headerView = useViewSearch();
  const { "*": rawSection } = useParams();
  const section = readWorkspaceSection(rawSection);
  const project = projectView.ok ? projectView.project : null;
  const scopedView = projectView.ok && projectView.project ? projectView.view : undefined;
  const view = scopedView ?? headerView;
  const valid = !malformed && projectView.ok && section !== undefined;
  const workspace = useWorkspace(valid ? ref : null, project);
  const summary = useQuery({
    queryKey: [
      "workspace-summary",
      ref?.registry_instance_id,
      ref?.namespace_id,
      view,
    ],
    enabled: valid && section === "" && !!ref && !!workspace.data?.group_id,
    queryFn: ({ signal }) =>
      api<components["schemas"]["WorkspaceSummary"]>(
        transportViewSelection(`/workspace-spaces/${workspaceKey(ref!)}/summary`, view),
        { signal },
      ),
    refetchInterval: (current) =>
      current.state.data &&
      (current.state.data.queued || current.state.data.running)
        ? 3000
        : false,
  });
  if (!valid || !ref)
    return <ErrorState message="Некорректная ссылка на раздел пространства или проекта." />;
  if (workspace.isPending) return <LoadingState message="Загружаем пространство…" />;
  if (workspace.isError) {
    const unavailable = project && workspace.error instanceof ApiError && workspace.error.status === 404;
    return <ErrorState
      message={unavailable
        ? "Пространство недоступно в контексте этого проекта."
        : "Пространство недоступно: " + workspace.error.message}
      onRetry={project && !unavailable ? () => void workspace.refetch() : undefined}
    />;
  }
  const data = workspace.data;
  const sectionLink = (target: string) =>
    withNamespaceLocation(projectViewPath(workspacePath(ref, target), search, project), ref);
  return (
    <div className="space-y-5">
      <TextLink asChild>
        <Link to="/spaces">Все пространства</Link>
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
        {workspaceSections.map(([path, label]) => (
          <SectionNavigationItem asChild active={section === path} key={path}>
            <Link to={sectionLink(path)}>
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
          view={view}
        />
      ) : section === "syncs" ? (
        <RepositorySyncsPage groupId={data.group_id} malformed={malformed} projectView={scopedView} />
      ) : section === "development-workspaces" ? (
        <DevelopmentWorkspacesPage key={workspaceKey(ref)} namespace={ref} projectView={scopedView} />
      ) : section === "pipelines" ? (
        <ExecutionList key={workspaceKey(ref) + section} namespace={ref} projectView={scopedView} project={project} />
      ) : section === "deployments" ? (
        <ExecutionList
          key={workspaceKey(ref) + section}
          namespace={ref}
          deployment
          projectView={scopedView}
          project={project}
        />
      ) : (
        <>
          {summary.isError ? (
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
                    to={sectionLink(String(target))}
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
            {project
              ? "Сводка по репозиториям проекта в этом пространстве за всё время."
              : "Сводка по всем репозиториям пространства за всё время."}
          </p>
          <SectionHeader
            title={<>Последние пайплайны</>}
            actions={
              <>
                <TextLink asChild>
                  <Link
                    to={sectionLink("pipelines")}
                  >
                    Все пайплайны
                  </Link>
                </TextLink>
              </>
            }
          />
          <ExecutionList key={workspaceKey(ref)} namespace={ref} preview projectView={scopedView} project={project} />
        </>
      )}
    </div>
  );
}
