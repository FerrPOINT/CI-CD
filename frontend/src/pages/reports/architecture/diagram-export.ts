import { diagramNodeSize, layoutDiagram } from "./diagram-layout";
import type { Diagram, GraphEvidence, Scope } from "./diagram-model";

export type SnapshotReference = {
  project: string;
  scan: string;
  digest: string;
  scope: Scope;
  activeFile?: string;
  inputs: { repository_id: string; commit: string }[];
};

type ResolvedEvidence = GraphEvidence & { url?: string; commit?: string };

function xml(value: string) {
  return value.replace(/[&<>"'\n\r]/g, character => ({
    "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&apos;",
    "\n": "&#10;", "\r": "",
  })[character] ?? "");
}

function evidenceAttributes(evidence: ResolvedEvidence[]) {
  const primary = evidence.find(item => item.url)?.url;
  return ` evidence="${xml(JSON.stringify(evidence))}"${primary ? ` link="${xml(primary)}"` : ""}`;
}

/** Serializes the existing Forge graph and layout, without interpreting declarations or source code. */
export function exportDrawio(diagram: Diagram, reference: SnapshotReference, title: string,
  resolve: (evidence: GraphEvidence) => ResolvedEvidence) {
  const positions = layoutDiagram(diagram);
  const { width, height } = diagramNodeSize;
  const ids = new Map(diagram.nodes.map((node, index) => [node.id, `n-${index}`]));
  const links: { label: string; sourceId: string; evidence: ResolvedEvidence }[] = [];
  const nodes = diagram.nodes.map(node => {
    const position = positions.nodes.get(node.id)!;
    const evidence = (node.evidence ?? []).map(resolve);
    links.push(...evidence.filter(item => item.url).map(item => ({ label: node.name, sourceId: node.id, evidence: item })));
    const details = [node.description, node.technology, ...(node.gaps ?? []),
      ...evidence.map(item => `${item.path}${item.line ? `:${item.line}` : ""} · ${item.commit ?? item.repository}`)].filter(Boolean).join("\n");
    const label = [node.name, node.technology].filter(Boolean).join("\n");
    return `<object id="${ids.get(node.id)}" label="${xml(label)}" sourceId="${xml(node.id)}" kind="${xml(node.kind)}" tooltip="${xml(details)}" gaps="${xml(JSON.stringify(node.gaps ?? []))}"${node.destination ? ` destination="${xml(JSON.stringify(node.destination))}"` : ""}${evidenceAttributes(evidence)}><mxCell vertex="1" parent="1" style="rounded=1;whiteSpace=wrap;html=0;fillColor=#1168bd;strokeColor=#0b4889;fontColor=#ffffff;spacing=6;"><mxGeometry x="${position.x}" y="${position.y + 110}" width="${width}" height="${height}" as="geometry"/></mxCell></object>`;
  });
  const edges = diagram.edges.map((edge, index) => {
    const route = positions.edges.get(edge.id)!;
    const evidence = edge.evidence.map(resolve);
    links.push(...evidence.filter(item => item.url).map(item => ({ label: edge.label, sourceId: edge.id, evidence: item })));
    const details = [edge.protocol, edge.gap, ...(edge.rules ?? []).map(rule => `${rule.rule}: ${rule.status}`),
      ...evidence.map(item => `${item.path}${item.line ? `:${item.line}` : ""} · ${item.commit ?? item.repository}`)].filter(Boolean).join("\n");
    const label = [edge.label, edge.protocol, edge.status].filter(Boolean).join("\n");
    const points = route.points.slice(1, -1).map(point => `<mxPoint x="${point.x}" y="${point.y + 110}"/>`).join("");
    return `<object id="e-${index}" label="${xml(label)}" sourceId="${xml(edge.id)}" status="${edge.status}" tooltip="${xml(details)}"${evidenceAttributes(evidence)}><mxCell edge="1" parent="1" source="${ids.get(edge.from)}" target="${ids.get(edge.to)}" style="edgeStyle=segmentEdgeStyle;rounded=1;html=0;endArrow=block;strokeColor=#64748b;fontSize=12;labelBackgroundColor=#ffffff;${edge.status === "unverified" ? "dashed=1;" : ""}"><mxGeometry relative="1" as="geometry"><Array as="points">${points}</Array></mxGeometry></mxCell></object>`;
  });
  const heading = `${title}\nСнимок ${reference.scan} · ${reference.digest.slice(0, 12)}`;
  const evidenceRows = links.map(({ label, sourceId, evidence }, index) => {
    const text = `${label}\n${evidence.path}${evidence.line ? `:${evidence.line}` : ""} · ${evidence.commit ?? evidence.repository}`;
    return `<object id="link-${index}" sourceId="${xml(sourceId)}" label="${xml(text)}" link="${xml(evidence.url!)}"><mxCell vertex="1" parent="1" style="text;html=0;whiteSpace=wrap;strokeColor=none;fillColor=none;fontColor=#1168bd;align=left;"><mxGeometry x="0" y="${index * 56}" width="1080" height="52" as="geometry"/></mxCell></object>`;
  });
  const evidencePage = evidenceRows.length ? `<diagram id="evidence" name="Доказательства"><mxGraphModel grid="0" page="0"><root><mxCell id="0"/><mxCell id="1" parent="0"/>${evidenceRows.join("")}</root></mxGraphModel></diagram>` : "";
  return `<mxfile compressed="false"><diagram id="architecture" name="${xml(title)}" snapshot="${xml(JSON.stringify(reference))}"><mxGraphModel grid="1" gridSize="10" page="0"><root><mxCell id="0"/><mxCell id="1" parent="0"/><mxCell id="heading" value="${xml(heading)}" vertex="1" parent="1" style="text;html=0;strokeColor=none;fillColor=none;fontSize=20;fontStyle=1;align=left;"><mxGeometry x="0" y="0" width="880" height="70" as="geometry"/></mxCell>${nodes.join("")}${edges.join("")}</root></mxGraphModel></diagram>${evidencePage}</mxfile>`;
}
