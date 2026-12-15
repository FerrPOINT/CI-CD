import { transportViewSelection, type NamespaceLocation } from "@pdlc/ui/lib";

export function trackerIssueUrl(
  trackerUiUrl: string,
  issueId: string,
  view: string,
  namespace?: NamespaceLocation | null,
): string {
  const url = new URL(trackerUiUrl);
  url.pathname = `${url.pathname.replace(/\/+$/, "")}/issues/${encodeURIComponent(issueId)}`;
  if (namespace) {
    url.searchParams.set("registry_instance_id", namespace.registry_instance_id);
    url.searchParams.set("space_id", namespace.namespace_id);
  }
  return transportViewSelection(url.href, view);
}
