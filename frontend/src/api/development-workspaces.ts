import { api } from "./client";
import type { components } from "./schema";
import { transportViewSelection, type NamespaceLocation } from "@pdlc/ui/lib";
import { workspaceKey } from "./workspaces";

export type DevelopmentWorkspace =
  components["schemas"]["DevelopmentWorkspace"];
export type WorkspaceListItem = components["schemas"]["WorkspaceDevelopmentRow"];
export type WorkspaceDetail =
  components["schemas"]["DevelopmentWorkspaceDetail"];
export type WorkspaceOperation =
  components["schemas"]["DevelopmentWorkspaceOperation"];
export type WorkspaceCommand = components["schemas"]["WorkspaceAction"];
export type OperationRequest = components["schemas"]["OperationRequest"];
export type RegisterWorkspace = components["schemas"]["RegisterWorkspace"];
export type WorkspaceTrackerProject = components["schemas"]["WorkspaceTrackerProject"];
const path = (id: string) =>
  `/development-workspaces/${encodeURIComponent(id)}`;
export const developmentWorkspaceKeys = {
  configurations: (
    ref: NamespaceLocation | null,
    search: string,
    offset: number,
    view: string,
    repository: string | null,
  ) =>
    [
      "development-workspace-configurations",
      ref?.registry_instance_id,
      ref?.namespace_id,
      search,
      offset,
      view,
      repository,
    ] as const,
  list: (ref: NamespaceLocation, view: string, repository: string | null) =>
    ["development-workspaces", workspaceKey(ref), view, repository] as const,
  detail: (id: string) => ["development-workspace", id] as const,
  targets: (project: string) =>
    ["development-workspace-targets", project] as const,
  trackerProjects: (project: string, offset: number, projects: string) =>
    ["development-workspace-tracker-projects", project, offset, projects] as const,
  operations: (id: string) => ["development-workspace-operations", id] as const,
};
export const developmentWorkspaces = {
  configurations: (
    ref: NamespaceLocation,
    search: string,
    offset: number,
    view: string,
    repository: string | null,
    signal?: AbortSignal,
  ) =>
    api<components["schemas"]["ConfigPage"]>(
      transportViewSelection(
        (repository ? `/catalog/repositories/${encodeURIComponent(repository)}/delivery-configs` : "/delivery-configurations") +
          "?" + new URLSearchParams({
            managed: "true",
            registry_instance_id: ref.registry_instance_id,
            namespace_id: ref.namespace_id,
            limit: "20",
            offset: String(offset),
            search,
          }),
        view,
      ),
      { signal },
    ),
  list: (
    ref: NamespaceLocation, view: string, repository: string | null,
    limit: number, offset: number, signal: AbortSignal, id?: string,
  ) => {
    const filter = new URLSearchParams({ limit: String(limit), offset: String(offset) });
    if (repository) filter.set("repository_id", repository);
    if (id) filter.set("workspace_id", id);
    return api<components["schemas"]["WorkspaceDevelopmentPage"]>(
      transportViewSelection(`/workspace-spaces/${workspaceKey(ref)}/development-workspaces?${filter}`, view),
      { signal },
    );
  },
  targets: (project: string, signal?: AbortSignal) =>
    api<components["schemas"]["DevelopmentWorkspaceTargets"]>(
      `/projects/${encodeURIComponent(project)}/development-workspace-profiles`,
      { signal },
    ),
  trackerProjects: (project: string, offset: number, projects: string, signal?: AbortSignal) =>
    api<components["schemas"]["WorkspaceTrackerProjectPage"]>(
      `/projects/${encodeURIComponent(project)}/development-workspace-tracker-projects?limit=20&offset=${offset}${projects}`,
      { signal },
    ),
  detail: (id: string, signal?: AbortSignal) =>
    api<WorkspaceDetail>(path(id), { signal }),
  register: (project: string, payload: RegisterWorkspace) =>
    api<WorkspaceOperation>(
      `/projects/${encodeURIComponent(project)}/development-workspaces`,
      { method: "POST", body: JSON.stringify(payload) },
    ),
  submit: (id: string, payload: OperationRequest) =>
    api<WorkspaceOperation>(`${path(id)}/operations`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),
  operation: (id: string, operation: string, signal?: AbortSignal) =>
    api<WorkspaceOperation>(
      `${path(id)}/operations/${encodeURIComponent(operation)}`,
      { signal },
    ),
  operations: (id: string, signal?: AbortSignal) =>
    api<WorkspaceOperation[]>(`${path(id)}/operations?limit=20`, { signal }),
  reconcile: (id: string, operation: string) =>
    api<WorkspaceOperation>(
      `${path(id)}/operations/${encodeURIComponent(operation)}/reconcile`,
      { method: "POST" },
    ),
};
