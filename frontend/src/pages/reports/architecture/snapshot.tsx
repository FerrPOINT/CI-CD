import { useContext, useEffect, useMemo, useState } from "react";
import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { withNamespaceLocation } from "@pdlc/ui/lib";
import {
  Badge, Button, Disclosure, NamespaceLink as Link, Select, TextLink,
} from "@pdlc/ui/ui";
import { ApiError, api } from "@/api/client";
import { sessionRevision } from "@/api/auth";
import type { components } from "@/api/schema";
import { QueryState } from "@/shared/ui/query-state";
import { ConfigurationRepositoryContext } from "@/widgets/configuration-context";
import { groupFiles, reportVersion, sourceName, type ScanReport, type SourceFile } from "./report";

type CatalogRepository = components["schemas"]["CatalogRepository"];

function sourcePath(repository: CatalogRepository, commit: string, file: string, line?: number) {
  const search = new URLSearchParams({ tab: "files", ref: commit, file });
  if (line && line > 0) search.set("line", String(line));
  return withNamespaceLocation(
    `/catalog/repositories/${repository.id}?${search}`,
    repository.namespace ?? null,
  );
}

export function SnapshotExplorer({ projectId, overview }: {
  projectId: string;
  overview: components["schemas"]["Snapshot"];
}) {
  const { t } = useTranslation();
  const [selected, setSelected] = useState("");
  const revision = sessionRevision();
  const cache = useQueryClient();
  const scan = overview.receipt.scan_id;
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
  const repository = repositories.get(selected);
  const selectedRepository = overview.inputs.some(({ repository_id }) => repository_id === selected)
    && configuredRepository?.id === selected ? configuredRepository : repository?.data;
  const report = useQuery({
    queryKey: ["architecture-report", revision, projectId, scan, selected],
    queryFn: async ({ signal }) => reportVersion(await api<unknown>(
      `/projects/${projectId}/reports/architecture/scans/${scan}/repositories/${selected}`,
      { signal },
    )),
    enabled: Boolean(selectedRepository) && !repository?.isError,
    retry: false,
    gcTime: 0,
  });
  useEffect(() => {
    if (report.error instanceof ApiError && report.error.status === 403) {
      void cache.invalidateQueries({ queryKey: ["architecture-snapshot", revision, projectId] });
    }
  }, [report.error, cache, revision, projectId]);

  return (
    <div className="space-y-4">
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

function SourceEvidence({ file, repository, report }: {
  file: SourceFile;
  repository: CatalogRepository;
  report: ScanReport;
}) {
  const { t } = useTranslation();
  const { path, classification, code_elements: codeElements } = file;
  const commit = report.input.commit;
  const react = report.react_rules.results.find((result) => result.path === path);
  const imports = report.typescript.files.find((item) => item.path === path)?.imports ?? [];
  const rust = report.rust_edges.flatMap((edge, index) => edge.from === path ? [{ edge, index }] : []);
  const rulesByEdge = new Map<number, ScanReport["rust_rules"]["results"]>();
  for (const rule of report.rust_rules.results) {
    const rules = rulesByEdge.get(rule.edge);
    if (rules) rules.push(rule);
    else rulesByEdge.set(rule.edge, [rule]);
  }
  const status = (state: string) => t(`reports.architecture.status.${state}`, { defaultValue: state });

  return (
    <div className="space-y-2 text-sm">
      {path ? <TextLink asChild>
        <Link to={sourcePath(repository, commit, path)}>{path}</Link>
      </TextLink> : <code className="break-all">{sourceName(file)}</code>}
      <div className="flex flex-wrap gap-2">
        {classification.role && <Badge>{classification.role}</Badge>}
        <Badge>{status(file.coverage)}</Badge>
        <Badge>{status(file.origin.kind)}</Badge>
      </div>
      {classification.status === "unclassified" && <p>{status(classification.reason)}</p>}
      {file.origin.reason && <p>{file.origin.reason}</p>}
      {path && (file.coverage === "rust" || file.coverage === "typescript") && (
        <section className="space-y-1" aria-label={t("reports.architecture.codeElements")}>
          <h3 className="font-medium">{t("reports.architecture.codeElements")}</h3>
          {codeElements?.length ? (
            <ul className="space-y-1">
              {codeElements.map(({ scope, name, kind, line, conditional }, index) => (
                <li key={index}>
                  <TextLink asChild>
                    <Link to={sourcePath(repository, commit, path, line)}>
                      {[...(scope ?? []), name].join("::")} · L{line}
                    </Link>
                  </TextLink>{" "}· {t(`reports.architecture.codeKind.${kind}`, { defaultValue: kind })}
                  {conditional && <> · {t("reports.architecture.codeConditional")}</>}
                </li>
              ))}
            </ul>
          ) : <p>{t(codeElements === undefined ? "reports.architecture.codeNotScanned" : "reports.architecture.codeEmpty")}</p>}
        </section>
      )}
      {react && <p>{status(react.status)} · {react.rules.join(", ")}</p>}
      {path && react?.findings.map((finding, index) => (
        <p key={index}>
          <TextLink asChild>
            <Link to={sourcePath(repository, commit, path, finding.line)}>
              {finding.rule ?? t("reports.architecture.check")} · L{finding.line}
            </Link>
          </TextLink>{" "}{finding.message}
        </p>
      ))}
      <ul className="space-y-1">
        {path && rust.map(({ edge, index }) => (
          <li key={index}>
            <TextLink asChild>
              <Link to={sourcePath(repository, commit, path, edge.line)}>
                → {edge.to ?? edge.name ?? edge.segments?.join("::") ?? t("reports.architecture.import")} · L{edge.line}
              </Link>
            </TextLink>{" "}· {status(edge.status)}
            {rulesByEdge.get(index)?.map((rule) => (
              <span key={rule.rule}>
                {` · ${rule.rule} · ${status(rule.status)}`}
                {rule.reason && ` · ${status(rule.reason)}`}
              </span>
            ))}
          </li>
        ))}
        {path && imports.map((item, index) => (
          <li key={index}>
            <TextLink asChild>
              <Link to={sourcePath(repository, commit, path, item.line)}>
                → {item.target ?? item.specifier ?? t("reports.architecture.import")} · L{item.line}
              </Link>
            </TextLink>{" "}· {status(item.status)}
          </li>
        ))}
      </ul>
    </div>
  );
}
