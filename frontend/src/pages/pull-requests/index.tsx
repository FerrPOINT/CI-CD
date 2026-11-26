import { ContentSection } from "@pdlc/ui/ui";
import {
  ActionGroup,
  ResourceStateView,
  AutocompleteInput,
  AdaptivePageNavigation,
  FormField,
  TextLink,
} from "@pdlc/ui/ui";
import { useCallback, useEffect, useState } from "react";
import { api } from "@/api/client";
import {
  Select,
  NamespaceLink as Link,
  ResourceList,
  ResourceListRow,
  toast,
  InitialsAvatar as UserAvatar,
  Button,
  Input,
  Label,
  Textarea,
  SearchInput,
  Badge,
  Notice,
  PageHeader,
} from "@pdlc/ui/ui";
import { useParams, useSearchParams } from "react-router";
import { useTranslation } from "react-i18next";
import { ChevronRight, FileDiff, GitPullRequest, Plus } from "lucide-react";

import { useRepositoryRefs } from "@/api/hooks";
import { currentSession } from "@/api/auth";
import type { PullRequest, PullRequestStatus } from "@/api/types";
import { formatDate } from "@/shared/lib/format";
import { useOffsetResults } from "@/shared/lib/offset-results";
import { QueryState } from "@/shared/ui/query-state";

import { useDebouncedValue } from "@pdlc/ui/lib";

import { PullRequestActions, listPullRequests, pullRequestKey, useCreatePullRequest } from "@/features/pull-request";

const pullRequestStatuses: PullRequestStatus[] = ["open", "closed", "merged"];

const statusTones = {
  open: "info",
  closed: "danger",
  merged: "success",
} as const;

function CreatePullRequestForm({
  repo,
  onClose,
}: {
  repo: string;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const createPullRequest = useCreatePullRequest(repo);
  const [form, setForm] = useState({
    task: "",
    title: "",
    description: "",
    source_branch: "",
    target_branch: "",
  });
  const [resolvingTask, setResolvingTask] = useState(false);
  const deferredSource = useDebouncedValue(form.source_branch.trim());
  const deferredTarget = useDebouncedValue(form.target_branch.trim());
  const sourceRefs = useRepositoryRefs(repo, {
    kind: "branch",
    limit: 51,
    search: deferredSource,
  });
  const targetRefs = useRepositoryRefs(repo, {
    kind: "branch",
    limit: 51,
    search: deferredTarget,
  });
  const refsLoading = sourceRefs.isLoading || targetRefs.isLoading;
  const refsError = sourceRefs.error || targetRefs.error;
  const sameBranch = Boolean(
    form.source_branch.trim() &&
    form.source_branch.trim() === form.target_branch.trim(),
  );

  async function handleSubmit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (
      sameBranch ||
      !form.task.trim() ||
      !form.title.trim() ||
      !form.source_branch.trim() ||
      !form.target_branch.trim()
    )
      return;
    setResolvingTask(true);
    try {
      const selected = await api<{
        task: { tracker_instance_id: string; task_id: string };
      }>(
        `/repos/${encodeURIComponent(repo)}/task?identifier=${encodeURIComponent(form.task.trim())}`,
      );
      createPullRequest.mutate(
        {
          primary_task: selected.task,
          repository_name: repo,
          title: form.title.trim(),
          description: form.description.trim() || undefined,
          source_branch: form.source_branch.trim(),
          target_branch: form.target_branch.trim(),
          author: currentSession()?.username,
        },
        {
          onSuccess: () => {
            toast.success(t("pulls.created"));
            onClose();
          },
          onError: (error) => toast.error(error.message),
        },
      );
    } catch (error) {
      toast.error(
        error instanceof Error ? error.message : "Не удалось выбрать задачу",
      );
    } finally {
      setResolvingTask(false);
    }
  }

  return (
    <ContentSection asChild dividers="both">
      <form
        aria-label={t("pulls.create")}
        onSubmit={handleSubmit}
        className="grid gap-4 sm:grid-cols-2"
      >
        <FormField
          id="pr-task"
          label="Задача"
          required
          hint="Номер задачи из Tracker, например PROJECT-123"
        >
          {(attrs) => (
            <Input
              {...attrs}
              value={form.task}
              disabled={resolvingTask || createPullRequest.isPending}
              onChange={(event) =>
                setForm({ ...form, task: event.target.value })
              }
            />
          )}
        </FormField>
        <div className="sm:col-span-2">
          <FormField id="pr-title" label={t("pulls.titleField")} required>
            {(attrs) => (
              <Input
                {...attrs}
                value={form.title}
                onChange={(event) =>
                  setForm({ ...form, title: event.target.value })
                }
              />
            )}
          </FormField>
        </div>
        <FormField id="pr-source" label={t("pulls.sourceBranch")} required>
          {(attrs) => (
            <AutocompleteInput
              {...attrs}
              options={
                sourceRefs.data
                  ?.filter((ref) => ref.kind === "branch")
                  .slice(0, 50)
                  .map((ref) => ({ value: ref.name, label: ref.name })) ?? []
              }
              className="font-mono"
              value={form.source_branch}
              onValueChange={(nextValue) =>
                setForm({ ...form, source_branch: nextValue })
              }
            />
          )}
        </FormField>
        <FormField id="pr-target" label={t("pulls.targetBranch")} required>
          {(attrs) => (
            <AutocompleteInput
              {...attrs}
              options={
                targetRefs.data
                  ?.filter((ref) => ref.kind === "branch")
                  .slice(0, 50)
                  .map((ref) => ({ value: ref.name, label: ref.name })) ?? []
              }
              className="font-mono"
              value={form.target_branch}
              onValueChange={(nextValue) =>
                setForm({ ...form, target_branch: nextValue })
              }
            />
          )}
        </FormField>
        {sameBranch && (
          <Notice
            role="alert"
            tone="danger"
            appearance="inline"
            className="sm:col-span-2"
          >
            {t("pulls.branchesMustDiffer")}
          </Notice>
        )}
        {refsLoading && (
          <Notice
            role="status"
            tone="neutral"
            appearance="inline"
            className="sm:col-span-2"
          >
            {t("pulls.loadingRefs")}
          </Notice>
        )}
        {((sourceRefs.data?.length ?? 0) > 50 ||
          (targetRefs.data?.length ?? 0) > 50) && (
          <Notice
            role="status"
            tone="neutral"
            appearance="inline"
            className="sm:col-span-2"
          >
            {t("pulls.refSuggestionsLimited")}
          </Notice>
        )}
        {Boolean(refsError) && (
          <Notice
            tone="warning"
            appearance="inline"
            role="alert"
            className="sm:col-span-2"
            actions={
              <Button
                type="button"
                size="sm"
                variant="outline"

                onClick={() => {
                  if (sourceRefs.error) void sourceRefs.refetch();
                  if (targetRefs.error) void targetRefs.refetch();
                }}
              >
                {t("common.retry")}
              </Button>
            }
          >
            {t("pulls.refsUnavailable")}
          </Notice>
        )}
        <div className="sm:col-span-2">
          <FormField id="pr-description" label={t("pulls.descriptionField")}>
            {(attrs) => (
              <Textarea
                {...attrs}
                rows={3}
                value={form.description}
                onChange={(event) =>
                  setForm({ ...form, description: event.target.value })
                }
              />
            )}
          </FormField>
        </div>
        <ActionGroup align="start" className="sm:col-span-2">
          <Button
            type="submit"

            disabled={
              resolvingTask || createPullRequest.isPending || sameBranch
            }
          >
            {t("pulls.create")}
          </Button>
          <Button
            type="button"
            variant="ghost"

            onClick={onClose}
          >
            {t("common.cancel")}
          </Button>
        </ActionGroup>
      </form>
    </ContentSection>
  );
}

function PullRequestRow({
  repo,
  pullRequest,
  locale,
}: {
  repo: string;
  pullRequest: PullRequest;
  locale: string;
}) {
  const { t } = useTranslation();
  const detailHref = `/repositories/${encodeURIComponent(repo)}/pulls/${pullRequest.number}`;

  return (
    <ResourceListRow asChild>
      <li className="flex min-w-0 flex-col gap-2 sm:flex-row sm:items-center sm:gap-3">
        <div className="flex min-w-0 flex-1 items-start gap-2">
          <GitPullRequest
            className="mt-1 h-4 w-4 shrink-0 text-accent"
            aria-hidden
          />
          <div className="min-w-0 flex-1">
            <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
              <TextLink asChild>
                <Link
                  to={detailHref}
                  className="min-w-0 break-words text-sm font-medium"
                >
                  <span className="text-text-muted">#{pullRequest.number}</span>{" "}
                  {pullRequest.title}
                </Link>
              </TextLink>
              <Badge tone={statusTones[pullRequest.status]}>
                {t(`pulls.status_${pullRequest.status}`)}
              </Badge>
            </div>
            <div className="mt-1 flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-xs text-text-muted">
              <code className="break-all">{pullRequest.source_branch}</code>
              <span aria-hidden>→</span>
              <code className="break-all">{pullRequest.target_branch}</code>
              <span className="inline-flex items-center gap-1">
                <UserAvatar name={pullRequest.created_by} size="xs" />
                {pullRequest.created_by || t("pulls.unknownAuthor")}
              </span>
              <time dateTime={pullRequest.created_at}>
                {formatDate(pullRequest.created_at, locale)}
              </time>
            </div>
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-1 pl-6 sm:pl-0">
          <Button asChild variant="ghost" size="icon">
            <Link
              to={`${detailHref}?view=diff`}
              aria-label={`${t("pulls.viewDiff")} #${pullRequest.number}`}
              title={`${t("pulls.viewDiff")} #${pullRequest.number}`}
            >
              <FileDiff className="h-4 w-4" aria-hidden />
            </Link>
          </Button>
          <PullRequestActions repo={repo} pullRequest={pullRequest} compact />
        </div>
      </li>
    </ResourceListRow>
  );
}

export function PullRequestsPage() {
  const { t, i18n } = useTranslation();
  const { repo } = useParams<{ repo: string }>();
  const [searchParams, setSearchParams] = useSearchParams();
  const [showForm, setShowForm] = useState(false);
  const urlSearch = searchParams.get("q")?.slice(0, 200) ?? "";
  const rawStatus = searchParams.get("status");
  const status: PullRequestStatus | "all" = pullRequestStatuses.includes(
    rawStatus as PullRequestStatus,
  )
    ? (rawStatus as PullRequestStatus)
    : "all";
  const rawOffset = Number(searchParams.get("offset"));
  const anchor =
    Number.isSafeInteger(rawOffset) &&
    rawOffset >= 0 &&
    rawOffset <= 2_147_483_647
      ? rawOffset
      : 0;
  const [searchDraft, setSearchDraft] = useState(urlSearch);
  const changeOffset = useCallback((offset: number, replace = false) => {
    setSearchParams(
      (current) => {
        const next = new URLSearchParams(current);
        if (offset) next.set("offset", String(offset));
        else next.delete("offset");
        return next;
      },
      { replace },
    );
  }, [setSearchParams]);
  const { ref, minHeight, ...pulls } = useOffsetResults({
    key: [...pullRequestKey(repo), "list", status, urlSearch],
    anchor,
    enabled: !!repo,
    rowHeight: 78,
    load: (limit, offset, signal) =>
      listPullRequests(
        repo!,
        {
          limit,
          offset,
          status: status === "all" ? undefined : status,
          search: urlSearch,
        },
        signal,
      ),
    onOffsetChange: changeOffset,
  });
  useEffect(() => {
    if (!pulls.first || pulls.navigation.mobile) return;
    const lastOffset =
      Math.max(0, Math.ceil(pulls.total / pulls.size) - 1) * pulls.size;
    if (pulls.offset > lastOffset) changeOffset(lastOffset, true);
  }, [
    pulls.first,
    pulls.navigation.mobile,
    pulls.offset,
    pulls.size,
    pulls.total,
    changeOffset,
  ]);
  const hasFilters = Boolean(urlSearch || status !== "all");

  useEffect(() => setSearchDraft(urlSearch), [urlSearch]);

  useEffect(() => {
    const timeout = window.setTimeout(() => {
      const nextQuery = searchDraft.trim();
      if (nextQuery === urlSearch) return;
      setSearchParams(
        (current) => {
          const next = new URLSearchParams(current);
          if (nextQuery) next.set("q", nextQuery);
          else next.delete("q");
          next.delete("offset");
          return next;
        },
        { replace: true },
      );
    }, 300);
    return () => window.clearTimeout(timeout);
  }, [searchDraft, setSearchParams, urlSearch]);



  function changeStatus(nextStatus: PullRequestStatus | "all") {
    setSearchParams(
      (current) => {
        const next = new URLSearchParams(current);
        if (nextStatus === "all") next.delete("status");
        else next.set("status", nextStatus);
        next.delete("offset");
        return next;
      },
      { replace: true },
    );
  }

  if (!repo)
    return (
      <ResourceStateView
        scope="local"
        state={{
          kind: "not-found",
          title: t("repositories.notFound"),
          headingLevel: 1,
        }}
      />
    );

  return (
    <div className="space-y-5">
      <div>
        <div className="flex min-w-0 flex-wrap items-center gap-2 text-sm text-text-muted">
          <TextLink asChild>
            <Link to="/repositories">{t("navigation.repositories")}</Link>
          </TextLink>
          <ChevronRight className="h-3 w-3" aria-hidden />
          <TextLink asChild>
            <Link
              to={`/repositories/${encodeURIComponent(repo)}`}
              className="break-all"
            >
              {repo}
            </Link>
          </TextLink>
          <ChevronRight className="h-3 w-3" aria-hidden />
          <span>{t("repositoryBrowser.pullRequests")}</span>
        </div>
        <div className="mt-2">
          <PageHeader
            title={t("pulls.title")}
            leading={
              <GitPullRequest className="h-6 w-6 text-accent" aria-hidden />
            }
            actions={
              <Button
                type="button"
                onClick={() => setShowForm((value) => !value)}
              >
                <Plus className="h-4 w-4" aria-hidden />
                {t("pulls.create")}
              </Button>
            }
          />
        </div>
      </div>

      {showForm && (
        <CreatePullRequestForm repo={repo} onClose={() => setShowForm(false)} />
      )}

      <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
        <div className="min-w-0 flex-1">
          <SearchInput
            aria-label={t("pulls.search")}
            placeholder={t("pulls.search")}
            maxLength={200}
            value={searchDraft}
            onChange={(event) => setSearchDraft(event.target.value)}
          />
        </div>
        <Label htmlFor="pr-status" className="sr-only">
          {t("pulls.statusFilter")}
        </Label>
        <Select
          id="pr-status"
          value={status}
          onValueChange={(nextValue) =>
            changeStatus(nextValue as PullRequestStatus | "all")
          }
          className="w-auto sm:w-40"
          options={[
            { value: "all", label: String(t("pulls.allStatuses")) },
            { value: "open", label: String(t("pulls.status_open")) },
            {
              value: "closed",
              label: String(t("pulls.status_closed")),
            },
            {
              value: "merged",
              label: String(t("pulls.status_merged")),
            },
          ]}
        />
      </div>
      <div ref={ref} className="flex flex-col" style={{ minHeight }}>
        <QueryState
          data={pulls.first}
          isLoading={pulls.pending}
          error={pulls.error}
          onRetry={pulls.retry}
          isEmpty={(result) => result.total === 0 && !hasFilters}
          empty={{ title: t("pulls.empty") }}
        >
          {(result) => {
            return (
              <section
                aria-label={t("pulls.title")}
                aria-busy={pulls.navigation.pending}
                className="flex grow flex-col gap-3"
              >
                <p
                  className="flex flex-wrap gap-2 text-xs text-text-muted"
                  aria-live="polite"
                >
                  <span>
                    {t("pulls.shown", {
                      count: pulls.items.length,
                      total: result.total,
                    })}
                  </span>
                  {pulls.navigation.pending && (
                    <span>{t("common.loading")}</span>
                  )}
                </p>
                {result.total === 0 ? (
                  <Notice tone="neutral" appearance="inline" role="status">
                    {t("pulls.noMatches")}
                  </Notice>
                ) : (
                  <ResourceList asChild>
                    <ul>
                      {pulls.items.map((pullRequest) => (
                        <PullRequestRow
                          key={pullRequest.id}
                          repo={repo}
                          pullRequest={pullRequest}
                          locale={i18n.language}
                        />
                      ))}
                    </ul>
                  </ResourceList>
                )}
                <AdaptivePageNavigation
                  className="mt-auto pt-3"
                  {...pulls.navigation}
                  label={t("pulls.pages")}
                  previousLabel={t("pulls.previous")}
                  nextLabel={t("pulls.next")}
                  hideSinglePage
                />
              </section>
            );
          }}
        </QueryState>
      </div>
    </div>
  );
}
