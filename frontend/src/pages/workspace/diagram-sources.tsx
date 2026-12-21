import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Disclosure, ErrorState, LoadingState, Notice, TextLink } from "@pdlc/ui/ui";
import { readRepositoryBlob } from "@/api/hooks";
import { sessionRevision } from "@/api/auth";

type SourceStatus = "active" | "source-only" | "historical";
type DiagramSource = {
  repository: string;
  ref: string;
  commit: string;
  status: SourceStatus;
  forge?: { repository_id: string; name: string; observed_head: string };
};
type Manifest = {
  schema_version: 1;
  project: string;
  project_ref: string;
  analyzed_at: string;
  sources: DiagramSource[];
  coverage: { basis: string; runtime: string; c1_c2: string; c3_c4: string; gaps: string };
};

const sha = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
const name = /^[A-Za-z0-9][A-Za-z0-9-]*\/[A-Za-z0-9_.-]+$/;
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const statusNames: Record<SourceStatus, string> = {
  active: "Действующий источник",
  "source-only": "Исходники вне текущей установки",
  historical: "Исторический источник",
};
function record(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value);
}
function filled(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0;
}

function isSource(value: unknown): value is DiagramSource {
  if (!record(value) || !filled(value.repository) || !name.test(value.repository) ||
      [".", ".."].includes(value.repository.split("/")[1]) ||
      !filled(value.ref) || !filled(value.commit) || !sha.test(value.commit) ||
      !filled(value.status) || !Object.hasOwn(statusNames, value.status)) return false;
  if (value.forge === undefined) return true;
  const forge = value.forge;
  return record(forge) && filled(forge.repository_id) && uuid.test(forge.repository_id) &&
    filled(forge.name) && filled(forge.observed_head) && sha.test(forge.observed_head);
}

export function parseDiagramSources(content: string): Manifest {
  const value: unknown = JSON.parse(content);
  if (!record(value) || value.schema_version !== 1 || !filled(value.project) ||
      !filled(value.project_ref) || !value.project_ref.split("/").every((part) => uuid.test(part)) ||
      value.project_ref.split("/").length !== 2 || !filled(value.analyzed_at) ||
      !/^\d{4}-\d{2}-\d{2}$/.test(value.analyzed_at) || !Array.isArray(value.sources) ||
      !value.sources.length || !value.sources.every(isSource) ||
      new Set(value.sources.map((source) => source.repository.toLowerCase())).size !== value.sources.length ||
      new Set(value.sources.flatMap((source) => source.forge ? [source.forge.repository_id] : [])).size !== value.sources.filter((source) => source.forge).length ||
      !record(value.coverage) || !filled(value.coverage.basis) || !filled(value.coverage.runtime) ||
      !filled(value.coverage.c1_c2) || !filled(value.coverage.c3_c4) || !filled(value.coverage.gaps)) {
    throw new Error("Некорректный манифест исходных ревизий");
  }
  return {
    schema_version: 1, project: value.project, project_ref: value.project_ref, analyzed_at: value.analyzed_at,
    sources: value.sources, coverage: {
      basis: value.coverage.basis,
      runtime: value.coverage.runtime,
      c1_c2: value.coverage.c1_c2,
      c3_c4: value.coverage.c3_c4,
      gaps: value.coverage.gaps,
    },
  };
}

type Props = { repository: string; commit: string; path: string; project: string | null };

export function DiagramSources(props: Props) {
  const [opened, setOpened] = useState(false);
  return <Disclosure summary="Исходные ревизии схемы" onToggle={(event) => setOpened(event.currentTarget.open)}>
    {opened && <SourceManifest {...props} />}
  </Disclosure>;
}

function SourceManifest({ repository, commit, path, project }: Props) {
  const manifest = useQuery({
    queryKey: ["diagram-source-manifest", sessionRevision(), repository, commit, path],
    queryFn: async ({ signal }) => {
      const file = await readRepositoryBlob(repository, commit, path, signal);
      if (file.binary || file.truncated) throw new Error("Манифест недоступен целиком");
      return parseDiagramSources(file.content);
    },
    retry: false,
    gcTime: 0,
  });
  if (manifest.isPending) return <LoadingState message="Читаем исходные ревизии…" />;
  if (manifest.isError) return <ErrorState message="Не удалось прочитать исходные ревизии схемы." onRetry={() => void manifest.refetch()} />;
  const { data } = manifest;
  const linked = data.sources.filter((source) => source.forge).length;
  return <div className="space-y-3">
    {project && data.project_ref !== project && <Notice tone="warning" appearance="inline">Эта схема относится к проекту {data.project}.</Notice>}
    <p className="text-sm text-text-muted">{data.project} · {data.analyzed_at} · {data.sources.length} источников, из них {linked} связаны с Forge</p>
    <p className="text-sm">{data.coverage.basis}</p>
    <ul className="space-y-2">
      {data.sources.map((source) => <li key={source.repository} className="space-y-1 rounded-md border border-border p-3">
        <p className="font-medium break-all">{source.repository}</p>
        <p className="text-xs text-text-muted">{source.ref} · {statusNames[source.status]}</p>
        <div className="text-sm break-all">
          <TextLink asChild><a href={`https://github.com/${source.repository}/commit/${source.commit}`} target="_blank" rel="noopener noreferrer"><code>{source.commit}</code></a></TextLink>
        </div>
        {source.forge && source.forge.observed_head !== source.commit && <p className="text-xs text-text-muted break-all">Forge HEAD на дату анализа · <code>{source.forge.observed_head}</code></p>}
      </li>)}
    </ul>
    <div className="space-y-2 text-sm">
      <p>{data.coverage.runtime}</p>
      <p>{data.coverage.c1_c2}</p>
      <p>{data.coverage.c3_c4}</p>
      <Notice tone="info" appearance="inline">{data.coverage.gaps}</Notice>
    </div>
  </div>;
}
