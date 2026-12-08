import { describe, expect, it } from "vitest";
import { groupFiles, reportVersion, sourceName, type SourceFile } from "./report";

describe("architecture inventory", () => {
  it("keeps excluded and unclassified files even when they have no source URL", () => {
    const authored: SourceFile = {
      path: "frontend/src/pages/index.tsx",
      coverage: "typescript",
      origin: { kind: "unmarked" },
      classification: {
        status: "classified",
        component: "frontend",
        layer: "pages",
        module: null,
        role: "source",
      },
    };
    const generated: SourceFile = {
      ...authored,
      path: "frontend/src/api/schema.d.ts",
      coverage: "inventory_only",
      origin: { kind: "generated" },
    };
    const unclassified: SourceFile = {
      path: null,
      path_bytes: "/w==",
      coverage: "non_utf8_path",
      origin: { kind: "unknown" },
      classification: { status: "unclassified", reason: "non_utf8_path" },
    };
    const groups = groupFiles([authored, generated, unclassified]);

    expect(groups.get("component:frontend")?.get("")).toEqual([authored]);
    expect(groups.get("generated")?.get("")).toEqual([generated]);
    expect(groups.get("")?.get("")).toEqual([unclassified]);
    expect(sourceName(unclassified)).toBe("base64:/w==");
  });

  it("rejects a snapshot report with an unsupported format", () => {
    expect(() => reportVersion({ schema_version: 2, files: [] })).toThrow(
      "Unsupported architecture report schema",
    );
  });
});
