import type { components } from "@/api/schema";
import type { CodeElement, ScanReport, SourceFile } from "./report";

type Location = { path: string; object: string; line?: number };
type Evidence =
  | { status: "declared" | "located"; source: Location }
  | { status: "unverified"; path: string };
type DeclarationNode = {
  id: string;
  kind: "person" | "external_system" | "container" | "store";
  name: string;
  description: string;
  system?: string;
  technology?: string;
  evidence: Evidence;
  source_roots?: { path: string; status: "located" | "unverified" }[];
};
type Interface = { container: string; contract: string; protocol: string; evidence: Evidence };
type Declaration = {
  status: "declared";
  source: Location;
  system: { id: string; name: string; description: string };
  nodes: DeclarationNode[];
  relationships: {
    id: string; from: string; to: string; description: string;
    protocol?: string; contract?: string; evidence: Evidence;
  }[];
  interfaces: Interface[];
};

export type System = { repository: string; commit: string; declaration: Declaration };
export type GraphEvidence = { repository: string; path: string; line?: number };
export type Scope =
  | { level: "C1" }
  | { level: "C2"; repository: string }
  | { level: "C3"; repository: string; container: string }
  | { level: "C4"; repository: string; container: string; component: string };

export type DiagramNode = {
  id: string; name: string; kind: string; description?: string; technology?: string;
  evidence?: GraphEvidence[]; gaps?: string[]; destination?: Scope;
  file?: SourceFile; declaration?: CodeElement;
};
export type DiagramEdge = {
  id: string; from: string; to: string; label: string; protocol?: string;
  status: "confirmed" | "declared" | "unverified"; evidence: GraphEvidence[]; gap?: string;
  rules?: { rule: string; status: string; reason?: string | null }[];
};
export type Diagram = { nodes: DiagramNode[]; edges: DiagramEdge[] };

export function snapshotSystems(overview: components["schemas"]["Snapshot"]) {
  const declarations = new Map(overview.c4_inputs.map(input => [input.repository_id, input.declaration]));
  const systems: System[] = [];
  const gaps: { repository: string; status: string }[] = [];
  for (const { repository_id: repository, commit } of overview.inputs) {
    const declaration = declarations.get(repository) as unknown as Declaration | { status: "missing" | "invalid" } | null | undefined;
    if (declaration?.status === "declared" && declaration.system?.id && declaration.source?.path &&
      Array.isArray(declaration.nodes) && Array.isArray(declaration.relationships) && Array.isArray(declaration.interfaces)) {
      systems.push({ repository, commit, declaration });
    } else {
      gaps.push({ repository, status: !declaration ? "unavailable" : declaration.status === "missing" ? "missing" : "invalid" });
    }
  }
  return { systems, gaps };
}

const systemId = (system: System) => system.repository;
const nodeId = (system: System, id: string) => `${system.repository}/${id}`;

function locations(repository: string, evidence: Evidence): GraphEvidence[] {
  return evidence.status === "unverified" ? [] : [{ repository, ...evidence.source }];
}

function provider(system: System, contract: string, protocol?: string) {
  const service = system.declaration.interfaces.find(item =>
    item.contract === contract && item.protocol === protocol && item.evidence.status === "located");
  if (!service) return;
  const node = system.declaration.nodes.find(item => item.id === service.container && item.kind === "container");
  if (node) return { system, service, node };
}

export function contextDiagram(systems: System[], repository?: string): Diagram {
  const nodes = new Map<string, DiagramNode>();
  const edges: DiagramEdge[] = [];
  const selected = repository ? systems.filter(system => system.repository === repository) : systems;
  function addSystem(system: System) {
    const id = systemId(system);
    const { name, description } = system.declaration.system;
    nodes.set(id, { id, name, description, kind: "system",
      evidence: [{ repository: system.repository, ...system.declaration.source }],
      destination: { level: "C2", repository: system.repository } });
    return id;
  }
  function addNode(system: System, node: DeclarationNode, outside = false) {
    const sharedExternal = !repository && node.kind === "external_system" && node.system;
    const id = sharedExternal ? `external/${node.system}` : nodeId(system, node.id);
    const evidence = locations(system.repository, node.evidence);
    const existing = nodes.get(id);
    if (existing) {
      if (sharedExternal && !existing.evidence?.some(item => item.repository === system.repository)) {
        existing.evidence?.push(...evidence);
      }
      return id;
    }
    nodes.set(id, { id, name: node.name, kind: outside ? "external_container" : node.kind,
      description: node.description, technology: node.technology,
      evidence,
      gaps: [...(node.evidence.status === "unverified" ? [node.evidence.path] : []),
        ...(node.source_roots ?? []).filter(root => root.status === "unverified").map(root => root.path)],
      destination: node.kind === "container"
        ? outside ? { level: "C2", repository: system.repository }
          : { level: "C3", repository: system.repository, container: node.id }
        : undefined });
    return id;
  }
  const internal = (node: DeclarationNode) => node.kind === "container" || node.kind === "store";

  for (const system of selected) {
    if (!repository) addSystem(system);
    for (const node of system.declaration.nodes) {
      if (node.kind === "person" || (repository && internal(node))) addNode(system, node);
    }
    const declared = new Map(system.declaration.nodes.map(node => [node.id, node]));
    for (const relationship of system.declaration.relationships) {
      const source = declared.get(relationship.from);
      const target = declared.get(relationship.to);
      if (!source || !target || (!repository && internal(source) && internal(target))) continue;

      const candidates = target.kind === "external_system"
        ? systems.filter(item => item.declaration.system.id === target.system) : [];
      const targetSystem = candidates.length === 1 ? candidates[0] : undefined;
      const match = targetSystem && relationship.contract && relationship.evidence.status === "located"
        ? provider(targetSystem, relationship.contract, relationship.protocol) : undefined;
      const from = !repository && internal(source) ? systemId(system) : addNode(system, source);
      let to: string;
      if (repository) to = match ? addNode(match.system, match.node, true) : addNode(system, target);
      else if (targetSystem) to = addSystem(targetSystem);
      else to = internal(target) ? systemId(system) : addNode(system, target);
      const status = match ? "confirmed" : relationship.contract || relationship.evidence.status === "unverified"
        ? "unverified" : "declared";
      const evidence = locations(system.repository, relationship.evidence);
      if (match) evidence.push(...locations(match.system.repository, match.service.evidence));
      edges.push({ id: nodeId(system, relationship.id), from, to, label: relationship.description,
        protocol: relationship.protocol, status, evidence,
        gap: relationship.evidence.status === "unverified" ? relationship.evidence.path
          : !match ? relationship.contract : undefined });
    }
  }
  return { nodes: [...nodes.values()], edges };
}

function componentFiles(system: System, container: string, report: ScanReport) {
  const roots = system.declaration.nodes.flatMap(node => (node.source_roots ?? [])
    .filter(root => root.status === "located").map(root => ({ ...root, container: node.id })));
  const groups = new Map<string, SourceFile[]>();
  for (const file of report.files) {
    const { path, classification } = file;
    if (!path || classification.status !== "classified" || file.origin.kind === "generated" ||
      file.origin.kind === "third_party" || (file.coverage !== "rust" && file.coverage !== "typescript")) continue;
    const matches = roots.filter(root => root.path === "." || path.startsWith(`${root.path}/`));
    const depth = (root: { path: string }) => root.path === "." ? 0 : root.path.length;
    const longest = Math.max(...matches.map(depth));
    const owners = new Set(matches.filter(root => depth(root) === longest).map(root => root.container));
    if (owners.size !== 1 || !owners.has(container)) continue;
    const name = [classification.component, classification.layer, classification.module].filter(Boolean).join(" / ");
    const group = groups.get(name) ?? [];
    group.push(file);
    groups.set(name, group);
  }
  return groups;
}

export function codeDiagram(system: System, scope: Extract<Scope, { level: "C3" | "C4" }>, report: ScanReport,
  activeFile: string | undefined, terms: { imports: string; declares: string }): Diagram {
  const groups = componentFiles(system, scope.container, report);
  const nodes: DiagramNode[] = [];
  const edges = new Map<string, DiagramEdge>();
  const paths = new Map<string, string>();
  if (scope.level === "C3") {
    for (const [component, files] of groups) {
      nodes.push({ id: component, name: component, kind: "component", destination: { ...scope, level: "C4", component } });
      for (const file of files) paths.set(file.path!, component);
    }
  } else {
    for (const file of groups.get(scope.component) ?? []) {
      const path = file.path!;
      paths.set(path, path);
      const component = file.classification.status === "classified" ? file.classification.component : "";
      const name = path.startsWith(`${component}/`) ? path.slice(component.length + 1) : path;
      nodes.push({ id: path, name, kind: "file", file,
        evidence: [{ repository: system.repository, path }] });
      if (path !== activeFile) continue;
      for (const [index, declaration] of (file.code_elements ?? []).entries()) {
        const id = `declaration:${index}`;
        const evidence = [{ repository: system.repository, path, line: declaration.line }];
        nodes.push({ id, name: [...(declaration.scope ?? []), declaration.name].join("::"),
          kind: "declaration", file, declaration, evidence });
        edges.set(id, { id, from: path, to: id, label: terms.declares, status: "confirmed", evidence });
      }
    }
  }
  function addImport(source: string, target: string, line: number, rules: NonNullable<DiagramEdge["rules"]>) {
    const from = paths.get(source);
    const to = paths.get(target);
    if (!from || !to || from === to) return;
    const id = JSON.stringify([from, to]);
    const edge: DiagramEdge = edges.get(id) ?? { id, from, to, label: terms.imports, status: "confirmed", evidence: [] };
    edge.evidence.push({ repository: system.repository, path: source, line });
    if (rules.length) (edge.rules ??= []).push(...rules);
    edges.set(id, edge);
  }
  const rustRules = new Map<number, ScanReport["rust_rules"]["results"]>();
  for (const rule of report.rust_rules.results) {
    const rules = rustRules.get(rule.edge) ?? [];
    rules.push(rule);
    rustRules.set(rule.edge, rules);
  }
  for (const [index, edge] of report.rust_edges.entries()) {
    if (edge.to && (edge.status === "resolved" || edge.status === "resolved_module_prefix")) {
      addImport(edge.from, edge.to, edge.line, rustRules.get(index) ?? []);
    }
  }
  const reactRules = new Map(report.react_rules.results.map(rule => [rule.path, rule]));
  for (const file of report.typescript.files) {
    for (const imported of file.imports) {
      if (!imported.target || imported.status !== "resolved") continue;
      const rules = reactRules.get(file.path)?.findings.flatMap(finding => finding.line === imported.line && finding.rule
        ? [{ rule: finding.rule, status: "violation", reason: finding.message }] : []) ?? [];
      addImport(file.path, imported.target, imported.line, rules);
    }
  }
  return { nodes, edges: [...edges.values()] };
}
