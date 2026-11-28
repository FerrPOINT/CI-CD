import {
  InlineCode,
  ActionGroup,
  ResourceListTitle,
  ResourceListDescription,
  Notice,
  Badge,
  PageHeader,
  SectionHeader,
  CardContent,
  ConfirmDialog,
  LoadingState,
  EmptyState,
  TextLink,
  AdaptivePageNavigation,
  SearchableSelect,
} from "@pdlc/ui/ui";
import {
  DescriptionItem,
  Disclosure,
  NamespaceLink as Link,
  ResourceList,
  ResourceListRow,
  Card,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Button,
  toast,
} from "@pdlc/ui/ui";
import {
  useEffect,
  useRef,
  useState,
  type ComponentProps,
} from "react";

import { useParams } from "react-router";
import { useTranslation } from "react-i18next";
import { ApiError } from "@/api/client";
import { JobLogPanel, useJobAttempts } from "@/features/job-logs";
import { ConfigurationContext } from "@/widgets/configuration-context";
import { ForbiddenState } from "@/shared/ui/forbidden-state";
import {
  usePipeline,
  useUpdateJobStatus,
  useCancelPipeline,
  useRetryPipeline,
  readTestReportPage,
} from "@/api/hooks";
import { useOffsetResults } from "@/shared/lib/offset-results";

import type { Job } from "@/api/types";

import {
  ChevronRight,
  Terminal,
  ClipboardCheck,
  Play,
  CheckCircle2,
  XCircle,
  Square,
  Ban,
  RotateCcw,
  Package,
  FileCode2,
} from "lucide-react";

import type { PipelinePlan, Status } from "@/api/types";

const statusTones: Record<string, ComponentProps<typeof Badge>["tone"]> = {
  queued: "muted",
  running: "warning",
  success: "success",
  failed: "danger",
  canceled: "muted",
};

export function PipelineDetailPage() {
  const { t } = useTranslation();
  const { pipelineId } = useParams<{ pipelineId: string }>();
  const { data, isLoading, error, refetch } = usePipeline(pipelineId);
  const updateStatus = useUpdateJobStatus();
  const cancelPipeline = useCancelPipeline();
  const retryPipeline = useRetryPipeline();
  const [selectedJobId, setSelectedJobId] = useState<string | null>(null);
  const [logMessage, setLogMessage] = useState("");
  const [confirmCancel, setConfirmCancel] = useState(false);
  const logPanelRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (selectedJobId)
      logPanelRef.current?.scrollIntoView?.({ block: "start" });
  }, [selectedJobId]);

  if (isLoading) return <LoadingState message={t("common.loading")} />;
  if (error && !data) {
    if (error instanceof ApiError && error.status === 403)
      return <ForbiddenState />;
    return (
      <Notice
        role="alert"
        tone="danger"
        appearance="inline"
        actions={
          <Button
            type="button"
            variant="outline"

            onClick={() => void refetch()}
          >
            {t("common.retry")}
          </Button>
        }
      >
        <span>{t("pipelines.loadError")}</span>
      </Notice>
    );
  }
  if (!data) return <EmptyState message={t("common.noData")} />;

  const { pipeline, stages, plan } = data;
  const selectedJob = stages
    .flatMap((s) => s.jobs)
    .find((j) => j.id === selectedJobId);

  function handleStatus(jobId: string, status: Status) {
    updateStatus.mutate(
      { jobId, status },
      {
        onSuccess: () => toast.success(t("jobs.statusUpdated")),
        onError: (e) => toast.error(e.message),
      },
    );
  }

  function handleCancel() {
    cancelPipeline.mutate(pipeline.id, {
      onSuccess: () => {
        setConfirmCancel(false);
        toast.success(t("pipelines.canceledNotice"));
      },
      onError: () => toast.error(t("pipelines.actionError")),
    });
  }

  function handleRetry() {
    retryPipeline.mutate(pipeline.id, {
      onSuccess: () => toast.success(t("pipelines.retryStarted")),
      onError: () => toast.error(t("pipelines.actionError")),
    });
  }

  return (
    <ConfigurationContext
      configurationId={pipeline.project_id}
      showSettings={false}
    >
      <div className="min-w-0 space-y-6">
        <div>
          <div className="flex min-w-0 flex-wrap items-center gap-2 text-sm text-text-muted">
            <TextLink asChild>
              <Link
                to={`/delivery-configs/${pipeline.project_id}/pipelines`}
                className="inline-flex min-h-10 items-center"
              >
                {t("navigation.pipelines")}
              </Link>
            </TextLink>
            <ChevronRight className="h-3 w-3" />
            <span>#{pipeline.id.slice(0, 8)}</span>
          </div>
          <div className="mt-2">
            <PageHeader
              title={`#${pipeline.id.slice(0, 8)}`}
              actions={
                <>
                  {(pipeline.status === "queued" ||
                    pipeline.status === "running") && (
                    <Button
                      size="sm"
                      variant="destructive-outline"
                      disabled={cancelPipeline.isPending}
                      onClick={() => setConfirmCancel(true)}
                    >
                      <Ban className="h-4 w-4" /> {t("pipelines.cancel")}
                    </Button>
                  )}
                  {plan && (pipeline.status === "failed" ||
                    pipeline.status === "canceled") && (
                    <Button
                      size="sm"
                      variant="outline"
                      disabled={retryPipeline.isPending}
                      onClick={handleRetry}
                    >
                      <RotateCcw className="h-4 w-4" /> {t("pipelines.retry")}
                    </Button>
                  )}
                </>
              }
              context={
                <div className="flex min-w-0 flex-wrap items-center gap-3">
                  <Badge tone="muted">
                    <code>{pipeline.git_ref}</code>
                  </Badge>
                  <Badge
                    role="status"
                    appearance="dot"
                    tone={statusTones[pipeline.status]}
                  >
                    {t(`pipelines.${pipeline.status}`)}
                  </Badge>
                </div>
              }
            />
          </div>
        </div>

        {error && (
          <Notice
            role="alert"
            tone="danger"
            appearance="inline"
            actions={
              <Button
                type="button"
                variant="outline"

                onClick={() => void refetch()}
              >
                {t("common.retry")}
              </Button>
            }
          >
            <span>{t("pipelines.loadError")}</span>
          </Notice>
        )}

        {plan && <PipelinePlanCard plan={plan} />}

        <div
          className="grid min-w-0 gap-4 lg:grid-cols-3"
          data-pipeline-layout="stage-grid"
        >
          {stages.map((stage) => (
            <Card key={stage.id} className="min-w-0">
              <CardContent>
                <SectionHeader
                  title={stage.name}
                  context={
                    <Badge appearance="dot" tone={statusTones[stage.status]}>
                      {t(`pipelines.${stage.status}`)}
                    </Badge>
                  }
                />
                <ResourceList className="mt-3">
                  {stage.jobs.map((job) => (
                    <JobCard
                      key={job.id}
                      job={job}
                      onStatus={handleStatus}
                      onShowLogs={() => setSelectedJobId(job.id)}
                      pending={updateStatus.isPending}
                    />
                  ))}
                </ResourceList>
              </CardContent>
            </Card>
          ))}
        </div>

        {selectedJob && (
          <div ref={logPanelRef} className="scroll-mt-16">
            <Card>
              <CardContent>
                <SectionHeader
                  title={
                    <>
                      <Terminal className="h-4 w-4 text-accent" />
                      {t("jobs.logs")} — {selectedJob.name}
                    </>
                  }
                  actions={
                    <Button
                      size="sm"
                      variant="outline"

                      onClick={() => setSelectedJobId(null)}
                    >
                      {t("common.close")}
                    </Button>
                  }
                />
                <JobLogPanel
                  key={selectedJob.id}
                  jobId={selectedJob.id}
                  live={
                    selectedJob.status === "queued" ||
                    selectedJob.status === "running"
                  }
                  logMessage={logMessage}
                  setLogMessage={setLogMessage}
                />
              </CardContent>
            </Card>
          </div>
        )}
        {selectedJob && <JobTestReportPanel key={selectedJob.id} jobId={selectedJob.id} />}
        <ConfirmDialog
          open={confirmCancel}
          onOpenChange={setConfirmCancel}
          title={t("pipelines.cancelTitle")}
          description={t("pipelines.cancelDescription")}
          cancelLabel={t("pipelines.keepRunning")}
          confirmLabel={t("pipelines.confirmCancel")}
          isPending={cancelPipeline.isPending}
          onConfirm={handleCancel}
        />
      </div>
    </ConfigurationContext>
  );
}

function JobCard({
  job,
  onStatus,
  onShowLogs,
  pending,
}: {
  job: Job;
  onStatus: (jobId: string, status: Status) => void;
  onShowLogs: () => void;
  pending: boolean;
}) {
  const { t } = useTranslation();
  const terminalJobId =
    job.status === "failed" || job.status === "canceled" ? job.id : undefined;
  const latestDiagnostic = useJobAttempts(terminalJobId).data?.latest_diagnostic;

  return (
    <ResourceListRow>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <ResourceListTitle asChild className="break-words">
            <span>{job.name}</span>
          </ResourceListTitle>
        </div>
        <Badge appearance="dot" tone={statusTones[job.status]}>
          {t(`pipelines.${job.status}`)}
        </Badge>
      </div>
      <ResourceListDescription asChild className="mt-2 min-w-0 break-words">
        <p>
          <InlineCode>{job.image}</InlineCode>
          <span className="mx-1">·</span>
          <code className="break-all">{job.command}</code>
        </p>
      </ResourceListDescription>
      {job.required_tags.length > 0 && (
        <div className="mt-2 flex flex-wrap items-center gap-1 text-xs text-text-muted">
          <span>{t("jobs.runnerTags")}:</span>
          {job.required_tags.map((tag) => (
            <InlineCode key={tag}>{tag}</InlineCode>
          ))}
        </div>
      )}
      {job.required_secrets.length > 0 && (
        <div className="mt-2 flex flex-wrap items-center gap-1 text-xs text-text-muted">
          <span>{t("jobs.secrets")}:</span>
          {job.required_secrets.map((secret) => (
            <InlineCode key={secret}>{secret}</InlineCode>
          ))}
        </div>
      )}
      {job.artifact_paths.length > 0 && (
        <div className="mt-2 flex flex-wrap items-center gap-1 text-xs text-text-muted">
          <span>{t("jobs.artifacts")}:</span>
          {job.artifact_paths.map((path) => (
            <InlineCode key={path}>{path}</InlineCode>
          ))}
        </div>
      )}
      {latestDiagnostic && (
        <Notice tone="danger" appearance="inline">
          {latestDiagnostic}
        </Notice>
      )}
      <ActionGroup align="start" className="mt-3">
        <Button
          size="sm"
          variant="outline"

          onClick={onShowLogs}
        >
          <Terminal className="h-3 w-3" /> {t("jobs.logs")}
        </Button>
        <Button asChild size="sm" variant="outline">
          <Link to={`/jobs/${job.id}/artifacts`}>
            <Package className="h-3 w-3" /> {t("artifacts.title")}
          </Link>
        </Button>
      </ActionGroup>
      {(job.status === "queued" || job.status === "running") && (
        <Disclosure
          className="group mt-2"
          tone="muted"
          summary={<>{t("jobs.manualStatus")}</>}
        >
          <div className="pb-1">
            <ActionGroup align="start">
              {job.status === "queued" && (
                <Button
                  size="sm"
                  variant="outline"

                  disabled={pending}
                  onClick={() => onStatus(job.id, "running")}
                >
                  <Play className="h-3 w-3" /> {t("jobs.start")}
                </Button>
              )}
              {job.status === "running" && (
                <>
                  <Button
                    size="sm"
                    variant="outline"

                    disabled={pending}
                    onClick={() => onStatus(job.id, "success")}
                  >
                    <CheckCircle2 className="h-3 w-3" /> {t("jobs.pass")}
                  </Button>
                  <Button
                    size="sm"
                    variant="outline"

                    disabled={pending}
                    onClick={() => onStatus(job.id, "failed")}
                  >
                    <XCircle className="h-3 w-3" /> {t("jobs.fail")}
                  </Button>
                  <Button
                    size="sm"
                    variant="outline"

                    disabled={pending}
                    onClick={() => onStatus(job.id, "canceled")}
                  >
                    <Square className="h-3 w-3" /> {t("jobs.cancel")}
                  </Button>
                </>
              )}
            </ActionGroup>
          </div>
        </Disclosure>
      )}
    </ResourceListRow>
  );
}

function PipelinePlanCard({ plan }: { plan: PipelinePlan }) {
  const { t } = useTranslation();
  return (
    <Disclosure
      className="min-w-0"
      summary={
        <>
          <span className="flex min-w-0 items-center gap-2">
            <FileCode2 className="h-4 w-4 shrink-0 text-accent" aria-hidden />
            <span className="text-sm font-semibold">
              {t("pipelines.planTitle")}
            </span>
          </span>
          <span className="flex min-w-0 items-center gap-2 text-xs text-text-muted">
            <span className="break-all">{plan.config_source}</span>
          </span>
        </>
      }
    >
      <dl className="grid min-w-0 gap-3 text-xs sm:grid-cols-2 lg:grid-cols-3">
        <DescriptionItem label={t("pipelines.planParser")}>
          {plan.parser_version}
        </DescriptionItem>
        <DescriptionItem label={t("pipelines.planCommit")} technical>
          {plan.resolved_commit_sha ?? "-"}
        </DescriptionItem>
        <DescriptionItem label={t("pipelines.planEdges")}>
          {String(planDependencyCount(plan.plan))}
        </DescriptionItem>
        <DescriptionItem label={t("pipelines.planConfigHash")} technical>
          {plan.config_sha256}
        </DescriptionItem>
        <DescriptionItem label={t("pipelines.planHash")} technical>
          {plan.plan_sha256}
        </DescriptionItem>
      </dl>
    </Disclosure>
  );
}

function planDependencyCount(plan: unknown): number {
  if (!plan || typeof plan !== "object") return 0;
  const dependencies = (plan as { dependencies?: unknown }).dependencies;
  return Array.isArray(dependencies) ? dependencies.length : 0;
}

function JobTestReportPanel({ jobId }: { jobId: string }) {
  const { t } = useTranslation();
  const [offset, setOffset] = useState(0);
  const { ref, minHeight, ...report } = useOffsetResults({
    key: ["test-report", jobId],
    anchor: offset,
    rowHeight: 46,
    measureRows: true,
    onOffsetChange: setOffset,
    load: (limit, offset, signal) => readTestReportPage(jobId, limit, offset, signal),
  });
  if (report.unavailable)
    return (
      <Notice
        role="alert"
        tone="danger"
        appearance="inline"
        actions={
          <Button
            type="button"
            variant="outline"

            onClick={report.retry}
          >
            {t("common.retry")}
          </Button>
        }
      >
        <span>{t("jobs.reportError")}</span>
      </Notice>
    );
  if (report.first && !report.total) return null;
  const summary = report.first?.summary;
  return (
    <Card>
      <CardContent>
        <SectionHeader
          title={
            <>
              <ClipboardCheck className="h-4 w-4 text-accent" />
              {t("jobs.testReport", "Тест-отчёты")}
              {summary && ` — ${summary.tests_passed}/${summary.tests_total}`}
            </>
          }
        />
        <div
          ref={ref}
          className="mt-3 flex flex-col gap-3 sm:max-h-[min(60dvh,40rem)]"
          style={{ height: report.total > report.size ? minHeight : undefined }}
        >
        <div
          data-page-viewport
          className={report.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}
        >
        {report.pending && <LoadingState message={t("common.loading")} />}
        <ResourceList asChild>
          <div className="sm:hidden" data-page-rows={report.items.length > 0 || undefined}>
            {report.items.map((r) => (
              <ResourceListRow asChild key={r.id}>
                <div className="text-sm">
                  <ResourceListTitle asChild>
                    <p>{r.suite_name}</p>
                  </ResourceListTitle>
                  <ResourceListDescription asChild className="mt-1">
                    <p>
                      ✓{r.tests_passed} ✗{r.tests_failed} ⇒{r.tests_skipped} /{" "}
                      {r.tests_total}
                      {r.duration_ms != null && ` · ${r.duration_ms}ms`}
                    </p>
                  </ResourceListDescription>
                </div>
              </ResourceListRow>
            ))}
          </div>
        </ResourceList>
        <div className="hidden sm:block">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t("jobs.suite", "Набор")}</TableHead>
                <TableHead>✓</TableHead>
                <TableHead>✗</TableHead>
                <TableHead>⇢</TableHead>
                <TableHead>{t("jobs.total", "Всего")}</TableHead>
                <TableHead>{t("jobs.duration", "Время")}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody data-page-rows={report.items.length > 0 || undefined}>
              {report.items.map((r) => (
                <TableRow key={r.id}>
                  <TableCell className="font-medium">{r.suite_name}</TableCell>
                  <TableCell className="text-success">
                    {r.tests_passed}
                  </TableCell>
                  <TableCell
                    className={r.tests_failed > 0 ? "text-destructive" : ""}
                  >
                    {r.tests_failed}
                  </TableCell>
                  <TableCell className="text-text-muted">
                    {r.tests_skipped}
                  </TableCell>
                  <TableCell>{r.tests_total}</TableCell>
                  <TableCell className="text-text-muted">
                    {r.duration_ms != null ? `${r.duration_ms}ms` : "-"}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
        </div>
        {report.first && (
          <AdaptivePageNavigation
            {...report.navigation}
            className="shrink-0"
            compact
            label={t("jobs.testReportPages", "Страницы тест-отчётов")}
          />
        )}
        </div>
      </CardContent>
    </Card>
  );

}
