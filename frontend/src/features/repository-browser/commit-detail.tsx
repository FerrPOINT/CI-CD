import {
  Button,
  CopyButton,
  InlineCode,
  NamespaceLink as Link,
  Notice,
  Prose,
  SectionHeader,
  TextLink,
} from "@pdlc/ui/ui";
import { useTranslation } from "react-i18next";
import { useRepositoryCommit } from "@/api/hooks";
import { QueryState } from "@/shared/ui/query-state";
import { formatDate } from "@/shared/lib/format";
import { RepositoryComparison } from "./repository-comparison";

export function CommitDetail({
  repo,
  sha,
  commitHref,
  fileHref,
  codeHref,
  historyHref,
}: {
  repo: string;
  sha: string;
  commitHref: (sha: string) => string;
  fileHref: (sha: string, path: string) => string;
  codeHref: (sha: string) => string;
  historyHref: string;
}) {
  const { t, i18n } = useTranslation();
  const query = useRepositoryCommit(repo, sha);
  return (
    <section className="space-y-4">
      <TextLink asChild>
        <Link to={historyHref}>
          {t("repositoryBrowser.backToHistory", "К истории коммитов")}
        </Link>
      </TextLink>
      <QueryState
        data={query.data}
        isLoading={query.isLoading}
        error={query.error}
        errorMessage={t(
          "repositoryBrowser.commitLoadError",
          "Не удалось прочитать коммит",
        )}
        onRetry={() => query.refetch()}
      >
        {({ metadata, diff }) => (
          <>
            <SectionHeader
              title={metadata.commit.message}
              actions={
                <Button asChild size="sm" variant="outline">
                  <Link to={codeHref(metadata.commit.sha)}>
                    {t("repositoryBrowser.browseCommit", "Код на этом коммите")}
                  </Link>
                </Button>
              }
            />
            {metadata.body && (
              <Prose>
                <p className="whitespace-pre-wrap break-words">
                  {metadata.body}
                </p>
              </Prose>
            )}
            {metadata.body_truncated && (
              <Notice tone="warning">
                {t(
                  "repositoryBrowser.commitMessageTruncated",
                  "Сообщение коммита показано частично.",
                )}
              </Notice>
            )}
            <p className="text-sm text-text-muted">
              {metadata.commit.author} ·{" "}
              {formatDate(metadata.commit.date, i18n.language)}
            </p>
            <div className="flex min-w-0 flex-wrap items-center gap-2 text-sm">
              <InlineCode className="break-all">
                {metadata.commit.sha}
              </InlineCode>
              <CopyButton value={metadata.commit.sha} />
            </div>
            {metadata.parents.length > 0 && (
              <div className="flex flex-wrap gap-2 text-sm">
                <span className="text-text-muted">
                  {t("repositoryBrowser.parents", "Родители")}
                </span>
                {metadata.parents.map((parent) => (
                  <TextLink asChild key={parent}>
                    <Link className="font-mono" to={commitHref(parent)}>
                      {parent.slice(0, 7)}
                    </Link>
                  </TextLink>
                ))}
              </div>
            )}
            <RepositoryComparison
              repository={repo}
              comparison={diff}
              fileHref={fileHref}
              baseLabel={
                metadata.parents.length
                  ? t("repositoryBrowser.firstParent", "Первый родитель")
                  : t("repositoryBrowser.rootCommitBase", "Пустое дерево")
              }
            />
          </>
        )}
      </QueryState>
    </section>
  );
}
