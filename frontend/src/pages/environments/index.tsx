import { ContentSection } from "@pdlc/ui/ui";
import {
  Badge,
  ActionGroup,
  DescriptionItem,
  ResourceListTitle,
  ResourceListDescription,
  TextLink,
  FormField,
} from "@pdlc/ui/ui";
import {
  Notice,
  PaginatedResults,
  Button,
  toast,
  Input,
  Select,
  ResourceList,
  ResourceListRow,
  ConfirmDialog,
  Dialog,
  DialogContent,
  DialogTitle,
  SearchInput,
  PageHeader,
  SectionHeader,
  ErrorState,
  LoadingState,
  NamespaceLink as Link,
} from "@pdlc/ui/ui";
import { useApplicationAccess } from "@pdlc/ui/auth";
import { withNamespaceLocation } from "@pdlc/ui/lib";
import { useState, useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { useParams, useSearchParams } from "react-router";
import { ChevronDown, Globe, Plus, RotateCcw, Trash2 } from "lucide-react";

import {
  useConfirmedDeployment,
  useCreateDeployment,
  useDeleteEnvironment,
  useDeployments,
  useEnvironments,
  useRecordDeploymentApproval,
  useRollbackDeployment,
  useSelectedDeployment,
  useSelectedEnvironment,
} from "@/api/hooks";
import type { Deployment, Environment, EnvironmentStatus } from "@/api/types";

import { QueryState } from "@/shared/ui/query-state";
import { useWorkspace, workspaceDeliveryPath, workspaceKey } from "@/api/workspaces";
import { projectViewPath, readProjectView } from "@/shared/lib/project-view";
import { externalUrl } from "@/shared/lib/external-url";
import { useNamespaceRef } from "@/widgets/namespace-context";
import { StandForm } from "./stand-form";

type StatusFilter = "all" | EnvironmentStatus;
type DeploymentAction = {
  deployment: Deployment;
  kind: "approved" | "rejected" | "rollback";
};

export function EnvironmentsPage() {
  const { t } = useTranslation();
  const { projectId } = useParams();
  const [params, setParams] = useSearchParams();
  const deleteEnv = useDeleteEnvironment();
  const [showForm, setShowForm] = useState(false);
  const [pendingEnv, setPendingEnv] = useState<Environment | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const selectedEnvId = params.get("environment_id");
  const [deploymentPage, setDeploymentPage] = useState({
    environmentId: selectedEnvId,
    search: "",
    offset: 0,
  });
  const deploymentSearch = deploymentPage.environmentId === selectedEnvId ? deploymentPage.search : "";
  const deploymentOffset = deploymentPage.environmentId === selectedEnvId ? deploymentPage.offset : 0;
  function setSelectedEnvId(value: string | null) {
    setDeploymentPage({ environmentId: value, search: "", offset: 0 });
    setParams((current) => {
      const next = new URLSearchParams(current);
      if (value) next.set("environment_id", value);
      else next.delete("environment_id");
      next.delete("deployment_id");
      return next;
    });
  }
  const [search, setSearch] = useState("");
  const [status, setStatus] = useState<StatusFilter>("all");
  const [offset, setOffset] = useState(0);

  const { ref, minHeight, ...environments } = useEnvironments(projectId, {
    search,
    status,
    anchor: offset,
    fitViewport: true,
    onOffsetChange: setOffset,
  });
  const environmentOnPage = environments.items.find(
    (env) => env.id === selectedEnvId,
  );
  const selectedResult = useSelectedEnvironment(
    projectId,
    selectedEnvId,
    !environmentOnPage,
  );
  const selectedOutsidePage =
    !environmentOnPage && selectedResult.isSuccess ? selectedResult.data : null;
  const visible =
    selectedOutsidePage && !environments.error
      ? [selectedOutsidePage, ...environments.items]
      : environments.items;
  const hasFilters = Boolean(search.trim() || status !== "all");

  function deleteEnvironment() {
    if (!pendingEnv) return;
    setDeleteError(null);
    deleteEnv.mutate(pendingEnv.id, {
      onSuccess: () => {
        if (selectedEnvId === pendingEnv.id) setSelectedEnvId(null);
        setPendingEnv(null);
        toast.success(t("environments.deleted"));
      },
      onError: () => setDeleteError(t("environments.deleteFailed")),
    });
  }

  return (
    <div className="min-w-0 space-y-5">
      <PageHeader
        title={t("environments.title")}
        leading={<Globe className="h-5 w-5 text-accent" aria-hidden />}
        actions={
          <Button
            type="button"
            size="sm"

            aria-expanded={showForm}
            onClick={() => setShowForm(!showForm)}
          >
            <Plus className="h-4 w-4" aria-hidden />
            {t("environments.create")}
          </Button>
        }
      />

      <p className="text-sm text-text-muted">
        {t("environments.statusContext")}
      </p>

      {showForm && (
        <ContentSection asChild dividers="both">
          <StandForm configurationId={projectId} onCancel={() => setShowForm(false)}
            onSaved={() => { setShowForm(false); toast.success(t("environments.created")); }} />
        </ContentSection>
      )}

      <section aria-label={t("environments.title")} className="space-y-3">
        <div className="flex flex-wrap gap-2">
          <div className="min-w-0 flex-1 sm:max-w-xl">
            <SearchInput
              aria-label={t("environments.search")}
              placeholder={t("environments.search")}
              value={search}
              maxLength={200}
              onChange={(event) => {
                setSearch(event.target.value);
                setOffset(0);
              }}
            />
          </div>
          <Select
            aria-label={t("environments.statusFilter")}
            className="w-auto"
            value={status}
            onValueChange={(nextValue) => {
              setStatus(nextValue as StatusFilter);
              setOffset(0);
            }}
            options={[
              { value: "all", label: String(t("environments.all")) },
              {
                value: "available",
                label: String(t("environments.statusAvailable")),
              },
              {
                value: "stopped",
                label: String(t("environments.statusStopped")),
              },
              {
                value: "degraded",
                label: String(t("environments.statusDegraded")),
              },
            ]}
          />
        </div>
        <PaginatedResults ref={ref} height={minHeight}
          navigation={environments.first && environments.total > environments.size ? {
            ...environments.navigation,
            label: t("environments.pages"),
            previousLabel: t("environments.previous"),
            nextLabel: t("environments.next"),
          } : undefined}>
            <QueryState
              data={environments.first}
              isLoading={environments.pending}
              error={environments.error}
              errorMessage={t("environments.loadFailed")}
              isEmpty={(page) =>
                !hasFilters &&
                !visible.length &&
                page.items.length === 0 &&
                environments.offset === 0
              }
              empty={{ title: t("environments.empty") }}
              onRetry={environments.retry}
            >
              {() => (
                <>
                  <p className="text-xs text-text-muted">
                    {t("environments.shown", {
                      count: visible.length,
                    })}
                  </p>
                  {visible.length === 0 ? (
                    <Notice tone="neutral" appearance="inline" role="status">
                      {t("environments.noMatches")}
                    </Notice>
                  ) : (
                    <ResourceList asChild>
                      <ul data-page-rows>
                        {visible.map((env) => {
                          const expanded = selectedEnvId === env.id;
                          const safeUrl = externalUrl(env.url);
                          return (
                            <ResourceListRow asChild key={env.id}>
                              <li className="min-w-0">
                                <div data-page-row-size className="flex min-w-0 items-start gap-2">
                                  <Globe
                                    className="mt-1 h-4 w-4 shrink-0 text-accent"
                                    aria-hidden
                                  />
                                  <div className="min-w-0 flex-1">
                                    <ResourceListTitle
                                      asChild
                                      className="break-all"
                                    >
                                      <p>{env.name}</p>
                                    </ResourceListTitle>
                                    <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-text-secondary">
                                      <Badge
                                        appearance="dot"
                                        tone={
                                          env.status === "available"
                                            ? "success"
                                            : env.status === "degraded"
                                              ? "warning"
                                              : "muted"
                                        }
                                      >
                                        {t(
                                          "environments.status" +
                                            capitalize(env.status),
                                        )}
                                      </Badge>
                                      {env.protected && (
                                        <span>
                                          {t("environments.protected")} ·{" "}
                                          {env.required_approvals}
                                        </span>
                                      )}
                                    </div>
                                    {env.url &&
                                      (safeUrl ? (
                                        <TextLink
                                          href={safeUrl}
                                          target="_blank"
                                          rel="noopener noreferrer"
                                          className="block w-fit max-w-full truncate text-xs"
                                          title={env.url}
                                        >
                                          {env.url}
                                        </TextLink>
                                      ) : (
                                        <ResourceListDescription
                                          asChild
                                          className="block max-w-full truncate"
                                        >
                                          <span title={env.url}>{env.url}</span>
                                        </ResourceListDescription>
                                      ))}
                                  </div>
                                  <Button
                                    variant="ghost"
                                    type="button"
                                    aria-label={t("environments.deploymentsFor", {
                                      name: env.name,
                                    })}
                                    title={t("environments.deploymentsFor", {
                                      name: env.name,
                                    })}
                                    aria-expanded={expanded}
                                    aria-controls={`deployments-${env.id}`}
                                    size="icon"
                                    className="shrink-0"
                                    onClick={() =>
                                      setSelectedEnvId(expanded ? null : env.id)
                                    }
                                  >
                                    <ChevronDown
                                      className={`h-4 w-4 transition-transform ${expanded ? "rotate-180" : ""}`}
                                      aria-hidden
                                    />
                                  </Button>
                                  <Button
                                    size="icon"
                                    variant="destructive-outline"
                                    type="button"
                                    aria-label={t("environments.deleteFor", {
                                      name: env.name,
                                    })}
                                    title={t("environments.deleteFor", {
                                      name: env.name,
                                    })}
                                    className="shrink-0"
                                    onClick={() => {
                                      setPendingEnv(env);
                                      setDeleteError(null);
                                    }}
                                  >
                                    <Trash2 className="h-4 w-4" aria-hidden />
                                  </Button>
                                </div>
                                {expanded && (
                                  <ContentSection
                                    asChild
                                    dividers="start"
                                    density="compact"
                                  >
                                    <div
                                      id={`deployments-${env.id}`}
                                      className="ml-6 mt-3"
                                    >
                                      <DeploymentsSection
                                        environmentId={env.id}
                                        search={deploymentSearch}
                                        offset={deploymentOffset}
                                        onPageChange={(search, offset) =>
                                          setDeploymentPage({ environmentId: env.id, search, offset })
                                        }
                                        acceptsPublication={
                                          env.purpose === "stand" &&
                                          !!Object.keys(
                                            env.kubernetes_target
                                              ?.publication_images ?? {},
                                          ).length
                                        }
                                      />
                                    </div>
                                  </ContentSection>
                                )}
                              </li>
                            </ResourceListRow>
                          );
                        })}
                      </ul>
                    </ResourceList>
                  )}
                </>
              )}
            </QueryState>
        </PaginatedResults>
      </section>

      {!environments.pending &&
        !environments.error &&
        selectedEnvId &&
        !environmentOnPage &&
        (selectedResult.isError ||
          (selectedResult.isSuccess && !selectedOutsidePage)) && (
          <Notice role="alert" tone="danger" appearance="inline">
            Указанное окружение недоступно в этой CI-конфигурации.
          </Notice>
        )}
      <ConfirmDialog
        open={pendingEnv !== null}
        title={
          pendingEnv
            ? t("environments.deleteConfirmFor", { name: pendingEnv.name })
            : ""
        }
        description={t("environments.deleteWarning")}
        error={deleteError ?? undefined}
        closeOnConfirm={false}
        isPending={deleteEnv.isPending}
        onOpenChange={(open) => {
          if (open) return;
          setPendingEnv(null);
          setDeleteError(null);
        }}
        onConfirm={deleteEnvironment}
        confirmLabel={t("common.delete")}
        pendingLabel={t("common.delete")}
      />
    </div>
  );
}

export function EnvironmentStandPage() {
  const { t } = useTranslation();
  const { projectId, environmentId } = useParams();
  const [params] = useSearchParams();
  const { ref, malformed } = useNamespaceRef();
  const access = useApplicationAccess();
  const [editing, setEditing] = useState(false);
  const [page, setPage] = useState({ search: "", offset: 0 });
  const view = readProjectView(params.toString(), ref ? workspaceKey(ref) : undefined);
  const workspace = useWorkspace(view.ok && !malformed ? ref : null, view.ok ? view.project : null);
  const canManage = access?.permits([], true) === true && (!ref || workspace.data?.state === "active");
  const environment = useSelectedEnvironment(projectId, environmentId ?? null, view.ok && !malformed);
  if (!view.ok || malformed)
    return <ErrorState message="Некорректная ссылка на стенд." />;
  const returnFilters: Record<string, string> = {};
  for (const key of ["repository_id", "offset"]) {
    const value = params.get(key);
    if (value) returnFilters[key] = value;
  }
  const back = withNamespaceLocation(
    projectViewPath(
      ref ? workspaceDeliveryPath(ref, "stands", returnFilters) : `/delivery-configs/${projectId}/environments`,
      params.toString(),
      view.project,
    ),
    ref,
  );
  const stand = environment.data;
  const target = stand?.kubernetes_target;
  const url = externalUrl(stand?.url ?? null);
  return (
    <div className="min-w-0 space-y-4">
      <TextLink asChild><Link to={back}>К списку стендов</Link></TextLink>
      {environment.isPending ? <LoadingState message="Загружаем стенд…" />
        : environment.isError || !stand || stand.purpose !== "stand" ? (
          <ErrorState message="Стенд недоступен." onRetry={environment.isError ? () => void environment.refetch() : undefined} />
        ) : (
          <>
            <PageHeader title={`Стенд ${stand.name}`} actions={canManage && (
              <Button size="sm" variant="outline" onClick={() => setEditing(true)}>Настройки стенда</Button>
            )} />
            {canManage && (
              <Dialog open={editing} onOpenChange={setEditing}>
                <DialogContent>
                  <DialogTitle>Настройки стенда</DialogTitle>
                  <StandForm configurationId={projectId} stand={stand} onCancel={() => setEditing(false)}
                    onSaved={() => { setEditing(false); toast.success("Настройки стенда сохранены"); }} />
                </DialogContent>
              </Dialog>
            )}
            <dl className="grid gap-3 sm:grid-cols-2 lg:grid-cols-[minmax(0,2fr)_repeat(3,minmax(0,1fr))]">
              <DescriptionItem label="Адрес">
                {url ? (
                  <TextLink href={url} target="_blank" rel="noopener noreferrer" className="[overflow-wrap:anywhere]">
                    {stand.url}
                  </TextLink>
                ) : stand.url || "Не указан"}
              </DescriptionItem>
              <DescriptionItem label="Состояние по настройкам">
                <Badge appearance="dot" tone={stand.status === "available" ? "success" : stand.status === "degraded" ? "warning" : "muted"}>
                  {t("environments.status" + capitalize(stand.status))}
                </Badge>
              </DescriptionItem>
              <DescriptionItem label="Подтверждения выкладки">
                {stand.protected ? stand.required_approvals : "Не требуются"}
              </DescriptionItem>
              {target && <DescriptionItem label="Размещение" technical>{target.cluster} / {target.namespace}</DescriptionItem>}
            </dl>
            <DeploymentsSection
              environmentId={stand.id}
              acceptsPublication={!!Object.keys(target?.publication_images ?? {}).length}
              canManage={canManage}
              search={page.search}
              offset={page.offset}
              onPageChange={(search, offset) => setPage({ search, offset })}
            />
          </>
        )}
    </div>
  );
}

function DeploymentsSection({
  environmentId,
  acceptsPublication,
  canManage = true,
  search,
  offset,
  onPageChange,
}: {
  environmentId: string;
  acceptsPublication: boolean;
  canManage?: boolean;
  search: string;
  offset: number;
  onPageChange: (search: string, offset: number) => void;
}) {
  const { t } = useTranslation();
  const [params] = useSearchParams();
  const requestedDeployment = params.get("deployment_id");
  const selectedRowRef = useRef<HTMLLIElement>(null);
  const createDep = useCreateDeployment(environmentId);
  const recordApproval = useRecordDeploymentApproval(environmentId);
  const rollbackDeployment = useRollbackDeployment(environmentId);
  const [gitRef, setGitRef] = useState("");
  const [sourcePipeline, setSourcePipeline] = useState("");
  const [formError, setFormError] = useState<string | null>(null);
  const [action, setAction] = useState<DeploymentAction | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const { ref, minHeight, ...deployments } = useDeployments(environmentId, {
    search,
    anchor: offset,
    onOffsetChange: (next) => onPageChange(search, next),
  });
  const confirmed = useConfirmedDeployment(environmentId);
  const confirmedRelease = confirmed.isSuccess ? confirmed.data : null;
  const deploymentOnPage = deployments.items.find(
    (item) => item.id === requestedDeployment,
  );
  const selectedResult = useSelectedDeployment(
    environmentId,
    requestedDeployment,
    !deploymentOnPage,
  );
  const selectedOutsidePage =
    !deploymentOnPage && selectedResult.isSuccess ? selectedResult.data : null;
  const visible =
    selectedOutsidePage && !deployments.error
      ? [selectedOutsidePage, ...deployments.items]
      : deployments.items;
  const selectedDeployment = deploymentOnPage ?? selectedOutsidePage;
  const selectedId = selectedDeployment?.id;
  useEffect(() => {
    if (selectedId) {
      selectedRowRef.current?.focus({ preventScroll: true });
      selectedRowRef.current?.scrollIntoView({ block: "nearest" });
    }
  }, [selectedId]);
  const actionPending =
    recordApproval.isPending || rollbackDeployment.isPending;

  function createDeployment(event: React.FormEvent) {
    event.preventDefault();
    setFormError(null);
    createDep.mutate(
      {
        git_ref: gitRef.trim(),
        ...(acceptsPublication && sourcePipeline.trim()
          ? { source_pipeline_id: sourcePipeline.trim() }
          : {}),
      },
      {
        onSuccess: () => {
          setGitRef("");
          setSourcePipeline("");
          toast.success(t("deployments.created"));
        },
        onError: () => setFormError(t("deployments.createFailed")),
      },
    );
  }

  function confirmAction() {
    if (!action) return;
    setActionError(null);
    const onSuccess = () => {
      toast.success(
        t(
          action.kind === "rollback"
            ? "deployments.rollbackCreated"
            : "deployments.approvalRecorded",
        ),
      );
      setAction(null);
    };
    const onError = () => setActionError(t("deployments.actionFailed"));
    if (action.kind === "rollback")
      rollbackDeployment.mutate(
        { deploymentId: action.deployment.id },
        { onSuccess, onError },
      );
    else
      recordApproval.mutate(
        { deploymentId: action.deployment.id, decision: action.kind },
        { onSuccess, onError },
      );
  }

  return (
    <section
      aria-label={t("environments.deployments")}
      className="min-w-0 space-y-3"
    >
      <SectionHeader title={t("environments.deployments")} />
      {confirmed.isSuccess && (
        <p className="break-all text-sm text-text-muted">
          {confirmedRelease?.runtime_receipt?.receipt ? (
            <>Последняя подтверждённая версия <code>{confirmedRelease.runtime_receipt.receipt.sourceCommit}</code></>
          ) : "Подтверждённой версии пока нет."}
        </p>
      )}
      {!deployments.pending && !deployments.error && requestedDeployment && !selectedDeployment &&
        (selectedResult.isError || selectedResult.isSuccess) && (
          <Notice role="alert" tone="danger" appearance="inline">
            Указанный деплой не найден в выбранном окружении.
          </Notice>
        )}
      {canManage && <form
        onSubmit={createDeployment}
        className="flex flex-wrap items-end gap-2"
      >
        <div className="min-w-0 flex-1 sm:max-w-xs">
          <FormField
            id={`git-ref-${environmentId}`}
            label={t("deployments.gitRef")}
            required
          >
            {(attrs) => (
              <Input
                {...attrs}
                placeholder="main"
                value={gitRef}
                onChange={(event) => setGitRef(event.target.value)}
              />
            )}
          </FormField>
        </div>
        {acceptsPublication && (
          <FormField
            id={`source-pipeline-${environmentId}`}
            label="ID pipeline сборки"
          >
            {(attrs) => (
              <Input
                {...attrs}
                value={sourcePipeline}
                onChange={(event) => setSourcePipeline(event.target.value)}
              />
            )}
          </FormField>
        )}
        <Button
          type="submit"
          size="sm"

          disabled={createDep.isPending}
        >
          {t("deployments.create")}
        </Button>
      </form>}
      {formError && (
        <Notice role="alert" tone="danger" appearance="inline">
          {formError}
        </Notice>
      )}
      <SearchInput
        aria-label={t("deployments.search")}
        placeholder={t("deployments.search")}
        containerClassName="sm:max-w-xs"
        value={search}
        maxLength={200}
        onChange={(event) => onPageChange(event.target.value, 0)}
      />
      <PaginatedResults ref={ref} height={minHeight}
        navigation={deployments.first && deployments.total > deployments.size ? {
          ...deployments.navigation,
          label: t("deployments.pages"),
          previousLabel: t("deployments.previous"),
          nextLabel: t("deployments.next"),
        } : undefined}>
          <QueryState
            data={deployments.first}
            isLoading={deployments.pending}
            error={deployments.error}
            errorMessage={t("deployments.loadFailed")}
            isEmpty={(page) =>
              !search.trim() &&
              !visible.length &&
              page.items.length === 0 &&
              deployments.offset === 0
            }
            empty={{ title: t("deployments.empty") }}
            onRetry={deployments.retry}
          >
            {() => (
              <>
                {visible.length === 0 ? (
                  <Notice role="status" tone="neutral" appearance="inline">
                    {t("deployments.noMatches")}
                  </Notice>
                ) : (
                  <ResourceList asChild>
                    <ul data-page-rows>
                      {visible.map((deployment) => (
                        <ResourceListRow
                          asChild
                          key={deployment.id}
                          highlighted={deployment.id === selectedId}
                        >
                          <li
                            ref={
                              deployment.id === selectedId
                                ? selectedRowRef
                                : undefined
                            }
                            tabIndex={
                              deployment.id === selectedId ? -1 : undefined
                            }
                            aria-current={
                              deployment.id === selectedId ? "true" : undefined
                            }
                            className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs"
                          >
                            <div className="min-w-0 flex-1 basis-40">
                              <ResourceListTitle asChild>
                                <p>
                                  Деплой #{deployment.id.slice(0, 8)}
                                  {deployment.id === selectedId
                                    ? " · Выбран"
                                    : ""}
                                </p>
                              </ResourceListTitle>
                              <ResourceListTitle asChild technical>
                                <p className="break-all">{deployment.git_ref}</p>
                              </ResourceListTitle>
                              <ResourceListDescription asChild>
                                <p>
                                  {t(
                                    "deployments.status" +
                                      capitalize(deployment.status),
                                  )}{" "}
                                  · {approvalLabel(deployment, t)}
                                </p>
                              </ResourceListDescription>
                              <ResourceListDescription asChild>
                                <p>
                                  <time
                                    dateTime={deployment.created_at}
                                    title={new Date(
                                      deployment.created_at,
                                    ).toLocaleString()}
                                  >
                                    {formatDate(deployment.created_at)}
                                  </time>{" "}
                                  ·{" "}
                                  <span
                                    title={
                                      deployment.rollback_of_id ??
                                      deployment.pipeline_id ??
                                      undefined
                                    }
                                  >
                                    {traceLabel(deployment, t)}
                                  </span>
                                </p>
                              </ResourceListDescription>
                            </div>
                            {canManage && <ActionGroup align="start">
                              {deployment.approval_required &&
                                deployment.approval_state === "pending" && (
                                  <>
                                    <Button
                                      type="button"
                                      size="sm"
                                      variant="outline"
                                      aria-label={t("deployments.approveFor", {
                                        ref: deployment.git_ref,
                                      })}

                                      onClick={() => {
                                        setAction({
                                          deployment,
                                          kind: "approved",
                                        });
                                        setActionError(null);
                                      }}
                                    >
                                      {t("deployments.approve")}
                                    </Button>
                                    <Button
                                      type="button"
                                      size="sm"
                                      variant="outline"
                                      aria-label={t("deployments.rejectFor", {
                                        ref: deployment.git_ref,
                                      })}

                                      onClick={() => {
                                        setAction({
                                          deployment,
                                          kind: "rejected",
                                        });
                                        setActionError(null);
                                      }}
                                    >
                                      {t("deployments.reject")}
                                    </Button>
                                  </>
                                )}
                              {deployment.status === "success" && (
                                <Button
                                  type="button"
                                  size="sm"
                                  variant="outline"
                                  aria-label={t("deployments.rollbackFor", {
                                    ref: deployment.git_ref,
                                  })}

                                  onClick={() => {
                                    setAction({ deployment, kind: "rollback" });
                                    setActionError(null);
                                  }}
                                >
                                  <RotateCcw className="h-4 w-4" aria-hidden />
                                  {t("deployments.rollback")}
                                </Button>
                              )}
                            </ActionGroup>}
                          </li>
                        </ResourceListRow>
                      ))}
                    </ul>
                  </ResourceList>
                )}
              </>
            )}
          </QueryState>
      </PaginatedResults>
      <ConfirmDialog
        open={action !== null}
        title={
          action
            ? t("deployments.confirm" + capitalize(action.kind), {
                ref: action.deployment.git_ref,
              })
            : ""
        }
        description={t("deployments.actionWarning")}
        error={actionError ?? undefined}
        confirmLabel={
          action
            ? t(
                action.kind === "rollback"
                  ? "deployments.rollback"
                  : "deployments." +
                      (action.kind === "approved" ? "approve" : "reject"),
              )
            : ""
        }
        closeOnConfirm={false}
        isPending={actionPending}
        onOpenChange={(open) => {
          if (open) return;
          setAction(null);
          setActionError(null);
        }}
        onConfirm={confirmAction}
        pendingLabel={
          action
            ? t(
                action.kind === "rollback"
                  ? "deployments.rollback"
                  : "deployments." +
                      (action.kind === "approved" ? "approve" : "reject"),
              )
            : ""
        }
      />
    </section>
  );
}

function capitalize(value: string): string {
  return value[0].toUpperCase() + value.slice(1);
}

function formatDate(value: string): string {
  return new Date(value).toLocaleString(undefined, {
    dateStyle: "short",
    timeStyle: "short",
  });
}

function approvalLabel(
  deployment: Deployment,
  t: (key: string) => string,
): string {
  if (!deployment.approval_required)
    return t("deployments.approvalNotRequired");
  if (deployment.approval_state === "approved")
    return `${t("deployments.approved")} ${deployment.approval_count}/${deployment.required_approvals}`;
  if (deployment.approval_state === "rejected")
    return t("deployments.rejected");
  return `${t("deployments.approvalPending")} ${deployment.approval_count}/${deployment.required_approvals}`;
}

function traceLabel(
  deployment: Deployment,
  t: (key: string) => string,
): string {
  if (deployment.rollback_of_id)
    return `${t("deployments.rollbackOf")} ${deployment.rollback_of_id.slice(0, 8)}`;
  return deployment.pipeline_id
    ? `${t("deployments.pipeline")} ${deployment.pipeline_id.slice(0, 8)}`
    : "—";
}
