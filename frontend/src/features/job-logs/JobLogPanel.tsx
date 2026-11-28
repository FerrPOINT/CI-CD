import {
  AdaptivePageNavigation, Badge, Button, CodeBlock, ConfirmDialog, Disclosure, EmptyState, Input,
  LoadingState, Notice, ResourceListDescription, SearchInput, SearchableSelect, toast,
} from "@pdlc/ui/ui";
import { useDebouncedValue, useScrollViewport } from "@pdlc/ui/lib";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowDownToLine, History, RotateCcw, Terminal } from "lucide-react";
import { useAppendLog, useJobAttempts, useJobLogPages } from "./queries";
import { useOffsetResults } from "@/shared/lib/offset-results";
import type { JobAttempt } from "@/api/types";

export function JobLogPanel({
  jobId,
  live,
  logMessage,
  setLogMessage,
}: {
  jobId: string;
  live: boolean;
  logMessage: string;
  setLogMessage: (v: string) => void;
}) {
  const { t } = useTranslation();
  const [attemptOffset, setAttemptOffset] = useState(0);
  const [attemptSearch, setAttemptSearch] = useState("");
  const [chosenAttempt, setChosenAttempt] = useState<JobAttempt>();
  const attemptPageSize = 20;
  const attemptsQuery = useJobAttempts(jobId, {
    live,
    limit: attemptPageSize,
    offset: attemptOffset,
    search: attemptSearch,
  });
  const attempts = attemptsQuery.isError ? undefined : attemptsQuery.data;
  const latestAttempt = attempts?.latest;
  const selectedAttempt = !chosenAttempt || chosenAttempt.id === latestAttempt?.id
    ? latestAttempt
    : attempts?.items.find((attempt) => attempt.id === chosenAttempt.id) ?? chosenAttempt;
  const attemptLabel = (attempt: JobAttempt) =>
    `${t("jobs.attempt")} #${attempt.attempt_no} · ${t(`pipelines.${attempt.status}`)}`;
  const [logSearch, setLogSearch] = useState("");
  const debouncedLogSearch = useDebouncedValue(logSearch, 300);
  const appliedLogSearch = debouncedLogSearch.trim();
  const logPages = useJobLogPages(
    jobId,
    selectedAttempt?.id,
    appliedLogSearch,
    live,
  );
  const tailMode = appliedLogSearch.length === 0;
  const logs = useMemo(() => {
    const pages = logPages.data?.pages ?? [];
    const orderedPages = tailMode ? [...pages].reverse() : pages;
    return orderedPages.flatMap((page) => page.items);
  }, [logPages.data, tailMode]);
  const logViewportRef = useRef<HTMLPreElement>(null);
  const viewport = useScrollViewport(
    logViewportRef,
    JSON.stringify([jobId, selectedAttempt?.id, appliedLogSearch]),
  );
  const logPageCount = logPages.data?.pages.length ?? 0;
  const followTailRef = useRef(true);
  const prependRestoreRef = useRef<{
    pages: number;
    finish: ReturnType<typeof viewport.preservePrepend>;
  } | null>(null);
  const previousLastSequenceRef = useRef<number | null>(null);
  const [showLatestLogs, setShowLatestLogs] = useState(false);
  const initialLogsError = logPages.isError && logPages.data == null;
  const nextLogsError = logPages.isFetchNextPageError;
  const refreshLogsError = logPages.isRefetchError && !nextLogsError;
  const appendLog = useAppendLog();
  const activeAttemptId = latestAttempt?.id;
  const canAppend = !!selectedAttempt && selectedAttempt.id === activeAttemptId;

  useEffect(() => {
    if (latestAttempt) setChosenAttempt((current) => current ?? latestAttempt);
  }, [latestAttempt]);

  useEffect(() => {
    followTailRef.current = tailMode;
    prependRestoreRef.current?.finish.cancel();
    prependRestoreRef.current = null;
    previousLastSequenceRef.current = null;
    setShowLatestLogs(false);
  }, [jobId, appliedLogSearch, selectedAttempt?.id, tailMode]);

  useEffect(() => {
    const lastSequence = logs[logs.length - 1]?.sequence ?? null;
    if (!tailMode) {
      previousLastSequenceRef.current = lastSequence;
      return;
    }

    const pending = prependRestoreRef.current;
    // Live appends do not confirm that the requested older page committed.
    if (pending && logPageCount > pending.pages) {
      prependRestoreRef.current = null;
      pending.finish({ defer: false });
      previousLastSequenceRef.current = lastSequence;
      return;
    }

    const previousLastSequence = previousLastSequenceRef.current;
    if (followTailRef.current && logs.length > 0) {
      viewport.scrollToEnd();
    } else if (
      previousLastSequence != null &&
      lastSequence != null &&
      lastSequence > previousLastSequence
    ) {
      setShowLatestLogs(true);
    }
    previousLastSequenceRef.current = lastSequence;
  }, [logs, tailMode, logPageCount, viewport]);

  function loadNextLogPage() {
    if (prependRestoreRef.current) return;
    if (tailMode) {
      const pending = {
        pages: logPageCount,
        finish: viewport.preservePrepend(),
      };
      prependRestoreRef.current = pending;
      followTailRef.current = false;
      setShowLatestLogs(true);
      const cancel = () => {
        if (prependRestoreRef.current !== pending) return;
        pending.finish.cancel();
        prependRestoreRef.current = null;
      };
      void logPages.fetchNextPage().then((result) => {
        if (result.isError || (result.data?.pages.length ?? 0) <= pending.pages)
          cancel();
      }, cancel);
      return;
    }
    void logPages.fetchNextPage();
  }

  function scrollToLatestLog() {
    prependRestoreRef.current = null;
    viewport.scrollToEnd();
    followTailRef.current = true;
    setShowLatestLogs(false);
  }

  return (
    <div className="mt-3 space-y-3">
      {attemptsQuery.isError && (
        <Notice
          role="alert"
          tone="danger"
          appearance="inline"
          actions={
            <Button
              type="button"
              variant="outline"

              onClick={() => void attemptsQuery.refetch()}
            >
              {t("common.retry")}
            </Button>
          }
        >
          <span>{t("jobs.attemptsError")}</span>
        </Notice>
      )}
      {selectedAttempt && (
        <div className="space-y-2">
          <SearchableSelect
            label={t("jobs.attempt")}
            placeholder={t("jobs.attempt")}
            allowEmpty={false}
            value={selectedAttempt.id}
            selectedLabel={attemptLabel(selectedAttempt)}
            options={(attempts?.items ?? []).map((attempt) => ({
              value: attempt.id,
              label: attemptLabel(attempt),
            }))}
            search={attemptSearch}
            onSearch={(value) => {
              setAttemptSearch(value);
              setAttemptOffset(0);
            }}
            offset={attemptOffset}
            pageSize={attemptPageSize}
            total={attempts?.total ?? 0}
            onPage={setAttemptOffset}
            loading={attemptsQuery.isFetching}
            onChange={(id) => {
              const choice = attempts?.items.find((attempt) => attempt.id === id);
              if (choice) setChosenAttempt(choice);
            }}
          />
          {selectedAttempt && (
            <div className="grid gap-2 text-xs text-text-muted sm:grid-cols-2 lg:grid-cols-4">
              <span>
                {t("jobs.trigger")}: {selectedAttempt.trigger}
              </span>
              <span>
                {t("jobs.exitCode")}: {selectedAttempt.exit_code ?? "-"}
              </span>
              <span>
                {t("jobs.startedAt")}:{" "}
                {formatAttemptTime(selectedAttempt.started_at)}
              </span>
              <span>
                {t("jobs.finishedAt")}:{" "}
                {formatAttemptTime(selectedAttempt.finished_at)}
              </span>
            </div>
          )}
          {selectedAttempt?.error_tail && (
            <Notice tone="danger" appearance="inline">
              {selectedAttempt.error_tail}
            </Notice>
          )}
        </div>
      )}
      {selectedAttempt && (
        <>
          <div className="flex flex-wrap gap-2">
            <SearchInput
              aria-label={t("jobs.searchLogs")}
              value={logSearch}
              onChange={(e) => setLogSearch(e.target.value)}
              placeholder={t("jobs.searchLogs")}
              containerClassName="min-w-40 flex-1"
              className="font-mono"
            />
            {logSearch && (
              <Button
                type="button"
                size="sm"
                variant="outline"

                onClick={() => setLogSearch("")}
              >
                {t("common.clear")}
              </Button>
            )}
            <Button
              type="button"
              size="sm"
              variant="outline"

              onClick={() => void logPages.refetch()}
            >
              <RotateCcw className="h-4 w-4" aria-hidden />{" "}
              {t("jobs.refreshLogs")}
            </Button>
          </div>
          {initialLogsError && (
            <Notice
              role="alert"
              tone="danger"
              appearance="inline"
              actions={
                <Button
                  type="button"
                  variant="outline"

                  onClick={() => void logPages.refetch()}
                >
                  {t("common.retry")}
                </Button>
              }
            >
              <span>{t("jobs.logsError")}</span>
            </Notice>
          )}
          {nextLogsError && (
            <Notice
              role="alert"
              tone="danger"
              appearance="inline"
              actions={
                <Button
                  type="button"
                  variant="outline"

                  onClick={loadNextLogPage}
                >
                  {t("common.retry")}
                </Button>
              }
            >
              <span>{t("jobs.logsPageError")}</span>
            </Notice>
          )}
          {refreshLogsError && (
            <Notice
              role="alert"
              tone="danger"
              appearance="inline"
              actions={
                <Button
                  type="button"
                  variant="outline"

                  onClick={() => void logPages.refetch()}
                >
                  {t("common.retry")}
                </Button>
              }
            >
              <span>{t("jobs.logsRefreshError")}</span>
            </Notice>
          )}
          {tailMode &&
            logPages.hasNextPage &&
            !initialLogsError &&
            !nextLogsError && (
              <Button
                type="button"
                size="sm"
                variant="outline"

                disabled={logPages.isFetchingNextPage}
                onClick={loadNextLogPage}
              >
                <History className="h-4 w-4" aria-hidden />
                {logPages.isFetchingNextPage
                  ? t("common.loading")
                  : t("jobs.loadEarlierLogs")}
              </Button>
            )}
          {!initialLogsError && (
            <CodeBlock
              ref={logViewportRef}
              role="log"
              aria-label={t("jobs.logs")}
              tabIndex={0}
              onScroll={() => {
                if (!tailMode) return;
                const position = viewport.observe(24, true);
                if (!position) return;
                followTailRef.current = position.atEnd;
                setShowLatestLogs(!position.atEnd);
              }}
              className="max-h-80"
              wrap={false}
            >
              {logPages.isLoading
                ? t("common.loading")
                : logs.length === 0
                  ? t("jobs.noLogs")
                  : logs.map((line, index) => (
                      <span key={line.sequence} data-scroll-anchor="">
                        {`${String(line.sequence).padStart(3, "0")}  ${line.message}${index < logs.length - 1 ? "\n" : ""}`}
                      </span>
                    ))}
            </CodeBlock>
          )}
          {tailMode &&
            showLatestLogs &&
            logs.length > 0 &&
            !initialLogsError && (
              <Button
                type="button"
                size="sm"
                variant="outline"

                onClick={scrollToLatestLog}
              >
                <ArrowDownToLine className="h-4 w-4" aria-hidden />{" "}
                {t("jobs.latestLogs")}
              </Button>
            )}
          {!tailMode &&
            logPages.hasNextPage &&
            !initialLogsError &&
            !nextLogsError && (
              <Button
                type="button"
                size="sm"
                variant="outline"

                disabled={logPages.isFetchingNextPage}
                onClick={loadNextLogPage}
              >
                {logPages.isFetchingNextPage
                  ? t("common.loading")
                  : t("jobs.loadMoreLogs")}
              </Button>
            )}
        </>
      )}
      {!selectedAttempt &&
        !attemptsQuery.isLoading &&
        !attemptsQuery.isError && <EmptyState message={t("jobs.noLogs")} />}
      {canAppend && (
        <Disclosure
          className="group"
          tone="muted"
          summary={<>{t("jobs.manualLog")}</>}
        >
          <form
            className="flex flex-wrap gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              if (!logMessage.trim() || appendLog.isPending) return;
              appendLog.mutate(
                { jobId, message: logMessage.trim() },
                {
                  onSuccess: () => setLogMessage(""),
                  onError: (err) => toast.error(err.message),
                },
              );
            }}
          >
            <Input
              aria-label={t("jobs.logMessage")}
              value={logMessage}
              onChange={(e) => setLogMessage(e.target.value)}
              placeholder={t("jobs.logMessage")}
              className="min-w-40 flex-1 font-mono text-sm"
              disabled={appendLog.isPending}
            />
            <Button
              type="submit"
              size="sm"

              disabled={appendLog.isPending || !logMessage.trim()}
            >
              {t("jobs.append")}
            </Button>
          </form>
        </Disclosure>
      )}
    </div>
  );
}

function formatAttemptTime(value?: string | null): string {
  return value ? new Date(value).toLocaleString() : "-";
}
