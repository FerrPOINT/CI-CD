export function trackerIssueUrl(trackerUiUrl: string, issueId: string): string {
  return `${trackerUiUrl.replace(/\/+$/, "")}/issues/${encodeURIComponent(issueId)}`;
}
