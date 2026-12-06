import {
  Card,
  Metric,
  Notice,
  PageHeader,
  NamespaceLink as Link,
  TextLink,
} from "@pdlc/ui/ui";
import type { ComponentProps } from "react";
import { useApplicationAccess } from "@pdlc/ui/auth";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/api/client";
import { useViewSearch } from "@pdlc/ui/lib";
import { transportViewSelection } from "@pdlc/ui/lib";
import type { components } from "@/api/schema";
import { useRunnerSummary } from "@/features/runner-inventory";
import { ExecutionList } from "@/widgets/execution-list";

export function DashboardPage() {
  const view = useViewSearch();
  const canManageRunners = useApplicationAccess()?.permits([], true) === true;
  const runners = useRunnerSummary(canManageRunners);
  const summary = useQuery({
    queryKey: ["workspace-summary", view],
    queryFn: ({ signal }) =>
      api<components["schemas"]["WorkspaceSummary"]>(transportViewSelection("/workspace-summary", view), {
        signal,
      }),
  });
  const counts = summary.isError ? undefined : summary.data;
  return (
    <div className="space-y-4">
      <PageHeader title="CI/CD" />
      <div className="grid gap-4 lg:grid-cols-2">
        <section aria-labelledby="dashboard-resources" className="min-w-0 space-y-2">
          <h2 id="dashboard-resources" className="text-sm font-semibold">Ресурсы</h2>
          {summary.isError ? (
            <Notice role="alert" tone="danger" appearance="inline">Сводка недоступна.</Notice>
          ) : counts ? (
            <div className="grid grid-cols-3 gap-2">
              <DashboardMetric value={counts.spaces}
                label={<TextLink asChild><Link to="/spaces">Пространства</Link></TextLink>} />
              <DashboardMetric value={counts.repositories}
                label={<TextLink asChild><Link to="/repositories">Репозитории</Link></TextLink>} />
              <DashboardMetric label="CI-конфигурации" value={counts.configurations} />
            </div>
          ) : <p role="status" className="py-1 text-sm text-text-muted">Загружаем сводку…</p>}
        </section>
        {(counts || canManageRunners) && (
          <section aria-labelledby="dashboard-ci-status" className="min-w-0 space-y-2">
            <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1 text-sm">
              <h2 id="dashboard-ci-status" className="font-semibold">Состояние CI</h2>
              {canManageRunners && (
                <div className="flex flex-wrap items-baseline gap-x-2 text-text-muted">
                  <TextLink asChild><Link to="/runners">Исполнители онлайн</Link></TextLink>
                  <span className="tabular-nums">{runners.isError ? "Нет данных" : runners.data
                    ? `${runners.data.online} / ${runners.data.total}` : "…"}</span>
                </div>
              )}
            </div>
            {counts && (
              <div className="grid grid-cols-3 gap-2">
                <DashboardMetric value={counts.queued}
                  label={<TextLink asChild><Link to="/?status=queued">В очереди</Link></TextLink>} />
                <DashboardMetric value={counts.running}
                  label={<TextLink asChild><Link to="/?status=running">Выполняются</Link></TextLink>} />
                <DashboardMetric value={counts.failed} tone={counts.failed ? "danger" : "default"}
                  label={<TextLink asChild><Link to="/?status=failed">С ошибкой</Link></TextLink>} />
              </div>
            )}
          </section>
        )}
      </div>
      <ExecutionList />
    </div>
  );
}

function DashboardMetric(props: Pick<ComponentProps<typeof Metric>, "label" | "value" | "tone">) {
  return (
    <Card asChild>
      <Metric {...props} appearance="compact" className="px-2 py-1.5" />
    </Card>
  );
}
