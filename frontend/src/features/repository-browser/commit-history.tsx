import {
  AdaptivePageNavigation,
  Button,
  NamespaceLink as Link,
  Notice,
  ResourceList,
  ResourceListDescription,
  ResourceListRow,
  ResourceListTitle,
  TextLink,
} from "@pdlc/ui/ui";
import { useTranslation } from "react-i18next";
import { listComparisonCommits, listRepositoryCommits } from "@/api/hooks";
import { useOffsetResults } from "@/shared/lib/offset-results";
import { QueryState } from "@/shared/ui/query-state";
import { formatDate } from "@/shared/lib/format";

export function CommitHistory({
  repo,
  revision,
  base,
  page,
  onPageChange,
  commitHref,
}: {
  repo: string;
  revision: string;
  base?: string;
  page: number;
  onPageChange: (page: number, replace?: boolean) => void;
  commitHref: (sha: string) => string;
}) {
  const { t, i18n } = useTranslation();
  const { ref, minHeight, ...results } = useOffsetResults({
    key: ["repository-commits", repo, revision, base],
    anchor: page,
    rowHeight: 64,
    load: async (limit, offset, signal) => {
      const result = base
        ? await listComparisonCommits(
            repo,
            base,
            revision,
            limit,
            offset,
            signal,
          )
        : await listRepositoryCommits(repo, revision, limit, offset, signal);
      return {
        total: result.total,
        items: result.items.map((row) => ({ ...row, id: row.sha })),
      };
    },
    onOffsetChange: onPageChange,
  });
  if (results.error && results.offset > 0) {
    return (
      <Notice
        role="alert"
        tone="warning"
        appearance="panel"
        actions={
          <>
            <Button
              type="button"
              size="sm"
              variant="outline"
              onClick={results.retry}
            >
              {t("common.retry")}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              onClick={() =>
                onPageChange(Math.max(0, results.offset - results.size))
              }
            >
              {t("repositoryBrowser.previousCommits")}
            </Button>
          </>
        }
      >
        {t("repositoryBrowser.commitsLoadError")}
      </Notice>
    );
  }
  return (
    <div ref={ref} className="flex flex-col" style={{ height: minHeight }}>
      <div data-page-viewport className="min-h-0 sm:flex-1 sm:overflow-auto">
        <QueryState
          data={results.pending ? undefined : results.items}
          isLoading={results.pending}
          error={results.error}
          errorMessage={t("repositoryBrowser.commitsLoadError")}
          onRetry={results.retry}
          isEmpty={(items) => items.length === 0}
          empty={{ title: t("repositoryBrowser.noCommits") }}
        >
          {(items) => (
            <ResourceList asChild variant="bordered">
              <ul data-page-rows aria-busy={results.navigation.pending}>
                {items.map((commit) => (
                  <ResourceListRow asChild key={commit.sha}>
                    <li className="flex min-w-0 flex-col gap-1 text-sm sm:flex-row sm:items-center sm:gap-4">
                      <ResourceListDescription asChild technical tone="accent">
                        <code>{commit.short_sha}</code>
                      </ResourceListDescription>
                      <ResourceListTitle
                        className="min-w-0 flex-1 break-words"
                        asChild
                      >
                        <TextLink asChild>
                          <Link to={commitHref(commit.sha)}>
                            {commit.message}
                          </Link>
                        </TextLink>
                      </ResourceListTitle>
                      <ResourceListDescription
                        asChild
                        className="min-w-0 break-words"
                      >
                        <span>{commit.author}</span>
                      </ResourceListDescription>
                      <time
                        dateTime={commit.date}
                        className="shrink-0 text-xs text-text-muted"
                      >
                        {formatDate(commit.date, i18n.language)}
                      </time>
                    </li>
                  </ResourceListRow>
                ))}
              </ul>
            </ResourceList>
          )}
        </QueryState>
      </div>
      {results.total > 0 && (
        <AdaptivePageNavigation
          className="mt-auto pt-3"
          {...results.navigation}
          compact
          label={t("repositoryBrowser.commitPages")}
          previousLabel={t("repositoryBrowser.previousCommits")}
          nextLabel={t("repositoryBrowser.nextCommits")}
        />
      )}
    </div>
  );
}
