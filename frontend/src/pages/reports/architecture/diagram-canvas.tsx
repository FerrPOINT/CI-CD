import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { graphlib, layout } from "@dagrejs/dagre";
import { Background, BaseEdge, Controls, EdgeLabelRenderer, MarkerType, Position, ReactFlow,
  type Edge, type EdgeProps, type Node } from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import type { Diagram } from "./diagram-model";

const width = 216;
const height = 68;
type Point = { x: number; y: number };
type ArchitectureEdge = Edge<{ points: Point[]; labelPosition: Point }, "architecture">;

function ArchitectureLink({ id, data, label, style, markerEnd }: EdgeProps<ArchitectureEdge>) {
  if (!data) return null;
  const { points, labelPosition } = data;
  const path = points.map(({ x, y }, index) => `${index ? "L" : "M"} ${x},${y}`).join(" ");
  return <>
    <BaseEdge id={id} path={path} style={style} markerEnd={markerEnd} />
    <EdgeLabelRenderer>
      <span className="pointer-events-none absolute w-44 rounded bg-surface px-1 text-center text-xs text-text-primary"
        style={{ transform: `translate(-50%, -50%) translate(${labelPosition.x}px, ${labelPosition.y}px)` }}>
        {label}
      </span>
    </EdgeLabelRenderer>
  </>;
}

const edgeTypes = { architecture: ArchitectureLink };

function layoutDiagram(diagram: Diagram) {
  const graph = new graphlib.Graph({ multigraph: true });
  graph.setGraph({ rankdir: "LR", ranksep: 56, nodesep: 34, edgesep: 28 });
  graph.setDefaultEdgeLabel(() => ({}));
  for (const node of diagram.nodes) graph.setNode(node.id, { width, height });
  for (const edge of diagram.edges) graph.setEdge(edge.from, edge.to, { width: 176, height: 40, labelpos: "c" }, edge.id);
  layout(graph);

  const nodes: Node[] = diagram.nodes.map(node => {
    const position = graph.node(node.id);
    return {
      id: node.id, position: { x: position.x - width / 2, y: position.y - height / 2 },
      sourcePosition: Position.Right, targetPosition: Position.Left, ariaLabel: node.name,
      data: { label: node.name },
      style: { width, height, display: "grid", placeItems: "center", overflowWrap: "anywhere",
        background: "var(--color-surface-raised)", color: "var(--color-text-primary)",
        borderColor: "var(--color-border-strong)", fontSize: 15, fontWeight: 550, cursor: "pointer" },
    };
  });
  const edges: ArchitectureEdge[] = diagram.edges.map(edge => {
    const route = graph.edge({ v: edge.from, w: edge.to, name: edge.id });
    return {
      id: edge.id, source: edge.from, target: edge.to, type: "architecture", label: edge.label, ariaLabel: edge.label,
      data: { points: route.points, labelPosition: { x: route.x, y: route.y } },
      markerEnd: { type: MarkerType.ArrowClosed, color: "var(--color-text-secondary)" },
      style: { stroke: "var(--color-text-secondary)", strokeDasharray: edge.status === "unverified" ? "5 4" : undefined },
    };
  });
  return { nodes, edges };
}

export default function DiagramCanvas({ diagram, onNode, onEdge }: {
  diagram: Diagram; onNode: (id: string) => void; onEdge: (id: string) => void;
}) {
  const { t } = useTranslation();
  const { nodes, edges } = useMemo(() => layoutDiagram(diagram), [diagram]);

  return (
    <div className="h-[28rem] rounded-lg border border-border bg-surface" aria-label={t("reports.architecture.diagram.canvas")}>
      <ReactFlow nodes={nodes} edges={edges} edgeTypes={edgeTypes} fitView minZoom={0.05} onlyRenderVisibleElements
        nodesDraggable={false} nodesConnectable={false} deleteKeyCode={null}
        nodesFocusable={false} edgesFocusable={false}
        onNodeClick={(_, node) => onNode(node.id)} onEdgeClick={(_, edge) => onEdge(edge.id)}
        ariaLabelConfig={{
          "controls.ariaLabel": t("reports.architecture.diagram.controls"),
          "controls.zoomIn.ariaLabel": t("reports.architecture.diagram.zoomIn"),
          "controls.zoomOut.ariaLabel": t("reports.architecture.diagram.zoomOut"),
          "controls.fitView.ariaLabel": t("reports.architecture.diagram.fit"),
        }}>
        <Controls showInteractive={false} />
        <Background color="var(--color-border-strong)" gap={20} />
      </ReactFlow>
    </div>
  );
}
