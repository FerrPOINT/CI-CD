export type CodeElement = {
  name: string;
  kind: string;
  line: number;
  scope?: string[];
  conditional?: boolean;
};

export type SourceFile = {
  path: string | null;
  path_bytes?: string;
  coverage: string;
  code_elements?: CodeElement[];
  origin: { kind: string; reason?: string };
  classification:
    | { status: "classified"; component: string; layer: string | null; module: string | null; role: string }
    | { status: "unclassified"; reason: string; role?: string };
};

type RustEdge = {
  from: string;
  to?: string | null;
  name?: string;
  segments?: string[];
  line: number;
  status: string;
};

export type ScanReport = {
  schema_version: 1;
  scanner_version: string;
  input: { repository_id: string; commit: string };
  files: SourceFile[];
  rust_edges: RustEdge[];
  rust_rules: {
    revision: string;
    results: { rule: string; edge: number; status: string; reason?: string | null }[];
  };
  react_rules: {
    revision: string;
    results: {
      path: string;
      status: string;
      rules: string[];
      findings: { rule?: string | null; line: number; message: string }[];
    }[];
  };
  typescript: {
    files: {
      path: string;
      imports: { line: number; status: string; target?: string; specifier?: string }[];
    }[];
  };
};

export function reportVersion(value: unknown): ScanReport {
  const report = value as ScanReport;
  if (report?.schema_version !== 1 || !Array.isArray(report.files)) {
    throw new Error("Unsupported architecture report schema");
  }
  return report;
}

export function groupFiles(files: SourceFile[]) {
  const parts = new Map<string, Map<string, SourceFile[]>>();
  for (const file of files) {
    const classification = file.classification;
    const part = file.origin.kind === "generated" || file.origin.kind === "third_party"
      ? file.origin.kind
      : classification.status === "classified" ? `component:${classification.component}` : "";
    const module =
      classification.status === "classified" ? (classification.module ?? "") : "";
    const modules = parts.get(part) ?? new Map<string, SourceFile[]>();
    parts.set(part, modules);
    const group = modules.get(module) ?? [];
    modules.set(module, group);
    group.push(file);
  }
  return parts;
}

export function sourceName(file: SourceFile) {
  return file.path ?? `base64:${file.path_bytes}`;
}
