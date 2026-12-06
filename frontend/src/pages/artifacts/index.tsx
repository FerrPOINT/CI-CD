import { useState } from "react";
import { useTranslation } from "react-i18next";
import { formatBytes } from "@pdlc/ui/lib";
import { useParams } from "react-router";
import { Copy, Download, Package } from "lucide-react";
import {
  ResourceListTitle,
  ResourceListDescription,
  AdaptivePageNavigation,
  PageHeader,
  CopyButton,
  toast,
  Select,
  Loader,
  Button,
  ResourceList,
  ResourceListRow,
  SearchInput,
  EmptyState,
  Notice,
} from "@pdlc/ui/ui";
import { downloadArtifact, saveDownloadedArtifact } from "@/api/client";
import { useArtifacts } from "@/api/hooks";
import type { Artifact } from "@/api/types";

import { QueryState } from "@/shared/ui/query-state";

type ArtifactStatus = "available" | "expired" | "purged";
type StatusFilter = "all" | ArtifactStatus;

export function ArtifactsPage() {
  const { t, i18n } = useTranslation();
  const { jobId } = useParams();
  const [search, setSearch] = useState("");
  const [status, setStatus] = useState<StatusFilter>("all");
  const [offset, setOffset] = useState(0);
  const [downloadingId, setDownloadingId] = useState<string | null>(null);
  const [actionError, setActionError] = useState<{
    id: string;
    message: string;
  } | null>(null);

  const { ref, minHeight, ...list } = useArtifacts(jobId, {
    search,
    anchor: offset,
    onOffsetChange: setOffset,
    status,
  });
  const visible = list.items;
  const hasFilters = Boolean(search.trim() || status !== "all");
  const refetch = list.retry;

  async function handleDownload(artifact: Artifact) {
    if (downloadingId) return;
    setActionError(null);
    setDownloadingId(artifact.id);
    try {
      saveDownloadedArtifact(await downloadArtifact(artifact.id));
    } catch {
      setActionError({
        id: artifact.id,
        message: t("artifacts.downloadFailed"),
      });
      void refetch();
    } finally {
      setDownloadingId(null);
    }
  }

  return (
    <div className="min-w-0 space-y-5">
      <PageHeader
        title={t("artifacts.title")}
        leading={
          <>
            <Package className="h-5 w-5 text-accent" aria-hidden />
          </>
        }
      />

      <section aria-label={t("artifacts.title")} className="space-y-3">
        <div className="flex flex-wrap gap-2">
          <div className="min-w-0 flex-1 sm:max-w-xl">
            <SearchInput
              aria-label={t("artifacts.search")}
              placeholder={t("artifacts.search")}
              value={search}
              maxLength={200}
              onChange={(event) => {
                setSearch(event.target.value);
                setOffset(0);
              }}
            />
          </div>
          <Select
            aria-label={t("artifacts.status")}
            className="w-auto"
            value={status}
            onValueChange={(nextValue) => {
              setStatus(nextValue as StatusFilter);
              setOffset(0);
            }}
            options={[
              { value: "all", label: String(t("artifacts.all")) },
              {
                value: "available",
                label: String(t("artifacts.available")),
              },
              { value: "expired", label: String(t("artifacts.expired")) },
              { value: "purged", label: String(t("artifacts.purged")) },
            ]}
          />
        </div>
        <div ref={ref} className="flex flex-col gap-3" style={{ height: minHeight }}>
          <div
            data-page-viewport
            className={list.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}
          >
            <QueryState
              data={list.first}
              isLoading={list.pending}
              error={list.error}
              errorMessage={t("artifacts.loadError")}
              isEmpty={(page) =>
                !hasFilters && page.items.length === 0 && list.offset === 0
              }
              empty={{ title: t("artifacts.empty") }}
              onRetry={list.retry}
            >
              {() => (
                <>
                  <p className="text-xs text-text-muted">
                    {t("artifacts.shown", {
                      count: visible.length,
                    })}
                  </p>
                  {visible.length === 0 ? (
                    <div role="status">
                      <EmptyState message={t("artifacts.noMatches")} />
                    </div>
                  ) : (
                    <ResourceList asChild>
                      <ul data-page-rows>
                        {visible.map((artifact) => {
                          const state = artifactState(artifact);
                          return (
                            <ResourceListRow asChild key={artifact.id}>
                              <li className="min-w-0">
                                <div className="flex min-w-0 items-start gap-2">
                                  <Package
                                    className="mt-1 h-4 w-4 shrink-0 text-accent"
                                    aria-hidden
                                  />
                                  <div className="min-w-0 flex-1">
                                    <ResourceListTitle
                                      asChild
                                      className="break-all"
                                    >
                                      <p>{artifact.name}</p>
                                    </ResourceListTitle>
                                    <ResourceListDescription
                                      asChild
                                      className="break-all"
                                    >
                                      <p>
                                        {formatBytes(artifact.size_bytes, {
                                          locale: i18n.language,
                                        })}{" "}
                                        / {artifact.content_type}
                                      </p>
                                    </ResourceListDescription>
                                    {state !== "available" && (
                                      <ResourceListDescription asChild>
                                        <p>{t("artifacts." + state)}</p>
                                      </ResourceListDescription>
                                    )}
                                  </div>
                                  {artifact.sha256 && (
                                    <CopyButton
                                      variant="ghost"
                                      aria-label={t("artifacts.copyDigestFor", {
                                        name: artifact.name,
                                      })}
                                      title={t("artifacts.copyDigestFor", {
                                        name: artifact.name,
                                      })}
                                      value={artifact.sha256}
                                      size="icon"
                                      onClick={() => setActionError(null)}
                                      onCopied={() =>
                                        toast.success(t("artifacts.copied"))
                                      }
                                      onCopyError={() =>
                                        setActionError({
                                          id: artifact.id,
                                          message: t("artifacts.copyFailed"),
                                        })
                                      }
                                    >
                                      <Copy className="h-4 w-4" aria-hidden />
                                    </CopyButton>
                                  )}
                                  {state === "available" && (
                                    <Button
                                      variant="ghost"
                                      type="button"
                                      aria-label={
                                        downloadingId === artifact.id
                                          ? t("artifacts.downloading", {
                                              name: artifact.name,
                                            })
                                          : t("artifacts.downloadFor", {
                                              name: artifact.name,
                                            })
                                      }
                                      title={t("artifacts.downloadFor", {
                                        name: artifact.name,
                                      })}
                                      aria-busy={downloadingId === artifact.id}
                                      disabled={downloadingId !== null}
                                      size="icon"
                                      className="shrink-0"
                                      onClick={() =>
                                        void handleDownload(artifact)
                                      }
                                    >
                                      {downloadingId === artifact.id ? (
                                        <Loader
                                          size="sm"
                                          className="h-4 w-4"
                                          aria-hidden
                                        />
                                      ) : (
                                        <Download
                                          className="h-4 w-4"
                                          aria-hidden
                                        />
                                      )}
                                    </Button>
                                  )}
                                </div>
                                <div className="ml-6 flex flex-wrap gap-x-4 gap-y-1 text-xs text-text-muted">
                                  <time
                                    dateTime={artifact.created_at}
                                    title={new Date(
                                      artifact.created_at,
                                    ).toLocaleString()}
                                  >
                                    {t("artifacts.created")}:{" "}
                                    {formatDate(artifact.created_at)}
                                  </time>
                                  <time
                                    dateTime={artifact.expires_at}
                                    title={new Date(
                                      artifact.expires_at,
                                    ).toLocaleString()}
                                  >
                                    {t("artifacts.expires")}:{" "}
                                    {formatDate(artifact.expires_at)}
                                  </time>
                                </div>
                                {artifact.sha256 && (
                                  <ResourceListDescription
                                    asChild
                                    className="ml-6 min-w-0"
                                  >
                                    <p>
                                      SHA-256:{" "}
                                      <code
                                        title={artifact.sha256}
                                        className="font-mono"
                                      >
                                        {artifact.sha256.slice(0, 12)}...
                                      </code>
                                    </p>
                                  </ResourceListDescription>
                                )}
                                {actionError?.id === artifact.id && (
                                  <Notice
                                    role="alert"
                                    className="ml-6 break-words"
                                    tone="danger"
                                    appearance="inline"
                                  >
                                    {actionError.message}
                                  </Notice>
                                )}
                              </li>
                            </ResourceListRow>
                          );
                        })}
                      </ul>
                    </ResourceList>
                  )}
                </>
              )}
            </QueryState>
          </div>
          {list.first && list.items.length > 0 && (
            <AdaptivePageNavigation
              hideSinglePage
              className="mt-auto pt-3"
              {...list.navigation}
              label={t("artifacts.pages")}
              previousLabel={t("artifacts.previous")}
              nextLabel={t("artifacts.next")}
            />
          )}
        </div>
      </section>
    </div>
  );
}

function formatDate(value: string): string {
  return new Date(value).toLocaleString(undefined, {
    dateStyle: "short",
    timeStyle: "short",
  });
}

function artifactState(artifact: Artifact): ArtifactStatus {
  if (artifact.purged_at) return "purged";
  return new Date(artifact.expires_at).getTime() <= Date.now()
    ? "expired"
    : "available";
}
