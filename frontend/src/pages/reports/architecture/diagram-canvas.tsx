import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { Background, BaseEdge, Controls, EdgeLabelRenderer, MarkerType, Position, ReactFlow,
  type Edge, type EdgeProps, type Node } from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import type { Diagram } from "./diagram-model";
import { layoutDiagram, diagramNodeSize } from "./diagram-layout";

const { width, height } = diagramNodeSize;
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

function canvasElements(diagram: Diagram) {
  const graph = layoutDiagram(diagram);
  const nodes: Node[] = diagram.nodes.map(node => {
    const position = graph.nodes.get(node.id)!;
    return {
      id: node.id, position,
      sourcePosition: Position.Right, targetPosition: Position.Left, ariaLabel: node.name,
      data: { label: node.name },
      style: { width, height, display: "grid", placeItems: "center", overflowWrap: "anywhere",
        background: "var(--color-surface-raised)", color: "var(--color-text-primary)",
        borderColor: "var(--color-border-strong)", fontSize: 15, fontWeight: 550, cursor: "pointer" },
    };
  });
  const edges: ArchitectureEdge[] = diagram.edges.map(edge => {
    const route = graph.edges.get(edge.id)!;
    return {
      id: edge.id, source: edge.from, target: edge.to, type: "architecture", label: edge.label, ariaLabel: edge.label,
      data: route,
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
  const { nodes, edges } = useMemo(() => canvasElements(diagram), [diagram]);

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
