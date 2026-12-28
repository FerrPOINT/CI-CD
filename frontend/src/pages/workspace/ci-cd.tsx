import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useSearchParams } from "react-router";
import { useApplicationAccess } from "@pdlc/ui/auth";
import {
  Badge,
  Button,
  Dialog,
  DialogContent,
  DialogTitle,
  EmptyState,
  ErrorState,
  LoadingState,
  PaginatedResults,
  NamespaceLink as Link,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  SectionHeader,
  SectionNavigation,
  SectionNavigationItem,
  TextLink,
  toast,
} from "@pdlc/ui/ui";
import { type NamespaceLocation, transportViewSelection, withNamespaceLocation } from "@pdlc/ui/lib";
import { api } from "@/api/client";
import { standListKey } from "@/api/execution-cache";
import type { components } from "@/api/schema";
import { deliveryTabs, standPath, workspaceDeliveryPath, workspaceKey } from "@/api/workspaces";
import { DevelopmentWorkspacesPage } from "@/features/development-workspaces";
import { StandForm } from "@/pages/environments/stand-form";
import { externalUrl } from "@/shared/lib/external-url";
import { useOffsetResults } from "@/shared/lib/offset-results";
import { projectViewPath } from "@/shared/lib/project-view";
import { ExecutionList } from "@/widgets/execution-list";
import { ResourceChoice } from "@/widgets/execution-filters";

type Props = { namespace: NamespaceLocation; view: string; project: string | null; writable?: boolean };

export function WorkspaceDelivery({ namespace, view, project, writable }: Props) {
  const [params] = useSearchParams();
  const tab = params.get("tab") ?? "pipelines";
  const repository = params.get("repository_id");
  const href = (target: typeof deliveryTabs[number][0], filters?: Record<string, string>) =>
    withNamespaceLocation(projectViewPath(workspaceDeliveryPath(namespace, target, {
      ...(repository ? { repository_id: repository } : {}),
      ...filters,
    }), params.toString(), project), namespace);
  return (
    <div className="space-y-4">
      <SectionNavigation aria-label="Разделы CI/CD">
        {deliveryTabs.map(([key, label]) => (
          <SectionNavigationItem key={key} asChild active={key === tab}>
            <Link to={href(key)}>{label}</Link>
          </SectionNavigationItem>
        ))}
      </SectionNavigation>
      {tab === "pipelines" ? (
        <ExecutionList namespace={namespace} projectView={view} project={project} projectPipelines />
      ) : tab === "development-workspaces" ? (
        <DevelopmentWorkspacesPage namespace={namespace} projectView={view} />
      ) : tab === "deployments" ? (
        <ExecutionList key="deployment-history" namespace={namespace} deployment projectView={view} project={project} />
      ) : tab === "stands" ? (
        <StandList namespace={namespace} view={view} repository={repository} project={project} writable={writable} />
      ) : <ErrorState message="Раздел CI/CD не найден." />}
    </div>
  );
}

function StandList({ namespace, view, repository, project, writable }: {
  namespace: NamespaceLocation;
  view: string;
  repository: string | null;
  project: string | null;
  writable?: boolean;
}) {
  const { t } = useTranslation();
  const [params, setParams] = useSearchParams();
  const navigate = useNavigate();
  const access = useApplicationAccess();
  const canManage = writable && access?.permits([], true) === true;
  const [adding, setAdding] = useState(false);
  const [configuration, setConfiguration] = useState("");
  const offset = Number(params.get("offset"));
  const space = workspaceKey(namespace);
  const { ref: listRef, ...list } = useOffsetResults({
    key: [...standListKey, space, view, repository],
    anchor: Number.isSafeInteger(offset) ? Math.max(0, offset) : 0,
    rowHeight: 52,
    load: (limit, at, signal) => {
      const filters = new URLSearchParams({ limit: String(limit), offset: String(at) });
      if (repository) filters.set("repository_id", repository);
      return api<components["schemas"]["WorkspaceStandPage"]>(
        transportViewSelection(`/workspace-spaces/${space}/stands?${filters}`, view), { signal },
      );
    },
    isActive: (row) => row.latest_status === "pending" || row.latest_status === "running",
    onOffsetChange: (at, replace) => setParams((current) => {
      const next = new URLSearchParams(current);
      if (at) next.set("offset", String(at));
      else next.delete("offset");
      return next;
    }, { replace }),
  });
  const returnParams = new URLSearchParams();
  if (repository) returnParams.set("repository_id", repository);
  if (offset > 0) returnParams.set("offset", String(offset));
  const detailsHref = (configuration: string, id: string) =>
    withNamespaceLocation(projectViewPath(`${standPath(configuration, id)}?${returnParams}`, params.toString(), project), namespace);
  return (
    <section className="space-y-4" aria-label="Стенды" aria-busy={list.navigation.pending || undefined}>
      <SectionHeader title={list.first ? `Стенды (${list.total})` : "Стенды"} actions={<>
        <div className="w-56 max-w-full">
          <ResourceChoice kind="repository" namespace={namespace} view={view} value={repository ?? ""} onChange={(id) => {
            setParams((current) => {
              const next = new URLSearchParams(current);
              if (id) next.set("repository_id", id);
              else next.delete("repository_id");
              next.delete("offset");
              return next;
            });
          }} />
        </div>
        {canManage && <Button size="sm" onClick={() => { setConfiguration(""); setAdding(true); }}>Создать стенд</Button>}
      </>} />
      {canManage && (
        <Dialog open={adding} onOpenChange={setAdding}>
          <DialogContent>
            <DialogTitle>Создать стенд</DialogTitle>
            <StandForm configurationId={configuration}
              configurationChoice={<ResourceChoice kind="configuration" namespace={namespace} view={view}
                repositoryId={repository ?? undefined} allowEmpty={false} value={configuration} onChange={setConfiguration} />}
              onCancel={() => setAdding(false)}
              onSaved={(stand) => {
                toast.success("Стенд создан");
                void navigate(detailsHref(stand.project_id, stand.id));
              }}
            />
          </DialogContent>
        </Dialog>
      )}
      <PaginatedResults ref={listRef} height={list.minHeight}
        navigation={list.first && list.total > list.size ? {
          ...list.navigation, label: "Страницы стендов",
        } : undefined}>
            {list.pending ? <LoadingState message="Загружаем стенды…" />
              : list.unavailable ? <ErrorState message="Не удалось загрузить стенды." onRetry={list.retry} />
                : !list.items.length ? <EmptyState message="Стендов пока нет." />
                  : <Table aria-label="Стенды и последние выкладки" className="w-full min-w-[42rem] table-fixed [--base-control-padding-block:0.375rem]">
                    <TableHeader>
                      <TableRow>
                        <TableHead scope="col" className="w-[23%]">Стенд</TableHead>
                        <TableHead scope="col" className="w-[29%]">Репозиторий</TableHead>
                        <TableHead scope="col" className="w-[11%]">Адрес</TableHead>
                        <TableHead scope="col" className="w-[20%]">Последняя попытка</TableHead>
                        <TableHead scope="col" className="w-[17%]">Подтверждённая версия</TableHead>
                      </TableRow>
                    </TableHeader>
                    <TableBody data-page-rows>
                      {list.items.map((stand) => {
                        const url = externalUrl(stand.url ?? null);
                        return (
                          <TableRow key={stand.id}>
                            <TableCell>
                              <TextLink asChild>
                                <Link to={detailsHref(stand.configuration_id, stand.target_id)} className="block truncate font-medium"
                                  title={stand.name} aria-label={`Стенд ${stand.name} · ${stand.repository_name}`}>
                                  {stand.name}
                                </Link>
                              </TextLink>
                            </TableCell>
                            <TableCell>
                              <span className="block truncate font-medium" title={stand.repository_name}>{stand.repository_name}{stand.repository_count > 1 ? ` +${stand.repository_count - 1}` : ""}</span>
                              <p className="truncate text-sm text-text-muted" title={stand.configuration_name}>{stand.configuration_name}</p>
                            </TableCell>
                            <TableCell>
                              {url ? <TextLink href={url} target="_blank" rel="noopener noreferrer" title={stand.url ?? undefined}
                                aria-label={`Открыть адрес стенда ${stand.name} · ${stand.repository_name}`}>Открыть</TextLink>
                                : <span className="text-text-muted">Не указан</span>}
                            </TableCell>
                            <TableCell>
                              {stand.latest_status && stand.latest_at ? (
                                <>
                                  <Badge appearance="dot" tone={stand.latest_status === "failed" ? "danger" : stand.latest_status === "success" ? "success" : "muted"}>
                                    {t(`deployments.status${stand.latest_status[0].toUpperCase()}${stand.latest_status.slice(1)}`, { defaultValue: stand.latest_status })}
                                  </Badge>
                                  {stand.repository_count > 1 && <span className="block truncate text-xs text-text-muted" title={stand.latest_repository_name ?? undefined}>{stand.latest_repository_name}</span>}
                                  <time className="block whitespace-nowrap text-sm text-text-muted" dateTime={stand.latest_at}>{formatRunDate(stand.latest_at)}</time>
                                </>
                              ) : <span className="text-text-muted">Выкладок пока нет</span>}
                            </TableCell>
                            <TableCell>
                              {stand.confirmed_commit ? (
                                <>
                                  {stand.repository_count > 1 && <span className="block truncate text-xs text-text-muted" title={stand.confirmed_repository_name ?? undefined}>{stand.confirmed_repository_name}</span>}
                                  <code title={stand.confirmed_commit}>{stand.confirmed_commit.slice(0, 12)}</code>
                                  {stand.confirmed_at && <p className="text-sm text-text-muted"><time dateTime={stand.confirmed_at}>{formatRunDate(stand.confirmed_at)}</time></p>}
                                </>
                              ) : <span className="text-text-muted">Нет подтверждения</span>}
                            </TableCell>
                          </TableRow>
                        );
                      })}
                    </TableBody>
                  </Table>}
      </PaginatedResults>
    </section>
  );
}

const runDateFormat = new Intl.DateTimeFormat("ru", { dateStyle: "medium", timeStyle: "short" });
const formatRunDate = (date: string) => runDateFormat.format(new Date(date));
