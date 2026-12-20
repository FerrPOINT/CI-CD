import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { useParams, useSearchParams } from "react-router";
import { useTranslation } from "react-i18next";
import {
  Disclosure, EmptyState, NamespaceLink as Link, Notice, PageHeader, TextLink, usePlatformServices,
} from "@pdlc/ui/ui";
import { useApplicationAccess } from "@pdlc/ui/auth";
import { transportViewSelection, useViewSearch } from "@pdlc/ui/lib";
import { api } from "@/api/client";
import { sessionRevision } from "@/api/auth";
import type { components } from "@/api/schema";
import { QueryState } from "@/shared/ui/query-state";
import { ScanForm } from "./scan-form";
import { SnapshotExplorer } from "./snapshot";

type Snapshot = components["schemas"]["Snapshot"];
type ScanProgress = components["schemas"]["ScanProgress"];

export default function ArchitecturePage() {
  const { t, i18n } = useTranslation();
  const { services } = usePlatformServices();
  const applicationAccess = useApplicationAccess();
  const view = useViewSearch();
  const fleetBase = applicationAccess?.permits(["fleet-control"], false)
    ? services.find(({ key }) => key === "fleet-control")?.ui_url
    : undefined;
  const diagramsBase = applicationAccess?.permits(["next-ai-draw-io"], false)
    ? services.find(({ key }) => key === "next-ai-draw-io")?.ui_url ?? undefined
    : undefined;
  const { projectId } = useParams();
  const [params, setParams] = useSearchParams();
  const [scanFormOpened, setScanFormOpened] = useState(false);
  const scan = params.get("scan") || null;
  const revision = sessionRevision();
  const path = `/projects/${projectId}/reports/architecture`;
  const latest = new URLSearchParams(params);
  latest.delete("scan");
  const label = (name: string) => t(`reports.architecture.${name}`);
  const progress = useQuery({
    queryKey: ["architecture-scan", revision, projectId, scan],
    queryFn: ({ signal }) => api<ScanProgress>(`${path}/scans/${encodeURIComponent(scan!)}`, { signal }),
    enabled: Boolean(projectId && scan),
    refetchInterval: (query) => {
      const current = query.state.data?.state;
      return current && ["queued", "running", "publishing"].includes(current) ? 2500 : false;
    },
    retry: false,
    gcTime: 0,
  });
  const showSnapshot = !scan || (progress.isSuccess && progress.data.state === "published");
  const snapshot = useQuery({
    queryKey: ["architecture-snapshot", revision, projectId, scan],
    queryFn: ({ signal }) => {
      const query = scan ? `?${new URLSearchParams({ scan_id: scan })}` : "";
      return api<Snapshot | null>(path + query, { signal }).then((overview) => ({ overview }));
    },
    enabled: Boolean(projectId) && showSnapshot,
    retry: false,
    gcTime: 0,
  });

  if (!projectId) return null;
  return (
    <div className="space-y-5">
      <PageHeader title={label("title")}
        actions={
          <>
            {scan && (
              <TextLink asChild>
                <Link to={{ search: latest.toString() }}>{label("latest")}</Link>
              </TextLink>
            )}
          </>
        }
      />
      <Disclosure summary={label("configureScan")} onToggle={(event) => {
        if (event.currentTarget.open) setScanFormOpened(true);
      }}>
        {scanFormOpened && <ScanForm key={projectId} projectId={projectId} onAccepted={(id) => {
          setParams((current) => {
            const next = new URLSearchParams(current);
            next.set("scan", id);
            return next;
          });
        }} />}
      </Disclosure>
      {scan && (
        <QueryState
          data={progress.data} isLoading={progress.isLoading} error={progress.error}
          errorMessage={label("loadFailed")} onRetry={() => void progress.refetch()}
        >
          {(job) => (
            <Notice tone={job.state === "failed" ? "danger" : "info"} role="status" appearance="inline">
              {label(`progress.${job.state}`)}
              {job.publication_error && ` · ${job.publication_error}`}
            </Notice>
          )}
        </QueryState>
      )}
      {showSnapshot && <QueryState
        data={snapshot.error ? undefined : snapshot.data}
        isLoading={snapshot.isLoading} error={snapshot.error}
        errorMessage={label("loadFailed")} onRetry={() => void snapshot.refetch()}
      >
        {({ overview }) => overview ? (
          <section aria-label={label("snapshot")} className="space-y-3">
            <p className="text-sm text-text-secondary">
              {label("snapshot")} · {new Intl.DateTimeFormat(i18n.language, {
                dateStyle: "medium", timeStyle: "short",
              }).format(new Date(overview.receipt.published_at))}
            </p>
            {fleetBase && (
              <TextLink href={transportViewSelection(
                `${fleetBase.replace(/\/+$/, "")}/background?${new URLSearchParams({
                  configuration_id: projectId,
                  scan_id: overview.receipt.scan_id,
                  content_sha256: overview.receipt.content_sha256,
                })}`,
                view,
              )}>
                {label("explain")}
              </TextLink>
            )}
            <SnapshotExplorer key={overview.receipt.scan_id} projectId={projectId} overview={overview} diagramsBase={diagramsBase} />
          </section>
        ) : <EmptyState message={label("noSnapshot")} />}
      </QueryState>}
    </div>
  );
}
