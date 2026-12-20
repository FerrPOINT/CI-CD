import { lazy, Suspense, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Badge, Button, NamespaceLink as Link, TextLink } from "@pdlc/ui/ui";
import type { components } from "@/api/schema";
import { QueryState } from "@/shared/ui/query-state";
import { codeDiagram, contextDiagram, type Diagram, type DiagramEdge, type DiagramNode,
  type Scope, type snapshotSystems } from "./diagram-model";
import { useSnapshotReport } from "./report-query";
import { SourceEvidence, sourcePath } from "./source-evidence";
import { exportDrawio, type SnapshotReference } from "./diagram-export";
import { openSnapshotInDiagrams } from "./diagram-handoff";

const DiagramCanvas = lazy(() => import("./diagram-canvas"));
const empty: Diagram = { nodes: [], edges: [] };
type Snapshot = components["schemas"]["Snapshot"];
export type CatalogRepository = components["schemas"]["CatalogRepository"];
type Selected = { node: DiagramNode } | { edge: DiagramEdge; direction: string };

export function DiagramExplorer({ project, overview, model, repositories, diagramsBase }: {
  project: string; overview: Snapshot; model: ReturnType<typeof snapshotSystems>;
  repositories: ReadonlyMap<string, CatalogRepository>;
  diagramsBase?: string;
}) {
  const { t } = useTranslation();
  const [history, setHistory] = useState<{ scope: Scope; title?: string }[]>([{ scope: { level: "C1" } }]);
  const [selected, setSelected] = useState<Selected>();
  const [activeFile, setActiveFile] = useState<string>();
  const [handoffError, setHandoffError] = useState(false);
  const handoff = useRef<AbortController>(undefined);
  const heading = useRef<HTMLHeadingElement>(null);
  const current = history[history.length - 1];
  const scope = current.scope;
  const { systems, gaps } = model;
  const detail = scope.level === "C3" || scope.level === "C4" ? scope : undefined;
  const system = "repository" in scope ? systems.find(item => item.repository === scope.repository) : undefined;
  const repository = system && repositories.get(system.repository);
  const report = useSnapshotReport(project, overview.receipt.scan_id, detail?.repository ?? "",
    system?.commit ?? "", Boolean(detail && system));
  const diagram = useMemo(() => {
    if (!detail) return contextDiagram(systems, system?.repository);
    if (!system || !report.data) return empty;
    return codeDiagram(system, detail, report.data, activeFile, {
      imports: t("reports.architecture.diagram.imports"), declares: t("reports.architecture.diagram.declares"),
    });
  }, [systems, system, detail, report.data, activeFile, t]);
  const title = t(`reports.architecture.diagram.${scope.level}`);
  const sourcesReady = overview.inputs.every(input => repositories.has(input.repository_id));
  function openInDiagrams() {
    if (!diagramsBase || report.error || !diagram.nodes.length || !sourcesReady) return;
    handoff.current?.abort();
    const controller = new AbortController();
    handoff.current = controller;
    setHandoffError(false);
    const reference: SnapshotReference = { project, scan: overview.receipt.scan_id,
      digest: overview.receipt.content_sha256, scope, activeFile, inputs: overview.inputs };
    const viewTitle = current.title ? `${title} · ${current.title}` : title;
    try {
      const document = exportDrawio(diagram, reference, viewTitle, item => {
        const source = repositories.get(item.repository);
        const input = overview.inputs.find(value => value.repository_id === item.repository);
        const prefix = import.meta.env.BASE_URL.replace(/\/$/, "");
        return { ...item, commit: input?.commit, url: source && input
          ? prefix + sourcePath(source, input.commit, item.path, item.line) : undefined };
      });
      void openSnapshotInDiagrams(diagramsBase, reference, viewTitle, document, controller.signal).catch(() => {
        if (!controller.signal.aborted) setHandoffError(true);
      });
    } catch { setHandoffError(true); }
  }
  useEffect(() => () => handoff.current?.abort(), [scope, activeFile, overview.receipt.scan_id]);
  const focusHeading = useRef(false);
  useEffect(() => {
    if (focusHeading.current) {
      heading.current?.focus();
      focusHeading.current = false;
    }
  }, [scope]);

  function chooseNode(id: string) {
    const node = diagram.nodes.find(item => item.id === id);
    if (!node) return;
    if (node.destination) {
      focusHeading.current = true;
      setHistory([...history, { scope: node.destination, title: node.name }]);
      setActiveFile(undefined);
    }
    if (node.file?.path) setActiveFile(node.file.path);
    setSelected({ node });
  }

  function edgeDirection(edge: DiagramEdge) {
    const from = diagram.nodes.find(node => node.id === edge.from)?.name ?? edge.from;
    const to = diagram.nodes.find(node => node.id === edge.to)?.name ?? edge.to;
    return `${from} → ${to}`;
  }

  function chooseEdge(id: string) {
    const edge = diagram.edges.find(item => item.id === id);
    if (edge) setSelected({ edge, direction: edgeDirection(edge) });
  }

  const node = selected && "node" in selected ? selected.node : undefined;
  const relationship = selected && "edge" in selected ? selected : undefined;
  const evidence = node?.evidence ?? relationship?.edge.evidence ?? [];
  const unverified = diagram.edges.filter(edge => edge.status === "unverified");
  const canvas = diagram.nodes.length > 0 ? (
    <Suspense fallback={<p role="status">{t("reports.architecture.diagram.loading")}</p>}>
      <DiagramCanvas key={`${history.length}/${activeFile ?? ""}`} diagram={diagram} onNode={chooseNode} onEdge={chooseEdge} />
    </Suspense>
  ) : <p>{t("reports.architecture.diagram.empty")}</p>;

  return (
    <section className="space-y-3" aria-label={t("reports.architecture.diagram.title")}>
      {systems.length > 0 && <>
        {history.length > 1 && <nav aria-label={t("reports.architecture.diagram.breadcrumbs")}>
          <ol className="flex flex-wrap items-center gap-1 text-sm">
            {history.map(({ scope, title: scopeTitle }, index) => (
              <li key={index}>
                {index === history.length - 1 ? <span aria-current="page">{scopeTitle ?? title}</span> : (
                  <Button type="button" variant="link" size="sm" onClick={() => {
                    focusHeading.current = true;
                    setHistory(history.slice(0, index + 1));
                    setSelected(undefined);
                    setActiveFile(undefined);
                  }}>{scopeTitle ?? t(`reports.architecture.diagram.${scope.level}`)}</Button>
                )}
              </li>
            ))}
          </ol>
        </nav>}
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className="font-semibold" ref={heading} tabIndex={-1}>{title}</h2>
          {diagramsBase && diagram.nodes.length > 0 && !report.error && <Button type="button" variant="outline" size="sm" disabled={!sourcesReady} onClick={openInDiagrams}>
            {t("reports.architecture.diagram.openDiagrams")}
          </Button>}
        </div>
        {handoffError && <p role="alert" className="text-sm text-text-secondary">{t("reports.architecture.diagram.handoffFailed")}</p>}
        {system && <p className="break-all font-mono text-xs text-text-secondary">{system.commit}</p>}
        <div className={`grid min-w-0 items-start gap-4${selected ? " lg:grid-cols-[minmax(0,1fr)_20rem]" : ""}`}>
          <div className="min-w-0 space-y-3">
            {detail ? (
              <QueryState data={report.data} isLoading={report.isLoading} error={report.error}
                errorMessage={t("reports.architecture.loadFailed")} onRetry={() => void report.refetch()}>
                {() => canvas}
              </QueryState>
            ) : canvas}
            {diagram.nodes.length > 0 && (
              <details>
                <summary className="cursor-pointer text-sm font-medium">{t("reports.architecture.diagram.elements")}</summary>
                <ul className="mt-2 max-h-60 space-y-1 overflow-auto text-sm">
                  {diagram.nodes.map(item => <li key={item.id}>
                    <Button type="button" variant="link" size="sm" onClick={() => chooseNode(item.id)}>{item.name}</Button>
                  </li>)}
                  {diagram.edges.map(item => <li key={item.id}>
                    <Button type="button" variant="link" size="sm" onClick={() => chooseEdge(item.id)}>
                      {edgeDirection(item)} · {item.label}
                    </Button>
                  </li>)}
                </ul>
              </details>
            )}
          </div>
          {selected && <aside className="min-w-0 space-y-2 break-words rounded-lg border border-border p-3 text-sm"
            aria-label={t("reports.architecture.diagram.evidence")}>
            <h3 className="font-semibold">{node?.name ?? relationship?.edge.label}</h3>
            {node && <Badge>{t(`reports.architecture.diagram.kind.${node.kind}`)}</Badge>}
            {node?.description && <p>{node.description}</p>}
            {node?.technology && <p>{node.technology}</p>}
            {relationship && <>
              <p>{relationship.direction}</p>
              {relationship.edge.protocol && <p>{relationship.edge.protocol}</p>}
              <Badge>{t(`reports.architecture.diagram.${relationship.edge.status}`)}</Badge>
              {relationship.edge.gap && <p>{relationship.edge.gap}</p>}
              {relationship.edge.rules && <ul className="space-y-1">
                {relationship.edge.rules.map(({ rule, status, reason }, index) => <li key={index}>
                  {rule} · {t(`reports.architecture.status.${status}`, { defaultValue: status })}
                  {reason && ` · ${t(`reports.architecture.status.${reason}`, { defaultValue: reason })}`}
                </li>)}
              </ul>}
            </>}
            {node?.gaps?.map(gap => <p key={gap}>{t("reports.architecture.diagram.unverified")} · {gap}</p>)}
            {evidence.length > 0 && (!node?.file || node.declaration) && <ul className="space-y-1">
              {evidence.map(({ repository, path, line }, index) => {
                const source = repositories.get(repository);
                const input = overview.inputs.find(item => item.repository_id === repository);
                const label = `${source?.public_name ?? repository} · ${path}${line ? ` · L${line}` : ""}`;
                return <li key={index}>
                  {source && input ? <TextLink asChild>
                    <Link to={sourcePath(source, input.commit, path, line)}>{label}</Link>
                  </TextLink> : label}
                </li>;
              })}
            </ul>}
            {node?.declaration && <p>
              {t(`reports.architecture.codeKind.${node.declaration.kind}`, { defaultValue: node.declaration.kind })}
              {node.declaration.conditional && <> · {t("reports.architecture.codeConditional")}</>}
            </p>}
            {node?.file && !node.declaration && repository && report.data && (
              <SourceEvidence file={node.file} repository={repository} report={report.data} />
            )}
          </aside>}
        </div>
      </>}
      {(gaps.length > 0 || unverified.length > 0) && <div className="space-y-1 text-sm">
        <h3 className="font-medium">{t("reports.architecture.diagram.coverage")}</h3>
        <ul className="space-y-1">
          {gaps.map(({ repository, status }) => <li key={repository}>
            {repositories.get(repository)?.public_name ?? repository} · {t(`reports.architecture.diagram.${status}`)}
          </li>)}
          {unverified.map(edge => <li key={edge.id}>
            <Button type="button" variant="link" size="sm" onClick={() => chooseEdge(edge.id)}>
              {edgeDirection(edge)} · {edge.label} · {t("reports.architecture.diagram.unverified")}
            </Button>
          </li>)}
        </ul>
      </div>}
    </section>
  );
}
