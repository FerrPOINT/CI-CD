import { useState, type ComponentProps } from "react";
import { FileDiff } from "lucide-react";
import { useTranslation } from "react-i18next";
import {
  AdaptivePageNavigation,
  Badge,
  Button,
  ContentSection,
  DiffBlock,
  EmptyState,
  InlineCode,
  LoadingState,
  NamespaceLink as Link,
  Notice,
  ResourceList,
  ResourceListDescription,
  ResourceListRow,
  SectionHeader,
  TextLink,
} from "@pdlc/ui/ui";
import { readComparisonFiles } from "@/api/hooks";
import type { Comparison } from "@/api/types";
import { useOffsetResults } from "@/shared/lib/offset-results";

const statusTone: Record<string, ComponentProps<typeof Badge>["tone"]> = {
  added: "success",
  modified: "warning",
  deleted: "danger",
};

export function RepositoryComparison({
  repository,
  comparison,
  fileHref,
  baseLabel,
}: {
  repository: string;
  comparison: Comparison;
  fileHref: (revision: string, path: string) => string;
  baseLabel?: string;
}) {
  const { t } = useTranslation();
  if (!comparison.total) return <EmptyState message={t("compare.noChanges")} />;

  return (
    <section className="space-y-4" aria-label={t("compare.filesChanged")}>
      <ContentSection asChild dividers="both" density="compact">
        <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-sm">
          <span className="text-text-muted">{baseLabel ?? t("compare.mergeBase")}:</span>
          <InlineCode className="break-all">{comparison.merge_base}</InlineCode>
          {comparison.has_text && (
            <>
              <span className="font-mono text-success">+{comparison.additions}</span>
              <span className="font-mono text-destructive">−{comparison.deletions}</span>
            </>
          )}
        </div>
      </ContentSection>
      <ComparisonFiles
        key={JSON.stringify([repository, comparison.merge_base, comparison.head])}
        repository={repository}
        comparison={comparison}
        fileHref={fileHref}
      />
      {comparison.patch.trim() && (
        <div className="min-w-0 space-y-3">
          <SectionHeader title={t("compare.patch")} />
          <DiffBlock
            patch={comparison.patch}
            aria-label={t("compare.patch")}
            notice={comparison.patch_truncated ? t("compare.patchTruncated") : undefined}
          />
        </div>
      )}
    </section>
  );
}

function ComparisonFiles({ repository, comparison, fileHref }: { repository: string; comparison: Comparison; fileHref: (revision: string, path: string) => string }) {
  const { t } = useTranslation();
  const [offset, setOffset] = useState(0);
  const { ref, minHeight, ...files } = useOffsetResults({
    key: ["comparison-files", repository, comparison.merge_base, comparison.head],
    anchor: offset,
    rowHeight: 48,
    rowLimit: 200,
    onOffsetChange: setOffset,
    load: (limit, start, signal) => readComparisonFiles(repository, comparison, limit, start, signal),
  });

  return (
    <div className="space-y-3">
      <SectionHeader title={`${t("compare.filesChanged")} (${comparison.total})`} />
      <div
        ref={ref}
        className="flex flex-col gap-3 sm:max-h-[min(60dvh,40rem)]"
        style={{ height: files.total > files.size ? minHeight : undefined }}
      >
        <div data-page-viewport className={files.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}>
          {files.pending && <LoadingState message={t("common.loading")} />}
          {files.unavailable ? (
            <Notice role="alert" tone="danger" appearance="inline" actions={
              <Button type="button" variant="outline" onClick={files.retry}>{t("common.retry")}</Button>
            }>
              {t("compare.filesError")}
            </Notice>
          ) : (
            <ResourceList asChild>
              <ul data-page-rows>
                {files.items.map((file) => (
                  <ResourceListRow asChild key={file.id}>
                    <li className="flex min-w-0 flex-col gap-1 sm:flex-row sm:items-center sm:gap-3">
                      <div className="flex min-w-0 flex-1 items-start gap-2">
                        <FileDiff className="mt-0.5 h-4 w-4 shrink-0 text-text-muted" aria-hidden />
                        <TextLink asChild>
                          <Link className="min-w-0 break-all font-mono text-xs" to={fileHref(file.status === "deleted" ? comparison.merge_base : comparison.head, file.path)}>{file.path}</Link>
                        </TextLink>
                      </div>
                      <div className="flex shrink-0 items-center gap-3 pl-6 text-xs sm:pl-0">
                        <Badge tone={statusTone[file.status]}>{t(`compare.status_${file.status}`)}</Badge>
                        <ResourceListDescription asChild technical={!file.binary}>
                          <span>{file.binary ? t("compare.binaryFile") : `+${file.additions} −${file.deletions}`}</span>
                        </ResourceListDescription>
                      </div>
                    </li>
                  </ResourceListRow>
                ))}
              </ul>
            </ResourceList>
          )}
        </div>
        {files.first && (
          <AdaptivePageNavigation
            {...files.navigation}
            className="shrink-0"
            compact
            label={t("compare.filePages")}
          />
        )}
      </div>
    </div>
  );
}
