import { graphlib, layout } from "@dagrejs/dagre";
import type { Diagram } from "./diagram-model";

export const diagramNodeSize = { width: 216, height: 68 };

type Point = { x: number; y: number };
type Route = { points: Point[]; labelPosition: Point };

export function layoutDiagram(diagram: Diagram): { nodes: Map<string, Point>; edges: Map<string, Route> } {
  const { width, height } = diagramNodeSize;
  const graph = new graphlib.Graph({ multigraph: true });
  graph.setGraph({ rankdir: "LR", ranksep: 56, nodesep: 34, edgesep: 28 });
  graph.setDefaultEdgeLabel(() => ({}));
  for (const node of diagram.nodes) graph.setNode(node.id, { width, height });
  for (const edge of diagram.edges) graph.setEdge(edge.from, edge.to, { width: 176, height: 40, labelpos: "c" }, edge.id);
  layout(graph);
  return {
    nodes: new Map(diagram.nodes.map(node => {
      const position = graph.node(node.id);
      return [node.id, { x: position.x - width / 2, y: position.y - height / 2 }];
    })),
    edges: new Map(diagram.edges.map(edge => {
      const route = graph.edge({ v: edge.from, w: edge.to, name: edge.id });
      return [edge.id, { points: route.points, labelPosition: { x: route.x, y: route.y } }];
    })),
  };
}
