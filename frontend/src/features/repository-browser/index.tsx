import {
  ActionGroup,
  Prose,
  ResourceStateView,
  AutocompleteInput,
  Breadcrumbs,
  BreadcrumbItem,
  ResourceListButton,
  ResourceListTitle,
  ResourceListDescription,
  CardContent,
  CardHeader,
  Card,
  PageHeader,
  CodeBlock,
  AdaptivePageNavigation,
  Button,
  NamespaceLink as Link,
  ResourceList,
  ResourceListRow,
  Label,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  SearchInput,
  Notice,
  TextLink,
} from "@pdlc/ui/ui";
import { useEffect, useState } from "react";

import { useParams, useSearchParams } from "react-router";
import { useTranslation } from "react-i18next";
import {
  ArrowLeft,
  Check,
  ChevronRight,
  FileText,
  Folder,
  GitBranch,
  GitCompareArrows,
  GitPullRequest,
  Search,
  Tag,
  X,
} from "lucide-react";

import {
  listRepositoryCommits,
  useRepositoryRefs,
  listRepositoryRefs,
  listRepositoryTree,
  useRepositoryBlob,
  listRepositoryTags,
} from "@/api/hooks";

import { useOffsetResults } from "@/shared/lib/offset-results";
import { QueryState } from "@/shared/ui/query-state";
import { formatBytes, useDebouncedValue } from "@pdlc/ui/lib";
import type { RepositoryRef } from "@/api/types";
import { formatDate } from "@/shared/lib/format";
import { ReleasesList } from "./releases-panel";

const browserTabs = [
  "code",
  "commits",
  "branches",
  "tags",
  "releases",
] as const;
const refSuggestionLimit = 50;

function parentPath(path: string): string {
  return path.slice(0, path.lastIndexOf("/"));
}

function parseOffset(value: string | null) {
  const offset = Number(value);
  return Number.isSafeInteger(offset) && offset >= 0 && offset <= 0xffffffff
    ? offset
    : 0;
}

function keyedPage<T>(
  page: { items: T[]; total: number },
  keyOf: (row: T) => string,
) {
  return {
    items: page.items.map((row) => ({ ...row, id: keyOf(row) })),
    total: page.total,
  };
}

export function RepositoryBrowserPage({
  repositoryName,
  embedded = false,
}: { repositoryName?: string; embedded?: boolean } = {}) {
  const { t, i18n } = useTranslation();
  const { repo: routeRepository } = useParams<{ repo: string }>();
  const repo = repositoryName ?? routeRepository;
  const [searchParams, setSearchParams] = useSearchParams();
  const tabParam = searchParams.get(embedded ? "git_tab" : "tab");
  const tab = browserTabs.find((value) => value === tabParam) ?? "code";
  const gitRef = searchParams.get("ref") || "HEAD";
  const commitPage = parseOffset(searchParams.get("commitOffset"));
  const filePath = searchParams.get("file") || null;
  const fileLine = parseOffset(searchParams.get("line"));
  const dirPath =
    searchParams.get("dir") ?? (filePath ? parentPath(filePath) : "");
  const refPage = parseOffset(searchParams.get("refOffset"));
  const refSearch = searchParams.get("refSearch")?.trim() ?? "";
  const treePage = parseOffset(searchParams.get("treeOffset"));
  const treeSearch = searchParams.get("treeSearch")?.trim() ?? "";

  if (!repo)
    return (
      <ResourceStateView
        scope="local"
        state={{
          kind: "not-found",
          title: t("repositories.notFound"),
          headingLevel: embedded ? 2 : 1,
        }}
      />
    );

  function updateParams(
    changes: Record<string, string | null>,
    options?: { replace?: boolean },
  ) {
    const next = new URLSearchParams(searchParams);
    if ("file" in changes || "ref" in changes) next.delete("line");
    for (const [key, value] of Object.entries(changes)) {
      const target = embedded && key === "tab" ? "git_tab" : key;
      if (value) next.set(target, value);
      else next.delete(target);
    }
    setSearchParams(next, options);
  }

  return (
    <div className="space-y-6">
      {!embedded && (
        <>
          <div className="flex items-center gap-2 text-sm text-text-muted">
            <TextLink asChild>
              <Link
                to="/repositories"
                className="inline-flex min-h-10 items-center"
              >
                {t("navigation.repositories")}
              </Link>
            </TextLink>
            <ChevronRight className="h-3 w-3" />
            <span className="min-w-0 break-all">{repo}</span>
          </div>
          <PageHeader
            title={repo}
            leading={
              <>
                <GitBranch className="h-6 w-6 text-accent" />
              </>
            }
            actions={
              <>
                <ActionGroup align="start">
                  <Button asChild variant="outline" size="sm">
                    <Link
                      to={`/repositories/${encodeURIComponent(repo)}/compare`}
                    >
                      <GitCompareArrows className="h-4 w-4" />{" "}
                      {t("repositoryBrowser.compareChanges")}
                    </Link>
                  </Button>
                  <Button asChild size="sm">
                    <Link
                      to={`/repositories/${encodeURIComponent(repo)}/pulls`}
                    >
                      <GitPullRequest className="h-4 w-4" />{" "}
                      {t("repositoryBrowser.createPullRequest")}
                    </Link>
                  </Button>
                </ActionGroup>
              </>
            }
          />
        </>
      )}

      <Tabs
        value={tab}
        onValueChange={(value) =>
          updateParams({
            tab: value === "code" ? null : value,
            refOffset: null,
            refSearch: null,
          })
        }
      >
        <TabsList className="grid h-auto w-full grid-cols-3 gap-1 sm:inline-flex sm:w-auto">
          <TabsTrigger value="code" className="min-w-0">
            {t("repositoryBrowser.code", "Код")}
          </TabsTrigger>
          <TabsTrigger value="commits" className="min-w-0">
            {t("repositoryBrowser.commits")}
          </TabsTrigger>
          <TabsTrigger value="branches" className="min-w-0">
            {t("repositoryBrowser.branches")}
          </TabsTrigger>
          <TabsTrigger value="tags" className="min-w-0">
            {t("repositoryBrowser.tags", "Теги")}
          </TabsTrigger>
          <TabsTrigger value="releases" className="min-w-0">
            {t("repositoryBrowser.releases", "Релизы")}
          </TabsTrigger>
        </TabsList>

        <TabsContent value="code" className="mt-4">
          <CodeBrowser
            repo={repo}
            gitRef={gitRef}
            dirPath={dirPath}
            filePath={filePath}
            fileLine={fileLine}
            treePage={treePage}
            treeSearch={treeSearch}
            onNavigate={updateParams}
          />
        </TabsContent>
        <TabsContent value="commits" className="mt-4">
          <CommitsList
            repo={repo}
            gitRef={gitRef}
            locale={i18n.language}
            page={commitPage}
            onPageChange={(page, replace) =>
              updateParams(
                { commitOffset: page === 0 ? null : String(page) },
                { replace },
              )
            }
          />
        </TabsContent>
        <TabsContent value="branches" className="mt-4">
          <BranchesList
            repo={repo}
            page={refPage}
            search={refSearch}
            onNavigate={updateParams}
            onSelect={(ref) =>
              updateParams({
                tab: null,
                ref: `refs/heads/${ref.name}`,
                dir: null,
                file: null,
                refOffset: null,
                refSearch: null,
                treeOffset: null,
                treeSearch: null,
              })
            }
          />
        </TabsContent>
        <TabsContent value="tags" className="mt-4">
          <TagsList
            repo={repo}
            page={refPage}
            search={refSearch}
            onNavigate={updateParams}
            onSelect={(tag) =>
              updateParams({
                tab: null,
                ref: `refs/tags/${tag.name}`,
                dir: null,
                file: null,
                refOffset: null,
                refSearch: null,
                treeOffset: null,
                treeSearch: null,
              })
            }
          />
        </TabsContent>
        <TabsContent value="releases" className="mt-4">
          <ReleasesList key={repo} repo={repo} suggestionLimit={refSuggestionLimit} />
        </TabsContent>
      </Tabs>
    </div>
  );
}

function CommitsList({
  repo,
  gitRef,
  locale,
  page,
  onPageChange,
}: {
  repo: string;
  gitRef: string;
  locale: string;
  page: number;
  onPageChange: (page: number, replace?: boolean) => void;
}) {
  const { t } = useTranslation();
  const { ref, minHeight, ...results } = useOffsetResults({
    key: ["repository-commits", repo, gitRef],
    anchor: page,
    rowHeight: 64,
    load: async (limit, offset, signal) =>
      keyedPage(
        await listRepositoryCommits(repo, gitRef, limit, offset, signal),
        (row) => row.sha,
      ),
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

              onClick={() => results.retry()}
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
        <span>{t("repositoryBrowser.commitsLoadError")}</span>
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
            <section
              className="flex grow flex-col gap-3"
              aria-busy={results.navigation.pending}
            >
              <ResourceList asChild variant="bordered">
                <ul data-page-rows>
                  {items.map((commit) => (
                    <ResourceListRow asChild key={commit.sha}>
                      <li className="flex min-w-0 flex-col gap-1 text-sm sm:flex-row sm:items-center sm:gap-4">
                        <ResourceListDescription asChild technical tone="accent">
                          <code className="shrink-0">{commit.short_sha}</code>
                        </ResourceListDescription>
                        <ResourceListTitle
                          asChild
                          className="min-w-0 flex-1 break-words"
                        >
                          <span>{commit.message}</span>
                        </ResourceListTitle>
                        <ResourceListDescription
                          asChild
                          className="min-w-0 break-words"
                        >
                          <span>{commit.author}</span>
                        </ResourceListDescription>
                        <time
                          className="shrink-0 text-xs text-text-muted"
                          dateTime={commit.date}
                        >
                          {formatDate(commit.date, locale)}
                        </time>
                      </li>
                    </ResourceListRow>
                  ))}
                </ul>
              </ResourceList>
            </section>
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

type NavigateParams = (changes: Record<string, string | null>, options?: { replace?: boolean }) => void;

function RefListSearch({
  search,
  onSearch,
}: {
  search: string;
  onSearch: (search: string) => void;
}) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState(search);

  useEffect(() => setDraft(search), [search]);

  return (
    <form
      className="flex min-w-0 items-center gap-2"
      role="search"
      onSubmit={(event) => {
        event.preventDefault();
        onSearch(draft.trim());
      }}
    >
      <div className="min-w-0 flex-1 sm:max-w-sm">
        <SearchInput
          aria-label={t("repositoryBrowser.searchRefs")}
          placeholder={t("repositoryBrowser.searchRefs")}
          value={draft}
          onChange={(event) => setDraft(event.target.value)}
        />
      </div>
      <Button
        type="submit"
        variant="outline"
        size="icon"

        aria-label={t("repositoryBrowser.applyRefSearch")}
        title={t("repositoryBrowser.applyRefSearch")}
      >
        <Search className="h-4 w-4" aria-hidden />
      </Button>
      {(draft || search) && (
        <Button
          type="button"
          variant="ghost"
          size="icon"

          aria-label={t("repositoryBrowser.clearRefSearch")}
          title={t("repositoryBrowser.clearRefSearch")}
          onClick={() => {
            setDraft("");
            onSearch("");
          }}
        >
          <X className="h-4 w-4" aria-hidden />
        </Button>
      )}
    </form>
  );
}

function BranchesList({
  repo,
  page,
  search,
  onNavigate,
  onSelect,
}: {
  repo: string;
  page: number;
  search: string;
  onNavigate: NavigateParams;
  onSelect: (ref: RepositoryRef) => void;
}) {
  const { t } = useTranslation();
  const { ref, minHeight, ...results } = useOffsetResults({
    key: ["repository-refs", repo, "branch", search],
    anchor: page,
    rowHeight: 52,
    load: async (limit, offset, signal) =>
      keyedPage(
        await listRepositoryRefs(
          repo,
          { kind: "branch", limit, offset, search },
          signal,
        ),
        (row) => row.name,
      ),
    onOffsetChange: (offset, replace) =>
      onNavigate({ refOffset: offset ? String(offset) : null }, { replace }),
  });

  return (
    <div className="space-y-2">
      <RefListSearch
        search={search}
        onSearch={(value) =>
          onNavigate({ refSearch: value || null, refOffset: null })
        }
      />
      <div ref={ref} className="flex flex-col" style={{ height: minHeight }}>
        <div data-page-viewport className="min-h-0 sm:flex-1 sm:overflow-auto">
          <QueryState
            data={results.pending ? undefined : results.items}
            isLoading={results.pending}
            error={results.error}
            errorMessage={t("repositoryBrowser.branchesLoadError")}
            onRetry={results.retry}
            isEmpty={(items) => items.length === 0}
            empty={{
              title: search
                ? t("repositoryBrowser.noBranchMatches")
                : t("repositoryBrowser.noBranches"),
            }}
          >
            {(items) => (
              <ResourceList asChild variant="bordered">
                <ul data-page-rows>
                  {items.map((ref) => (
                    <ResourceListRow asChild key={ref.name}>
                      <li className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1 text-sm">
                        <Button
                          variant="ghost"
                          type="button"
                          className="min-w-0 flex-1 text-left"
                          onClick={() => onSelect(ref)}
                        >
                          <GitBranch
                            className="h-4 w-4 shrink-0 text-accent"
                            aria-hidden
                          />
                          <span className="break-all">{ref.name}</span>
                        </Button>
                        <ResourceListDescription asChild technical>
                          <code>{ref.sha.slice(0, 7)}</code>
                        </ResourceListDescription>
                        {ref.target && (
                          <ResourceListDescription
                            asChild
                            className="w-full break-words sm:w-auto sm:max-w-[40%] sm:truncate"
                          >
                            <span>{ref.target}</span>
                          </ResourceListDescription>
                        )}
                      </li>
                    </ResourceListRow>
                  ))}
                </ul>
              </ResourceList>
            )}
          </QueryState>
        </div>
        <AdaptivePageNavigation
          className="mt-auto pt-3"
          {...results.navigation}
          compact
          label={t("repositoryBrowser.refPagination")}
          previousLabel={t("repositoryBrowser.previousRefPage")}
          nextLabel={t("repositoryBrowser.nextRefPage")}
        />
      </div>
    </div>
  );
}

function CodeBrowser({
  repo,
  gitRef,
  dirPath,
  filePath,
  fileLine,
  treePage,
  treeSearch,
  onNavigate,
}: {
  repo: string;
  gitRef: string;
  dirPath: string;
  filePath: string | null;
  fileLine: number;
  treePage: number;
  treeSearch: string;
  onNavigate: NavigateParams;
}) {
  const { t } = useTranslation();
  const [draftRef, setDraftRef] = useState(gitRef === "HEAD" ? "" : gitRef);
  const deferredRef = useDebouncedValue(
    draftRef.trim().replace(/^refs\/(?:heads|tags)\//, ""),
  );
  const refsQuery = useRepositoryRefs(repo, {
    limit: refSuggestionLimit,
    search: deferredRef,
  });
  const refs =
    refsQuery.data?.items.filter((ref) => ref.kind === "branch" || ref.kind === "tag") ?? [];
  const refOptions = refs.map((ref) => ({
    value: `refs/${ref.kind === "branch" ? "heads" : "tags"}/${ref.name}`,
    label: `${ref.kind === "branch" ? t("repositoryBrowser.branches") : t("repositoryBrowser.tags")} / ${ref.name}`,
  }));

  useEffect(() => setDraftRef(gitRef === "HEAD" ? "" : gitRef), [gitRef]);

  function applyRef(event: React.FormEvent) {
    event.preventDefault();
    const value = draftRef.trim();
    onNavigate({
      ref: value && value !== "HEAD" ? value : null,
      dir: null,
      file: null,
      treeOffset: null,
      treeSearch: null,
    });
  }

  return (
    <div className="space-y-3">
      <form
        className="flex min-w-0 flex-wrap items-end gap-2"
        role="search"
        aria-label={t("repositoryBrowser.refPicker")}
        onSubmit={applyRef}
      >
        <div className="min-w-0 flex-1 space-y-1.5 sm:max-w-md">
          <Label htmlFor="repository-ref">
            {t("repositoryBrowser.gitRef")}
          </Label>
          <AutocompleteInput
            id="repository-ref"
            type="search"
            options={[
              { value: "HEAD", label: t("repositoryBrowser.defaultRef") },
              ...(refOptions.map((option) => ({
                value: option.value,
                label: option.label,
              })) ?? []),
            ]}
            className="font-mono"
            placeholder={t("repositoryBrowser.defaultRef")}
            value={draftRef}
            onValueChange={(nextValue) => setDraftRef(nextValue)}
          />
        </div>
        <Button
          type="submit"
          variant="outline"
          size="icon"

          aria-label={t("repositoryBrowser.applyRef")}
          title={t("repositoryBrowser.applyRef")}
        >
          <Check className="h-4 w-4" aria-hidden />
        </Button>
      </form>
      {refsQuery.isLoading && (
        <Notice role="status" tone="neutral" appearance="inline">
          {t("repositoryBrowser.loadingRefs")}
        </Notice>
      )}
      {(refsQuery.data?.total ?? 0) > refSuggestionLimit && (
        <Notice role="status" tone="warning" appearance="inline">
          {t("repositoryBrowser.refSuggestionsLimited")}
        </Notice>
      )}
      {Boolean(refsQuery.error) && (
        <Notice
          role="alert"

          tone="warning"
          appearance="panel"
          actions={
            <Button
              type="button"
              size="sm"
              variant="outline"

              onClick={() => void refsQuery.refetch()}
            >
              {t("common.retry")}
            </Button>
          }
        >
          <span>{t("repositoryBrowser.refsUnavailable")}</span>
        </Notice>
      )}
      {filePath ? (
        <FilePreview
          repo={repo}
          gitRef={gitRef}
          filePath={filePath}
          line={fileLine}
          onBack={() => onNavigate({ file: null, dir: parentPath(filePath) })}
        />
      ) : (
        <TreeView
          repo={repo}
          gitRef={gitRef}
          dirPath={dirPath}
          page={treePage}
          search={treeSearch}
          onNavigate={onNavigate}
        />
      )}
    </div>
  );
}

function FilePreview({
  repo,
  gitRef,
  filePath,
  line,
  onBack,
}: {
  repo: string;
  gitRef: string;
  filePath: string;
  line: number;
  onBack: () => void;
}) {
  const { t, i18n } = useTranslation();
  const query = useRepositoryBlob(repo, gitRef, filePath);
  return (
    <Card>
      <CardHeader className="min-w-0 flex-row flex-wrap items-center gap-2 text-sm">
        <Button
          type="button"
          variant="ghost"
          size="icon"
          aria-label={t("repositoryBrowser.backToTree")}
          title={t("repositoryBrowser.backToTree")}
          onClick={onBack}
        >
          <ArrowLeft className="h-4 w-4" aria-hidden />
        </Button>
        <FileText className="h-4 w-4 shrink-0 text-accent" aria-hidden />
        <ResourceListTitle asChild className="min-w-0 flex-1 break-all">
          <span>{filePath}</span>
        </ResourceListTitle>
        {query.data && (
          <ResourceListDescription asChild>
            <span>
              {formatBytes(query.data.size, { locale: i18n.language })} ·{" "}
              {query.data.sha.slice(0, 7)}
            </span>
          </ResourceListDescription>
        )}
      </CardHeader>
      <CardContent>
        <QueryState
          data={query.data}
          isLoading={query.isLoading}
          error={query.error}
          errorMessage={t("repositoryBrowser.fileLoadError")}
          onRetry={() => void query.refetch()}
        >
          {(blob) =>
            blob.binary ? (
              <Prose asChild>
                <p>{t("repositoryBrowser.binaryFile")}</p>
              </Prose>
            ) : blob.content.length === 0 ? (
              <Prose asChild>
                <p>{t("repositoryBrowser.emptyFile")}</p>
              </Prose>
            ) : (
              <div>
                {blob.truncated && (
                  <Notice
                    role="status"
                    className="mb-3"
                    tone="warning"
                    appearance="inline"
                  >
                    {t("repositoryBrowser.truncatedFile")}
                  </Notice>
                )}
                <CodeBlock
                  tabIndex={0}
                  aria-label={t("repositoryBrowser.filePreview", {
                    path: filePath,
                  })}
                  className="max-h-[70vh]"
                  wrap={false}
                >
                  <code>{line > 0 ? <HighlightedLine content={blob.content} line={line} /> : blob.content}</code>
                </CodeBlock>
              </div>
            )
          }
        </QueryState>
      </CardContent>
    </Card>
  );
}

function HighlightedLine({ content, line }: { content: string; line: number }) {
  const lines = content.split("\n");
  if (line > lines.length) return content;
  return (
    <>
      {line > 1 && lines.slice(0, line - 1).join("\n") + "\n"}
      <mark
        className="bg-warning/15 text-text-primary"
        ref={(element) => element?.scrollIntoView?.({ block: "center" })}
      >
        {lines[line - 1]}
      </mark>
      {line < lines.length && "\n" + lines.slice(line).join("\n")}
    </>
  );
}

function TreeView({
  repo,
  gitRef,
  dirPath,
  page,
  search,
  onNavigate,
}: {
  repo: string;
  gitRef: string;
  dirPath: string;
  page: number;
  search: string;
  onNavigate: NavigateParams;
}) {
  const { t } = useTranslation();
  const [draftSearch, setDraftSearch] = useState(search);
  const { ref, minHeight, ...results } = useOffsetResults({
    key: ["repository-tree", repo, gitRef, dirPath, search],
    anchor: page,
    rowHeight: 52,
    load: async (limit, offset, signal) =>
      keyedPage(
        await listRepositoryTree(
          repo,
          gitRef,
          dirPath,
          { limit, offset, search },
          signal,
        ),
        (row) => row.path,
      ),
    onOffsetChange: (offset, replace) =>
      onNavigate({ treeOffset: offset ? String(offset) : null }, { replace }),
  });
  const crumbs = dirPath ? dirPath.split("/") : [];

  useEffect(() => setDraftSearch(search), [search]);

  function submitSearch(event: React.FormEvent) {
    event.preventDefault();
    const value = draftSearch.trim();
    onNavigate({ treeSearch: value || null, treeOffset: null });
  }

  function clearSearch() {
    setDraftSearch("");
    onNavigate({ treeSearch: null, treeOffset: null });
  }

  return (
    <Card>
      <CardHeader>
        <Breadcrumbs aria-label={t("repositoryBrowser.code")}>
          <BreadcrumbItem
            current={crumbs.length === 0}
            onClick={() =>
              onNavigate({
                dir: null,
                file: null,
                treeOffset: null,
                treeSearch: null,
              })
            }
          >
            <Folder aria-hidden />
            {t("repositoryBrowser.rootDirectory")}
          </BreadcrumbItem>
          {crumbs.map((part, index) => (
            <BreadcrumbItem
              key={`${index}-${part}`}
              current={index === crumbs.length - 1}
              onClick={() =>
                onNavigate({
                  dir: crumbs.slice(0, index + 1).join("/"),
                  file: null,
                  treeOffset: null,
                  treeSearch: null,
                })
              }
            >
              {part}
            </BreadcrumbItem>
          ))}
        </Breadcrumbs>
      </CardHeader>
      <CardContent className="space-y-2">
        <form
          className="flex min-w-0 items-center gap-2"
          role="search"
          onSubmit={submitSearch}
        >
          <div className="min-w-0 flex-1 sm:max-w-sm">
            <SearchInput
              aria-label={t("repositoryBrowser.searchTree")}
              placeholder={t("repositoryBrowser.searchTree")}
              value={draftSearch}
              onChange={(event) => setDraftSearch(event.target.value)}
            />
          </div>
          <Button
            type="submit"
            variant="outline"
            size="icon"

            aria-label={t("repositoryBrowser.applyTreeSearch")}
            title={t("repositoryBrowser.applyTreeSearch")}
          >
            <Search className="h-4 w-4" aria-hidden />
          </Button>
          {(draftSearch || search) && (
            <Button
              type="button"
              variant="ghost"
              size="icon"

              aria-label={t("repositoryBrowser.clearTreeSearch")}
              title={t("repositoryBrowser.clearTreeSearch")}
              onClick={clearSearch}
            >
              <X className="h-4 w-4" aria-hidden />
            </Button>
          )}
        </form>
        <div ref={ref} className="flex flex-col" style={{ height: minHeight }}>
          <div data-page-viewport className="min-h-0 sm:flex-1 sm:overflow-auto">
            <QueryState
              data={results.pending ? undefined : results.items}
              isLoading={results.pending}
              error={results.error}
              errorMessage={t("repositoryBrowser.codeLoadError")}
              onRetry={results.retry}
              isEmpty={(items) => items.length === 0}
              empty={{
                title: search
                  ? t("repositoryBrowser.noTreeMatches")
                  : t("repositoryBrowser.emptyTree"),
              }}
            >
              {(items) => (
                <ResourceList asChild>
                  <ul data-page-rows>
                    {items.map((entry) => (
                      <li
                        key={entry.path}
                        className="flex min-w-0 items-center gap-2"
                      >
                        <ResourceListButton
                          className="flex min-w-0 flex-1 items-center gap-3 text-left"
                          onClick={() =>
                            onNavigate(
                              entry.kind === "tree"
                                ? {
                                    dir: entry.path,
                                    file: null,
                                    treeOffset: null,
                                    treeSearch: null,
                                  }
                                : { file: entry.path },
                            )
                          }
                        >
                          {entry.kind === "tree" ? (
                            <Folder
                              className="h-4 w-4 shrink-0 text-accent"
                              aria-hidden
                            />
                          ) : (
                            <FileText
                              className="h-4 w-4 shrink-0 text-text-muted"
                              aria-hidden
                            />
                          )}
                          <ResourceListTitle asChild>
                            <span className="min-w-0 break-all">
                              {entry.name}
                            </span>
                          </ResourceListTitle>
                        </ResourceListButton>
                        <ResourceListDescription asChild technical>
                          <code className="hidden shrink-0 pr-2 sm:inline">
                            {entry.sha.slice(0, 7)}
                          </code>
                        </ResourceListDescription>
                        {entry.size != null && (
                          <ResourceListDescription asChild>
                            <span className="hidden w-20 shrink-0 pr-2 text-right md:inline">
                              {entry.size} B
                            </span>
                          </ResourceListDescription>
                        )}
                      </li>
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
              label={t("repositoryBrowser.treePagination")}
              previousLabel={t("repositoryBrowser.previousTreePage")}
              nextLabel={t("repositoryBrowser.nextTreePage")}
              compact
            />
          )}
        </div>
      </CardContent>
    </Card>
  );
}

function TagsList({
  repo,
  page,
  search,
  onNavigate,
  onSelect,
}: {
  repo: string;
  page: number;
  search: string;
  onNavigate: NavigateParams;
  onSelect: (tag: { name: string }) => void;
}) {
  const { t } = useTranslation();
  const { ref, minHeight, ...results } = useOffsetResults({
    key: ["repository-tags", repo, search],
    anchor: page,
    rowHeight: 52,
    load: async (limit, offset, signal) =>
      keyedPage(
        await listRepositoryTags(
          repo,
          { limit, offset, search },
          signal,
        ),
        (row) => row.name,
      ),
    onOffsetChange: (offset, replace) =>
      onNavigate({ refOffset: offset ? String(offset) : null }, { replace }),
  });

  return (
    <div className="space-y-2">
      <RefListSearch
        search={search}
        onSearch={(value) =>
          onNavigate({ refSearch: value || null, refOffset: null })
        }
      />
      <div ref={ref} className="flex flex-col" style={{ height: minHeight }}>
        <div data-page-viewport className="min-h-0 sm:flex-1 sm:overflow-auto">
          <QueryState
            data={results.pending ? undefined : results.items}
            isLoading={results.pending}
            error={results.error}
            errorMessage={t("repositoryBrowser.tagsLoadError")}
            onRetry={results.retry}
            isEmpty={(items) => items.length === 0}
            empty={{
              title: search
                ? t("repositoryBrowser.noTagMatches")
                : t("repositoryBrowser.noTags"),
            }}
          >
            {(items) => (
              <ResourceList asChild variant="bordered">
                <ul data-page-rows>
                  {items.map((tag) => (
                    <ResourceListRow asChild key={tag.name}>
                      <li className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-sm">
                        <Button
                          variant="ghost"
                          type="button"
                          className="min-w-0 flex-1 text-left"
                          onClick={() => onSelect(tag)}
                        >
                          <Tag
                            className="h-4 w-4 shrink-0 text-accent"
                            aria-hidden
                          />
                          <span className="break-all">{tag.name}</span>
                        </Button>
                        <ResourceListDescription asChild technical>
                          <code>{tag.sha.slice(0, 7)}</code>
                        </ResourceListDescription>
                        {tag.message && (
                          <ResourceListDescription
                            asChild
                            className="w-full min-w-0 break-words sm:w-auto sm:max-w-[40%] sm:truncate"
                          >
                            <span>{tag.message}</span>
                          </ResourceListDescription>
                        )}
                      </li>
                    </ResourceListRow>
                  ))}
                </ul>
              </ResourceList>
            )}
          </QueryState>
        </div>
        <AdaptivePageNavigation
          className="mt-auto pt-3"
          {...results.navigation}
          compact
          label={t("repositoryBrowser.refPagination")}
          previousLabel={t("repositoryBrowser.previousRefPage")}
          nextLabel={t("repositoryBrowser.nextRefPage")}
        />
      </div>
    </div>
  );
}
