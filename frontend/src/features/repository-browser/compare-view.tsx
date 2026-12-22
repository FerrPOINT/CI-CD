import { ContentSection } from "@pdlc/ui/ui";
import { useEffect, useState } from "react";
import {
  ActionGroup,
  AutocompleteInput,
  Button,
  Label,
  Notice,
} from "@pdlc/ui/ui";
import { useSearchParams } from "react-router";
import { useTranslation } from "react-i18next";
import { GitCompareArrows } from "lucide-react";
import { useRepositoryComparison, useRepositoryRefs } from "@/api/hooks";
import { RepositoryComparison } from "./repository-comparison";
import { CommitHistory } from "./commit-history";
import { QueryState } from "@/shared/ui/query-state";
import { parseOffset } from "@/shared/lib/offset-results";
import { useDebouncedValue } from "@pdlc/ui/lib";

export function CompareView({
  repo,
  fileHref,
  commitHref,
}: {
  repo: string;
  fileHref: (revision: string, path: string) => string;
  commitHref: (sha: string) => string;
}) {
  const { t } = useTranslation();
  const [searchParams, setSearchParams] = useSearchParams();
  const fromParam = searchParams.get("from")?.trim() ?? "";
  const toParam = searchParams.get("to")?.trim() ?? "";
  const [from, setFrom] = useState(fromParam);
  const [to, setTo] = useState(toParam);
  const deferredFrom = useDebouncedValue(
    from.trim().replace(/^refs\/(?:heads|tags)\//, ""),
  );
  const deferredTo = useDebouncedValue(
    to.trim().replace(/^refs\/(?:heads|tags)\//, ""),
  );
  const sameRef = Boolean(from.trim() && from.trim() === to.trim());
  const canCompare = Boolean(fromParam && toParam && fromParam !== toParam);
  const fromRefs = useRepositoryRefs(repo, { limit: 50, search: deferredFrom });
  const toRefs = useRepositoryRefs(repo, { limit: 50, search: deferredTo });
  const {
    data: comparison,
    isLoading,
    error,
    refetch,
  } = useRepositoryComparison(repo, fromParam, canCompare ? toParam : "");

  useEffect(() => {
    setFrom(fromParam);
    setTo(toParam);
  }, [fromParam, toParam]);

  function applyComparison(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const base = from.trim();
    const head = to.trim();
    if (!base || !head || base === head) return;
    setSearchParams(
      (current) => {
        const next = new URLSearchParams(current);
        next.set("from", base);
        next.set("to", head);
        next.delete("compareOffset");
        return next;
      },
      { replace: true },
    );
  }

  return (
    <div className="space-y-5">
      <ContentSection asChild dividers="both">
        <form
          aria-label={t("compare.title")}
          onSubmit={applyComparison}
          className="grid gap-3 sm:grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)_auto] sm:items-end"
        >
          <div className="min-w-0 space-y-1.5">
            <Label htmlFor="compare-from">{t("compare.baseRef")}</Label>
            <AutocompleteInput
              id="compare-from"
              required
              options={
                fromRefs.data?.items
                  .filter((ref) => ref.kind === "branch" || ref.kind === "tag")
                  .map((ref) => ({
                    value: `refs/${ref.kind === "branch" ? "heads" : "tags"}/${ref.name}`,
                    label: ref.name,
                  })) ?? []
              }
              className="font-mono"
              value={from}
              onValueChange={(nextValue) => setFrom(nextValue)}
            />
          </div>
          <GitCompareArrows
            className="mb-3 hidden h-4 w-4 text-text-muted sm:block"
            aria-hidden
          />
          <div className="min-w-0 space-y-1.5">
            <Label htmlFor="compare-to">{t("compare.headRef")}</Label>
            <AutocompleteInput
              id="compare-to"
              required
              options={
                toRefs.data?.items
                  .filter((ref) => ref.kind === "branch" || ref.kind === "tag")
                  .map((ref) => ({
                    value: `refs/${ref.kind === "branch" ? "heads" : "tags"}/${ref.name}`,
                    label: ref.name,
                  })) ?? []
              }
              className="font-mono"
              value={to}
              onValueChange={(nextValue) => setTo(nextValue)}
            />
          </div>
          <Button type="submit" disabled={sameRef}>
            {t("compare.compareAction")}
          </Button>
          {sameRef && (
            <Notice
              role="alert"
              className="sm:col-span-4"
              tone="danger"
              appearance="inline"
            >
              {t("compare.refsMustDiffer")}
            </Notice>
          )}
          {(fromRefs.isLoading || toRefs.isLoading) && (
            <Notice
              role="status"
              className="sm:col-span-4"
              tone="neutral"
              appearance="inline"
            >
              {t("compare.loadingRefs")}
            </Notice>
          )}
          {((fromRefs.data?.total ?? 0) > 50 ||
            (toRefs.data?.total ?? 0) > 50) && (
            <Notice
              role="status"
              className="sm:col-span-4"
              tone="warning"
              appearance="inline"
            >
              {t("compare.refSuggestionsLimited")}
            </Notice>
          )}
          {Boolean(fromRefs.error || toRefs.error) && (
            <Notice
              role="alert"
              className="sm:col-span-4"
              tone="warning"
              appearance="panel"
              actions={
                <Button
                  type="button"
                  size="sm"
                  variant="outline"

                  onClick={() => {
                    if (fromRefs.error) void fromRefs.refetch();
                    if (toRefs.error) void toRefs.refetch();
                  }}
                >
                  {t("common.retry")}
                </Button>
              }
            >
              <span>{t("compare.refsUnavailable")}</span>
            </Notice>
          )}
        </form>
      </ContentSection>

      {!canCompare ? (
        <Notice role="status" tone="neutral" appearance="inline">
          {fromParam && toParam
            ? t("compare.refsMustDiffer")
            : t("compare.chooseRefs")}
        </Notice>
      ) : (
        <QueryState
          data={comparison}
          isLoading={isLoading}
          error={error}
          onRetry={() => refetch()}
        >
          {(result) => (
            <>
              <div className="space-y-2">
                <ActionGroup
                  align="start"
                  role="group"
                  aria-label={t("compare.title")}
                >
                  <Button
                    size="sm"
                    aria-pressed={searchParams.get("compareView") !== "files"}
                    variant={
                      searchParams.get("compareView") !== "files"
                        ? "default"
                        : "outline"
                    }
                    onClick={() =>
                      setSearchParams((current) => {
                        const next = new URLSearchParams(current);
                        next.delete("compareView");
                        return next;
                      })
                    }
                  >
                    {t("repositoryBrowser.commits")}
                  </Button>
                  <Button
                    size="sm"
                    aria-pressed={searchParams.get("compareView") === "files"}
                    variant={
                      searchParams.get("compareView") === "files"
                        ? "default"
                        : "outline"
                    }
                    onClick={() =>
                      setSearchParams((current) => {
                        const next = new URLSearchParams(current);
                        next.set("compareView", "files");
                        return next;
                      })
                    }
                  >
                    {t("compare.filesChanged")} ({result.total})
                  </Button>
                </ActionGroup>
                {searchParams.get("compareView") === "files" ? (
                  <RepositoryComparison
                    repository={repo}
                    comparison={result}
                    fileHref={fileHref}
                  />
                ) : (
                  <>
                    <p className="break-all text-sm text-text-muted">
                      {t("compare.mergeBase")}: {result.merge_base} · SHA:{" "}
                      {result.head}
                    </p>
                    <CommitHistory
                      repo={repo}
                      revision={result.head}
                      base={result.merge_base}
                      commitHref={commitHref}
                      page={parseOffset(searchParams.get("compareOffset"))}
                      onPageChange={(offset, replace) =>
                        setSearchParams(
                          (current) => {
                            const next = new URLSearchParams(current);
                            if (offset)
                              next.set("compareOffset", String(offset));
                            else next.delete("compareOffset");
                            return next;
                          },
                          { replace },
                        )
                      }
                    />
                  </>
                )}
              </div>
            </>
          )}
        </QueryState>
      )}
    </div>
  );
}
