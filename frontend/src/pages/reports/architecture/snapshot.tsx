import { useMemo, useState } from "react";
import { useQueries } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { withNamespaceLocation } from "@pdlc/ui/lib";
import {
  Badge, Disclosure, NamespaceLink as Link, Notice, Select, TextLink,
} from "@pdlc/ui/ui";
import { api } from "@/api/client";
import { sessionRevision } from "@/api/auth";
import type { components } from "@/api/schema";
import { groupFiles, sourceName, type ScanReport, type SourceFile } from "./report";

type CatalogRepository = components["schemas"]["CatalogRepository"];

function sourcePath(repository: CatalogRepository, commit: string, file: string, line?: number) {
  const search = new URLSearchParams({ ref: commit, file });
  if (line && line > 0) search.set("line", String(line));
  return withNamespaceLocation(
    `/catalog/repositories/${repository.id}?${search}`,
    repository.namespace ?? null,
  );
}

export function SnapshotExplorer({ reports }: { reports: ScanReport[] }) {
  const { t } = useTranslation();
  const [selected, setSelected] = useState(reports[0]?.input.repository_id ?? "");
  const revision = sessionRevision();
  const repositories = useQueries({
    queries: reports.map(({ input }) => ({
      queryKey: ["architecture-repository", revision, input.repository_id],
      queryFn: ({ signal }: { signal: AbortSignal }) =>
        api<CatalogRepository>(`/catalog/repositories/${input.repository_id}`, { signal }),
      retry: false,
    })),
  });
  const position = reports.findIndex(({ input }) => input.repository_id === selected);
  const report = reports[position];
  if (reports.length === 0 || !report) return null;
  const repository = repositories[position];

  return (
    <div className="space-y-4">
      {reports.length > 1 && (
        <Select
          aria-label={t("reports.architecture.repository")}
          className="max-w-sm"
          value={selected}
          onValueChange={setSelected}
          options={reports.map(({ input }, index) => ({
            value: input.repository_id,
            label: repositories[index].data?.public_name ?? input.repository_id,
          }))}
        />
      )}
      {repository.isError ? (
        <Notice tone="danger" appearance="inline" role="alert">
          {t("reports.architecture.loadFailed")}
        </Notice>
      ) : repository.data && (
        <RepositoryReport key={selected} report={report} repository={repository.data} />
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
  const { path, classification } = file;
  const commit = report.input.commit;
  const react = report.react_rules.results.find((result) => result.path === path);
  const imports = report.typescript.files.find((item) => item.path === path)?.imports ?? [];
  const rust = report.rust_rules.results.flatMap((rule) => {
    const edge = report.rust_edges[rule.edge];
    return edge?.from === path ? [{ rule, edge }] : [];
  });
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
        {path && rust.map(({ edge, rule }) => (
          <li key={`${rule.edge}:${rule.rule}`}>
            <TextLink asChild>
              <Link to={sourcePath(repository, commit, path, edge.line)}>
                → {edge.to ?? edge.name ?? path} · L{edge.line}
              </Link>
            </TextLink>{" "}· {rule.rule} · {status(rule.status)}
            {rule.reason && ` · ${status(rule.reason)}`}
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
