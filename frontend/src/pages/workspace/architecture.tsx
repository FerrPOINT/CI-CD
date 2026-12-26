import { useState } from "react";
import { useLocation } from "react-router";
import { useQueries, useQuery } from "@tanstack/react-query";
import { useApplicationAccess } from "@pdlc/ui/auth";
import { transportViewSelection } from "@pdlc/ui/lib";
import { Button, Card, CardContent, EmptyState, ErrorState, LoadingState, NamespaceLink as Link, Notice, SectionHeader, TextLink, usePlatformServices } from "@pdlc/ui/ui";
import { api, ApiError } from "@/api/client";
import { sessionRevision } from "@/api/auth";
import { listRepositoryCommits, listRepositoryRefs, listRepositoryTree } from "@/api/hooks";
import { listConfigurations } from "@/api/delivery-configurations";
import type { components } from "@/api/schema";
import { projectViewPath } from "@/shared/lib/project-view";
import { DiagramSources } from "./diagram-sources";

type Repository = components["schemas"]["CatalogRepository"];
type Diagram = { path: string; name: string; commit: string; branches: string[]; sourcesPath?: string };
const pageSize = 10;
const diagramDirectory = "docs/architecture";
const diagramPath = /^docs\/architecture\/[a-zA-Z0-9_.-]+\.drawio$/;

async function readDiagrams(repository: Repository, signal: AbortSignal): Promise<Diagram[]> {
  const name = repository.public_name;
  const head = await listRepositoryCommits(name, "HEAD", 1, 0, signal);
  const commit = head.items[0]?.sha;
  if (!commit) return [];
  const files: { path: string; name: string }[] = [];
  const paths = new Set<string>();
  let offset = 0;
  let hasMore: boolean;
  try {
    do {
      const page = await listRepositoryTree(name, commit, diagramDirectory, { limit: 100, offset, search: "" }, signal);
      files.push(...page.items.filter((file) => file.kind === "blob" && diagramPath.test(file.path)));
      page.items.filter((file) => file.kind === "blob").forEach((file) => paths.add(file.path));
      offset += page.items.length;
      hasMore = offset < page.total && page.items.length > 0;
    } while (hasMore);
  } catch (error) {
    if (!(error instanceof ApiError) || error.status !== 404 || offset !== 0) throw error;
    await listRepositoryTree(name, commit, "", { limit: 1, offset: 0, search: "" }, signal);
    return [];
  }
  if (!files.length) return [];
  const branches: string[] = [];
  offset = 0;
  do {
    const page = await listRepositoryRefs(name, { limit: 100, offset, kind: "branch" }, signal);
    branches.push(...page.items.filter((ref) => ref.sha === commit).map((ref) => ref.name));
    offset += page.items.length;
    hasMore = offset < page.total && page.items.length > 0;
  } while (hasMore);
  if (!branches.length) throw new Error("Ревизия изменилась во время чтения. Обновите список схем.");
  return files.map((file) => {
    const sourcesPath = file.path.replace(/\.drawio$/, ".sources.json");
    return { ...file, commit, branches, sourcesPath: paths.has(sourcesPath) ? sourcesPath : undefined };
  });
}

function diagramUrl(base: string, repository: string, diagram: Diagram, branch: string) {
  const url = new URL(base, window.location.origin);
  if (url.origin !== window.location.origin) return undefined;
  url.pathname = `${url.pathname.replace(/\/+$/, "")}/managed`;
  url.search = new URLSearchParams({ mode: "repository", repository, branch, ref: diagram.commit, path: diagram.path }).toString();
  url.hash = "";
  return url.href;
}

export function WorkspaceArchitecture({ groupId, view, project }: { groupId: string; view: string; project: string | null }) {
  const { services } = usePlatformServices();
  const { search } = useLocation();
  const access = useApplicationAccess();
  const base = access?.permits(["next-ai-draw-io"], false)
    ? services.find(({ key }) => key === "next-ai-draw-io")?.ui_url ?? undefined : undefined;
  const [offset, setOffset] = useState(0);
  const revision = sessionRevision();
  const catalog = useQuery({
    queryKey: ["workspace-architecture-repositories", revision, groupId, view, offset],
    queryFn: ({ signal }) => api<components["schemas"]["CatalogPage"]>(transportViewSelection(
      `/git-groups/${groupId}/repositories?limit=${pageSize}&offset=${offset}`, view,
    ), { signal }),
    retry: false,
    gcTime: 0,
  });
  const repositories = (catalog.data?.items ?? []).filter(({ ready, kind }) => ready && kind === "hosted");
  const results = useQueries({ queries: repositories.map((repository) => ({
    queryKey: ["workspace-repository-diagrams", revision, view, repository.id],
    queryFn: ({ signal }: { signal: AbortSignal }) => readDiagrams(repository, signal),
    retry: false,
    gcTime: 0,
  })) });
  const configurations = useQueries({ queries: repositories.map((repository) => ({
    queryKey: ["workspace-architecture-configurations", revision, view, repository.id],
    queryFn: ({ signal }: { signal: AbortSignal }) => listConfigurations(repository.id, 100, 0, "", view, signal),
    retry: false,
    gcTime: 0,
  })) });
  const pending = results.some((result) => result.isPending);
  const failed = repositories.filter((_, index) => results[index].isError);
  const diagrams = repositories.flatMap((repository, index) =>
    results[index].isSuccess ? results[index].data.map((diagram) => ({ repository, diagram })) : []);
  const reports = repositories.flatMap((repository, index) => configurations[index].isSuccess
    ? configurations[index].data.items.map((configuration) => ({ repository, configuration })) : []);
  return (
    <div className="space-y-4">
      <SectionHeader title="Архитектурные схемы" actions={
        <Button variant="outline" disabled={catalog.isFetching || results.some((result) => result.isFetching)}
          onClick={() => { void catalog.refetch(); results.forEach((result) => void result.refetch()); configurations.forEach((result) => void result.refetch()); }}>
          Обновить список
        </Button>
      } />
      {catalog.isError ? <ErrorState message="Не удалось получить репозитории проекта." onRetry={() => void catalog.refetch()} />
        : <>
          {catalog.isPending || pending ? <LoadingState message="Читаем схемы из репозиториев…" /> : null}
          {failed.length > 0 && <Notice tone="warning" appearance="panel" role="alert">
            Не удалось проверить схемы в репозиториях: {failed.map(({ public_name }) => public_name).join(", ")}.
          </Notice>}
          {!pending && !catalog.isPending && !diagrams.length && !failed.length && <EmptyState message="В этих репозиториях нет схем draw.io" />}
          {diagrams.map(({ repository, diagram }) => <Card key={`${repository.id}:${diagram.path}`}>
            <CardContent className="space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="min-w-0 space-y-1">
                  <h3 className="font-medium break-all">{diagram.name}</h3>
                  <p className="text-sm text-text-muted break-all">{repository.public_name}/{diagram.path}</p>
                  <p className="text-xs text-text-muted break-all">Ревизия файла <code>{diagram.commit}</code></p>
                </div>
                <div className="flex flex-wrap gap-2">
                  {diagram.branches.map((branch) => {
                    const href = base && diagramUrl(base, repository.id, diagram, branch);
                    return href && <Button asChild key={branch} variant="outline">
                      <a href={href} target="_blank" rel="noopener noreferrer">Открыть в Diagrams · {branch}</a>
                    </Button>;
                  })}
                  {!base && <p className="text-sm text-text-muted">Diagrams недоступен для этой учётной записи.</p>}
                </div>
              </div>
              {diagram.sourcesPath ? <DiagramSources key={`${diagram.commit}:${diagram.sourcesPath}`}
                repository={repository.public_name} commit={diagram.commit} path={diagram.sourcesPath} project={project} />
                : <p className="text-sm text-text-muted">Исходные ревизии схемы не зафиксированы.</p>}
            </CardContent>
          </Card>)}
          <SectionHeader title="Архитектурные отчёты" />
          {configurations.some((result) => result.isPending) && <LoadingState message="Загружаем CI-конфигурации…" />}
          {configurations.some((result) => result.isError) && <Notice tone="warning" appearance="panel" role="alert">Часть архитектурных отчётов недоступна.</Notice>}
          {reports.map(({ repository, configuration }) => <Card key={configuration.id}>
            <CardContent className="space-y-1">
              <TextLink asChild><Link to={projectViewPath(`/delivery-configs/${configuration.id}/reports/architecture`, search, project)}>{configuration.name}</Link></TextLink>
              <p className="text-sm text-text-muted">{repository.public_name}</p>
            </CardContent>
          </Card>)}
          {!!catalog.data && catalog.data.total > pageSize && <nav aria-label="Страницы репозиториев" className="flex flex-wrap items-center gap-3">
            <Button variant="outline" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - pageSize))}>Назад</Button>
            <span className="text-sm text-text-muted">{offset + 1}–{Math.min(offset + pageSize, catalog.data.total)} из {catalog.data.total}</span>
            <Button variant="outline" disabled={offset + pageSize >= catalog.data.total} onClick={() => setOffset(offset + pageSize)}>Далее</Button>
          </nav>}
        </>}
    </div>
  );
}
