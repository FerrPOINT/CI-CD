import { useContext, useMemo, useState } from "react";
import { useQueries } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import {
  Button, Disclosure, Select,
} from "@pdlc/ui/ui";
import { api } from "@/api/client";
import { sessionRevision } from "@/api/auth";
import type { components } from "@/api/schema";
import { QueryState } from "@/shared/ui/query-state";
import { ConfigurationRepositoryContext } from "@/widgets/configuration-context";
import { groupFiles, sourceName, type ScanReport } from "./report";
import { snapshotSystems } from "./diagram-model";
import { DiagramExplorer } from "./diagram-explorer";
import { useSnapshotReport } from "./report-query";
import { SourceEvidence } from "./source-evidence";

type CatalogRepository = components["schemas"]["CatalogRepository"];

export function SnapshotExplorer({ projectId, overview, diagramsBase }: {
  projectId: string;
  overview: components["schemas"]["Snapshot"];
  diagramsBase?: string;
}) {
  const { t } = useTranslation();
  const [selected, setSelected] = useState("");
  const revision = sessionRevision();
  const scan = overview.receipt.scan_id;
  const model = useMemo(() => snapshotSystems(overview), [overview]);
  const configuredRepository = useContext(ConfigurationRepositoryContext);
  const otherInputs = overview.inputs.filter(({ repository_id }) => repository_id !== configuredRepository?.id);
  const repositoryQueries = useQueries({
    queries: otherInputs.map(({ repository_id }) => ({
      queryKey: ["architecture-repository", revision, repository_id],
      queryFn: ({ signal }: { signal: AbortSignal }) =>
        api<CatalogRepository>(`/catalog/repositories/${repository_id}`, { signal }),
      retry: false,
    })),
  });
  const repositories = new Map(otherInputs.map(({ repository_id }, index) => [repository_id, repositoryQueries[index]]));
  const accessibleRepositories = new Map<string, CatalogRepository>();
  for (const [id, query] of repositories) {
    if (query.data && !query.isError) accessibleRepositories.set(id, query.data);
  }
  if (configuredRepository && overview.inputs.some(input => input.repository_id === configuredRepository.id)) {
    accessibleRepositories.set(configuredRepository.id, configuredRepository);
  }
  const repository = repositories.get(selected);
  const selectedRepository = accessibleRepositories.get(selected);
  const selectedInput = overview.inputs.find(input => input.repository_id === selected);
  const report = useSnapshotReport(projectId, scan, selected, selectedInput?.commit ?? "", Boolean(selectedRepository));

  const inventory = (
    <div className="space-y-3">
      <ul className="space-y-1">
        {overview.inputs.map(({ repository_id, commit }) => (
          <li key={repository_id} className="flex flex-wrap items-center gap-2 text-sm">
            <Button type="button" variant="link" aria-pressed={selected === repository_id}
              onClick={() => setSelected(repository_id)}>
              {(configuredRepository?.id === repository_id ? configuredRepository : repositories.get(repository_id)?.data)
                ?.public_name ?? repository_id}
            </Button>
            <code className="break-all">{commit}</code>
          </li>
        ))}
      </ul>
      {(selectedRepository || repository) && (
        <QueryState
          data={!repository?.error && !report.error && selectedRepository && report.data
            ? { repository: selectedRepository, report: report.data } : undefined}
          isLoading={repository?.isLoading || report.isLoading}
          error={repository?.error ?? report.error}
          errorMessage={t("reports.architecture.loadFailed")}
          onRetry={() => {
            if (repository?.isError) void repository.refetch();
            else void report.refetch();
          }}
        >
          {(entry) => <RepositoryReport key={selected} {...entry} />}
        </QueryState>
      )}
    </div>
  );

  return (
    <div className="space-y-4">
      <DiagramExplorer project={projectId} overview={overview} model={model} repositories={accessibleRepositories} diagramsBase={diagramsBase} />
      {model.systems.length > 0 ? (
        <Disclosure appearance="row" summary={t("reports.architecture.diagram.inventory")}>{inventory}</Disclosure>
      ) : inventory}
    </div>
  );
}

function RepositoryReport({ report, repository }: { report: ScanReport; repository: CatalogRepository }) {
  const { t } = useTranslation();
  const parts = useMemo(() => groupFiles(report.files), [report.files]);
  const [part, setPart] = useState<string>();
  const [module, setModule] = useState<string>();
  const [file, setFile] = useState<string>();
  const selection = part === undefined ? undefined : parts.get(part);
  const files = module === undefined ? [] : selection?.get(module) ?? [];
  const source = files.find((item) => sourceName(item) === file);
  const label = (name: string) => t(`reports.architecture.${name}`);

  return (
    <div className="space-y-2">
      <h2 className="font-semibold">{repository.public_name}</h2>
      <p className="break-all font-mono text-sm">{report.input.commit}</p>
      <p className="text-sm text-text-secondary">
        {t("reports.architecture.inventory", { count: report.files.length })} ·{" "}
        {label("scanner")} {report.scanner_version} · Rust {report.rust_rules.revision} · React {report.react_rules.revision}
      </p>
      {[...parts].map(([name, modules]) => (
        <Disclosure
          key={name}
          appearance="row"
          open={name === part}
          summary={name.startsWith("component:") ? name.slice("component:".length)
            : name ? label(`status.${name}`) : label("unclassified")}
          onToggle={(event) => {
            if (event.currentTarget.open && name !== part) {
              setPart(name);
              setModule(undefined);
              setFile(undefined);
            } else if (!event.currentTarget.open && name === part) {
              setPart(undefined);
            }
          }}
        >
          {part === name && (
            <div className="space-y-2">
              <Select
                aria-label={label("module")}
                value={module === undefined ? "" : `module:${module}`}
                onValueChange={(value) => {
                  setModule(value.slice("module:".length));
                  setFile(undefined);
                }}
                options={[...modules.keys()].map((item) => ({
                  value: `module:${item}`,
                  label: item || label("partFiles"),
                }))}
              />
              {files.length > 0 && (
                <Select
                  aria-label={label("file")}
                  value={file ?? ""}
                  onValueChange={setFile}
                  options={files.map((entry) => ({ value: sourceName(entry), label: sourceName(entry) }))}
                />
              )}
              {source && <SourceEvidence file={source} report={report} repository={repository} />}
            </div>
          )}
        </Disclosure>
      ))}
    </div>
  );
}
