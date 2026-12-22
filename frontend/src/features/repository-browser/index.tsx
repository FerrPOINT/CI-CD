import {
  AutocompleteInput,
  Breadcrumbs,
  BreadcrumbItem,
  ResourceListButton,
  ResourceListTitle,
  ResourceListDescription,
  CardContent,
  CardHeader,
  Card,
  AdaptivePageNavigation,
  Button,
  NamespaceLink as Link,
  ResourceList,
  ResourceListRow,
  Label,
  SearchInput,
  Notice,
  TextLink,
  Badge,
  LoadingState,
} from "@pdlc/ui/ui";
import { lazy, Suspense, useEffect, useState } from "react";

import { useLocation, useSearchParams } from "react-router";
import { useTranslation } from "react-i18next";
import {
  Check,
  FileText,
  Folder,
  GitBranch,
  Search,
  Tag,
  X,
} from "lucide-react";

import {
  useRepositoryRefs,
  listRepositoryRefs,
  listRepositoryTree,
  listRepositoryTags,
  useRepositoryRevision,
} from "@/api/hooks";

import { parseOffset, useOffsetResults } from "@/shared/lib/offset-results";
import { QueryState } from "@/shared/ui/query-state";
import { useDebouncedValue } from "@pdlc/ui/lib";
import type { RepositoryRef } from "@/api/types";
import { ReleasesList } from "./releases-panel";
import { CommitDetail } from "./commit-detail";
import { CommitHistory } from "./commit-history";
import { CompareView } from "./compare-view";
const FilePreview = lazy(() =>
  import("./file-preview").then((m) => ({ default: m.FilePreview })),
);
export { CommitHistory } from "./commit-history";
export { RepositoryComparison } from "./repository-comparison";

const browserTabs = [
  "code",
  "commits",
  "branches",
  "compare",
  "tags",
  "releases",
] as const;
const refSuggestionLimit = 50;

function parentPath(path: string): string {
  return path.slice(0, path.lastIndexOf("/"));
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

export function RepositoryBrowser({
  repositoryName: repo,
}: {
  repositoryName: string;
}) {
  const { t } = useTranslation();
  const [searchParams, setSearchParams] = useSearchParams();
  const { pathname } = useLocation();
  const tab =
    browserTabs.find((value) => value === searchParams.get("tab")) ?? "code";
  const gitRef = searchParams.get("ref") || "HEAD";
  const commit = searchParams.get("commit");
  const filePath = searchParams.get("file");
  const fileLine = parseOffset(searchParams.get("line"));
  const dirPath =
    searchParams.get("dir") ?? (filePath ? parentPath(filePath) : "");
  const needsRevision =
    tab === "code" || tab === "branches" || (tab === "commits" && !commit);
  const revision = useRepositoryRevision(
    needsRevision ? repo : undefined,
    tab === "branches" ? "HEAD" : gitRef,
  );
  const revisionSha = revision.data?.commit?.sha;

  function updateParams(
    changes: Record<string, string | null>,
    options?: { replace?: boolean },
  ) {
    setSearchParams((current) => changedParams(current, changes), options);
  }
  function href(changes: Record<string, string | null>) {
    const next = changedParams(searchParams, changes);
    return `${pathname}?${next}`;
  }
  const commitHref = (sha: string) =>
    href({ tab: "commits", commit: sha, file: null, line: null });
  const codeHref = (sha: string, file?: string) =>
    href({
      tab: null,
      ref: sha,
      commit: null,
      file: file ?? null,
      dir: null,
      line: null,
      treeOffset: null,
      treeSearch: null,
    });
  const refChange = (ref: string) =>
    updateParams({
      ref: ref === "HEAD" ? null : ref,
      commit: null,
      dir: null,
      file: null,
      line: null,
      commitOffset: null,
      treeOffset: null,
      treeSearch: null,
    });

  return (
    <div className="space-y-4">
      {(tab === "code" || (tab === "commits" && !commit)) && (
        <RevisionPicker repo={repo} gitRef={gitRef} onSelect={refChange} />
      )}
      {tab === "code" && (
        <QueryState
          data={revision.data}
          isLoading={revision.isLoading}
          error={revision.error}
          errorMessage={t(
            "repositoryBrowser.revisionUnavailable",
            "Ревизия недоступна",
          )}
          onRetry={() => revision.refetch()}
        >
          {(data) =>
            !data.commit ? (
              <Notice tone="neutral">
                {t("repositoryBrowser.emptyRepository", "Репозиторий пуст.")}
              </Notice>
            ) : (
              <>
                <div className="flex min-w-0 flex-wrap items-center gap-2 text-sm">
                  <TextLink asChild>
                    <Link
                      className="font-mono"
                      to={commitHref(data.commit.sha)}
                    >
                      {data.commit.short_sha}
                    </Link>
                  </TextLink>
                  <span className="min-w-0 break-words">
                    {data.commit.message}
                  </span>
                  <TextLink asChild>
                    <Link
                      to={href({
                        tab: "commits",
                        commit: null,
                        commitOffset: null,
                      })}
                    >
                      {t("repositoryBrowser.commits")}
                    </Link>
                  </TextLink>
                </div>
                {filePath ? (
                  <Suspense
                    fallback={<LoadingState message={t("common.loading")} />}
                  >
                    <FilePreview
                      repo={repo}
                      revision={data.commit.sha}
                      filePath={filePath}
                      line={fileLine}
                      sourceView={searchParams.get("preview") === "source"}
                      onBack={() =>
                        updateParams({
                          file: null,
                          dir: parentPath(filePath),
                          line: null,
                          preview: null,
                        })
                      }
                      onSourceView={(source) =>
                        updateParams({
                          preview: source ? "source" : null,
                          line: null,
                        })
                      }
                      lineHref={(line) =>
                        href({
                          ref: data.commit!.sha,
                          line: String(line),
                          preview: "source",
                        })
                      }
                      permalink={(line) => {
                        const url = new URL(window.location.href);
                        url.search = changedParams(searchParams, {
                          ref: data.commit!.sha,
                          line: line ? String(line) : null,
                        }).toString();
                        return url.toString();
                      }}
                      fileHref={(path) => codeHref(data.commit!.sha, path)}
                      directoryHref={(path) =>
                        href({
                          tab: null,
                          ref: data.commit!.sha,
                          dir: path || null,
                          file: null,
                          line: null,
                          treeSearch: null,
                          treeOffset: null,
                        })
                      }
                    />
                  </Suspense>
                ) : (
                  <TreeView
                    repo={repo}
                    gitRef={data.commit.sha}
                    dirPath={dirPath}
                    page={parseOffset(searchParams.get("treeOffset"))}
                    search={searchParams.get("treeSearch")?.trim() ?? ""}
                    onNavigate={updateParams}
                  />
                )}
              </>
            )
          }
        </QueryState>
      )}
      {tab === "commits" &&
        (commit ? (
          <CommitDetail
            repo={repo}
            sha={commit}
            commitHref={commitHref}
            fileHref={codeHref}
            codeHref={codeHref}
            historyHref={href({ commit: null })}
          />
        ) : (
          <QueryState
            data={revision.data}
            isLoading={revision.isLoading}
            error={revision.error}
            errorMessage={t("repositoryBrowser.commitsLoadError")}
            onRetry={() => revision.refetch()}
          >
            {() =>
              revisionSha ? (
                <CommitHistory
                  repo={repo}
                  revision={revisionSha}
                  page={parseOffset(searchParams.get("commitOffset"))}
                  onPageChange={(offset, replace) =>
                    updateParams(
                      { commitOffset: offset ? String(offset) : null },
                      { replace },
                    )
                  }
                  commitHref={commitHref}
                />
              ) : (
                <Notice tone="neutral">
                  {t("repositoryBrowser.noCommits")}
                </Notice>
              )
            }
          </QueryState>
        ))}
      {tab === "branches" && (
        <BranchesList
          repo={repo}
          page={parseOffset(searchParams.get("refOffset"))}
          search={searchParams.get("refSearch")?.trim() ?? ""}
          defaultBranch={revision.data?.default_branch ?? null}
          onNavigate={updateParams}
          onSelect={(ref) =>
            updateParams({
              tab: null,
              ref: `refs/heads/${ref.name}`,
              commit: null,
              dir: null,
              file: null,
              line: null,
              refOffset: null,
              refSearch: null,
              treeOffset: null,
              treeSearch: null,
            })
          }
          historyHref={(ref) =>
            href({
              tab: "commits",
              ref: `refs/heads/${ref.name}`,
              commit: null,
              commitOffset: null,
            })
          }
          compareHref={(ref) =>
            href({ tab: "compare", from: "HEAD", to: `refs/heads/${ref.name}` })
          }
        />
      )}
      {tab === "tags" && (
        <TagsList
          repo={repo}
          page={parseOffset(searchParams.get("refOffset"))}
          search={searchParams.get("refSearch")?.trim() ?? ""}
          onNavigate={updateParams}
          onSelect={(tag) =>
            updateParams({
              tab: null,
              ref: `refs/tags/${tag.name}`,
              dir: null,
              file: null,
              line: null,
              refOffset: null,
              refSearch: null,
              treeOffset: null,
              treeSearch: null,
            })
          }
        />
      )}
      {tab === "compare" && (
        <CompareView repo={repo} fileHref={codeHref} commitHref={commitHref} />
      )}
      {tab === "releases" && (
        <ReleasesList
          key={repo}
          repo={repo}
          suggestionLimit={refSuggestionLimit}
        />
      )}
    </div>
  );
}

function changedParams(
  current: URLSearchParams,
  changes: Record<string, string | null>,
) {
  const next = new URLSearchParams(current);
  if (("file" in changes || "ref" in changes) && !("line" in changes))
    next.delete("line");
  if (("file" in changes || "ref" in changes) && !("preview" in changes))
    next.delete("preview");
  for (const [key, value] of Object.entries(changes)) {
    if (value) next.set(key, value);
    else next.delete(key);
  }
  return next;
}

type NavigateParams = (
  changes: Record<string, string | null>,
  options?: { replace?: boolean },
) => void;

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
  defaultBranch,
  historyHref,
  compareHref,
}: {
  repo: string;
  page: number;
  search: string;
  onNavigate: NavigateParams;
  onSelect: (ref: RepositoryRef) => void;
  defaultBranch: string | null;
  historyHref: (ref: RepositoryRef) => string;
  compareHref: (ref: RepositoryRef) => string;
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
                          aria-label={
                            ref.name === defaultBranch
                              ? `${ref.name} ${t("repositoryBrowser.defaultBranch", "Основная")}`
                              : ref.name
                          }
                          onClick={() => onSelect(ref)}
                        >
                          <GitBranch
                            className="h-4 w-4 shrink-0 text-accent"
                            aria-hidden
                          />
                          <span className="break-all">{ref.name}</span>
                          {ref.name === defaultBranch && (
                            <Badge>
                              {t("repositoryBrowser.defaultBranch", "Основная")}
                            </Badge>
                          )}
                        </Button>
                        <ResourceListDescription asChild technical>
                          <code>{ref.sha.slice(0, 7)}</code>
                        </ResourceListDescription>
                        <TextLink asChild>
                          <Link to={historyHref(ref)}>
                            {t("repositoryBrowser.commits")}
                          </Link>
                        </TextLink>
                        {ref.name !== defaultBranch && (
                          <TextLink asChild>
                            <Link to={compareHref(ref)}>
                              {t("repositoryBrowser.compare")}
                            </Link>
                          </TextLink>
                        )}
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

function RevisionPicker({
  repo,
  gitRef,
  onSelect,
}: {
  repo: string;
  gitRef: string;
  onSelect: (ref: string) => void;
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
    refsQuery.data?.items.filter(
      (ref) => ref.kind === "branch" || ref.kind === "tag",
    ) ?? [];
  const refOptions = refs.map((ref) => ({
    value: `refs/${ref.kind === "branch" ? "heads" : "tags"}/${ref.name}`,
    label: `${ref.kind === "branch" ? t("repositoryBrowser.branches") : t("repositoryBrowser.tags")} / ${ref.name}`,
  }));

  useEffect(() => setDraftRef(gitRef === "HEAD" ? "" : gitRef), [gitRef]);

  function applyRef(event: React.FormEvent) {
    event.preventDefault();
    const value = draftRef.trim();
    onSelect(value || "HEAD");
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
    </div>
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
          <div
            data-page-viewport
            className="min-h-0 sm:flex-1 sm:overflow-auto"
          >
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
        await listRepositoryTags(repo, { limit, offset, search }, signal),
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
