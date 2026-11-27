import { useViewSearch } from "@pdlc/ui/lib";
import { ContentSection } from "@pdlc/ui/ui";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/api/client";
import type { Configuration } from "@/api/workspaces";
import { FormEvent, useState, type ComponentProps } from "react";
import {
  Badge,
  ResourceListDescription,
  AdaptivePageNavigation,
  PageHeader,
  NamespaceLink as Link,
  ResourceList,
  ResourceListRow,
  useNamespaceNavigate as useNavigate,
  toast,
  Button,
  Input,
  Label,
  TextLink,
} from "@pdlc/ui/ui";

import { useParams } from "react-router";
import { useTranslation } from "react-i18next";
import { ChevronRight, Clock, Play } from "lucide-react";

import { listPipelines, useTriggerPipeline } from "@/api/hooks";
import { useOffsetResults } from "@/shared/lib/offset-results";
import { QueryState } from "@/shared/ui/query-state";

const statusTones: Record<string, ComponentProps<typeof Badge>["tone"]> = {
  queued: "muted",
  running: "warning",
  success: "success",
  failed: "danger",
  canceled: "muted",
};

export function PipelinesPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { projectId } = useParams<{ projectId: string }>();
  const configQuery = useQuery({
    queryKey: ["delivery-config", projectId],
    queryFn: ({ signal }) =>
      api<Configuration>(`/delivery-configurations/${projectId}`, { signal }),
  });
  const project = configQuery.data;
  const view = useViewSearch();
  const [paging, setPaging] = useState({ projectId, view, offset: 0 });
  const anchor =
    paging.projectId === projectId && paging.view === view ? paging.offset : 0;
  const {
    ref,
    minHeight,
    items: pipelines,
    ...results
  } = useOffsetResults({
    key: ["pipelines", projectId, view],
    anchor,
    enabled: !!projectId,
    rowHeight: 70,
    measureRows: true,
    load: (limit, offset, signal) =>
      listPipelines(projectId!, limit, offset, view, signal),
    isActive: (pipeline) =>
      pipeline.status === "queued" || pipeline.status === "running",
    onOffsetChange: (offset) => setPaging({ projectId, view, offset }),
  });
  const trigger = useTriggerPipeline(projectId);
  const [showForm, setShowForm] = useState(false);
  const [gitRef, setGitRef] = useState("");

  function openForm() {
    setGitRef(project?.default_branch ?? "main");
    setShowForm(true);
  }

  function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!gitRef.trim() || trigger.isPending) return;
    trigger.mutate(gitRef.trim(), {
      onSuccess: (detail) => {
        setShowForm(false);
        toast.success(t("pipelines.started"));
        navigate(`/pipelines/${detail.pipeline.id}`);
      },
      onError: (error) => toast.error(error.message),
    });
  }

  return (
    <div className="space-y-5">
      <>
        <nav
          aria-label={t("pipelines.title")}
          className="flex min-w-0 items-center gap-2 text-sm text-text-muted"
        >
          <TextLink asChild>
            <Link to="/delivery-configs" className="min-h-10 content-center">
              CI-конфигурации
            </Link>
          </TextLink>
          <ChevronRight className="h-4 w-4 shrink-0" aria-hidden />
          <span className="truncate">{project?.name ?? projectId}</span>
        </nav>
        <PageHeader
          title={t("pipelines.title")}
          actions={
            <>
              <Button
                type="button"
                size="sm"

                aria-expanded={showForm}
                aria-controls="pipeline-trigger-form"
                onClick={openForm}
                disabled={trigger.isPending}
              >
                <Play className="h-4 w-4" aria-hidden />
                {t("pipelines.run")}
              </Button>
            </>
          }
        />
      </>

      {showForm && (
        <ContentSection asChild dividers="both" density="compact">
          <form
            id="pipeline-trigger-form"
            aria-label={t("pipelines.run")}
            onSubmit={handleSubmit}
            className="flex flex-wrap items-end gap-3"
          >
            <div className="min-w-48 flex-1 space-y-1.5 sm:max-w-xs">
              <Label htmlFor="git-ref">{t("pipelines.gitRef")}</Label>
              <Input
                id="git-ref"

                required
                placeholder="main"
                value={gitRef}
                onChange={(event) => setGitRef(event.target.value)}
                disabled={trigger.isPending}
              />
            </div>
            <Button
              type="submit"

              disabled={trigger.isPending || !gitRef.trim()}
            >
              {t("pipelines.run")}
            </Button>
            <Button
              type="button"
              variant="outline"

              disabled={trigger.isPending}
              onClick={() => setShowForm(false)}
            >
              {t("common.cancel")}
            </Button>
          </form>
        </ContentSection>
      )}

      <div ref={ref} className="flex flex-col gap-4" style={{ height: minHeight }}>
        <div
          data-page-viewport
          className={results.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}
        >
          <QueryState
            data={pipelines}
            isLoading={results.pending}
            error={results.error}
            onRetry={() => void results.retry()}
            isEmpty={(items) => items.length === 0}
            empty={{ title: t("pipelines.empty") }}
          >
            {() => (
              <ResourceList asChild>
                <section aria-label={t("pipelines.title")} data-page-rows>
                  {pipelines.map((pipeline) => (
                    <ResourceListRow asChild interactive key={pipeline.id}>
                      <Link
                        to={`/pipelines/${pipeline.id}`}
                        className="flex min-w-0 flex-wrap items-center justify-between gap-x-4 gap-y-1"
                      >
                        <span className="flex min-w-0 flex-wrap items-center gap-2">
                          <code className="text-sm font-medium text-text-primary">
                            #{pipeline.id.slice(0, 8)}
                          </code>
                          <code className="min-w-0 break-all text-xs text-text-secondary">
                            {pipeline.git_ref}
                          </code>
                          <Badge
                            appearance="inline"
                            tone={statusTones[pipeline.status] ?? "neutral"}
                          >
                            {t(`pipelines.${pipeline.status}`)}
                          </Badge>
                        </span>
                        <ResourceListDescription
                          asChild
                          className="flex items-center gap-2"
                        >
                          <span>
                            <Clock className="h-4 w-4" aria-hidden />
                            <time dateTime={pipeline.created_at}>
                              {new Date(pipeline.created_at).toLocaleString()}
                            </time>
                            <ChevronRight className="h-4 w-4" aria-hidden />
                          </span>
                        </ResourceListDescription>
                      </Link>
                    </ResourceListRow>
                  ))}
                </section>
              </ResourceList>
            )}
          </QueryState>
        </div>
        {!results.unavailable &&
          (pipelines.length > 0 || results.offset > 0) && (
            <AdaptivePageNavigation
              className="mt-auto"
              {...results.navigation}
              label={t("pipelines.title")}
              previousLabel={t("projects.previous")}
              nextLabel={t("projects.next")}
              hideSinglePage
            />
          )}
      </div>
    </div>
  );
}
