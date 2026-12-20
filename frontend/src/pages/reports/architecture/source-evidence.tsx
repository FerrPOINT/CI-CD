import { useTranslation } from "react-i18next";
import { withNamespaceLocation } from "@pdlc/ui/lib";
import { Badge, NamespaceLink as Link, TextLink } from "@pdlc/ui/ui";
import type { components } from "@/api/schema";
import { sourceName, type ScanReport, type SourceFile } from "./report";

type CatalogRepository = components["schemas"]["CatalogRepository"];

export function sourcePath(repository: CatalogRepository, commit: string, file: string, line?: number) {
  const search = new URLSearchParams({ tab: "files", ref: commit, file });
  if (line && line > 0) search.set("line", String(line));
  return withNamespaceLocation(
    `/catalog/repositories/${repository.id}?${search}`,
    repository.namespace ?? null,
  );
}

export function SourceEvidence({ file, repository, report }: {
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
