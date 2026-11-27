import {
  ResourceListDescription,
  Metric,
  Card,
  CardContent,
  Notice,
  SectionHeader,
  LoadingState,
  PageHeader,
  NamespaceLink as Link,
  ErrorState,
  TextLink,
} from "@pdlc/ui/ui";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/api/client";
import { useViewSearch } from "@pdlc/ui/lib";
import { transportViewSelection } from "@pdlc/ui/lib";
import type { components } from "@/api/schema";
import { ExecutionList } from "@/widgets/execution-list";

import type { ResourcePage, Runner } from "@/api/types";
export function DashboardPage() {
  const view = useViewSearch();
  const runners = useQuery({
    queryKey: ["runners", "overview"],
    queryFn: async ({ signal }) => {
      const [all, online] = await Promise.all([
        api<ResourcePage<Runner>>("/runners?limit=1", { signal }),
        api<ResourcePage<Runner>>("/runners?limit=1&status=online", { signal }),
      ]);
      return { total: all.total, online: online.total };
    },
  });
  const summary = useQuery({
    queryKey: ["workspace-summary", view],
    queryFn: ({ signal }) =>
      api<components["schemas"]["WorkspaceSummary"]>(transportViewSelection("/workspace-summary", view), {
        signal,
      }),
  });
  return (
    <div className="space-y-5">
      <PageHeader
        title="CI/CD"
        context={
          <>
            <p>Сводка по доступным пространствам.</p>
            <p className="flex flex-wrap gap-3">
              <TextLink asChild>
                <Link to="/repositories">Все репозитории</Link>
              </TextLink>
              <TextLink asChild>
                <Link to="/delivery-configs">Все CI-конфигурации</Link>
              </TextLink>
            </p>
          </>
        }
      />
      {summary.isPending ? (
        <LoadingState message="Загружаем сводку…" />
      ) : summary.isError ? (
        <ErrorState message="Сводка недоступна." />
      ) : (
        <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
          {[
            ["Пространства", summary.data.spaces],
            ["Репозитории", summary.data.repositories],
            ["CI-конфигурации", summary.data.configurations],
            ["В очереди", summary.data.queued],
            ["Выполняются", summary.data.running],
            ["С ошибкой", summary.data.failed],
          ].map(([label, count]) => (
            <Metric key={label} label={label} value={count} />
          ))}
        </div>
      )}
      <Card asChild>
        <section>
          <CardContent>
            <TextLink asChild>
              <Link to="/runners" className="font-semibold">
                Исполнители CI
              </Link>
            </TextLink>
            {runners.isError ? (
              <Notice tone="danger" appearance="inline">
                Состояние исполнителей недоступно.
              </Notice>
            ) : runners.isPending ? (
              <LoadingState message="Загружаем исполнителей…" />
            ) : (
              <ResourceListDescription asChild>
                <p>
                  Онлайн: {runners.data.online} / {runners.data.total}
              </p>
              </ResourceListDescription>
            )}
          </CardContent>
        </section>
      </Card>
      <SectionHeader title="Пайплайны" />
      <ExecutionList />
    </div>
  );
}
