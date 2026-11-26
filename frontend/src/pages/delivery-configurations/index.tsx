import { useState } from "react";
import {
  ResourceListDescription,
  PageNavigation,
  PageHeader,
  Input,
  NamespaceLink as Link,
  ResourceList,
  ResourceListRow,
  LoadingState,
  ErrorState,
  TextLink,
} from "@pdlc/ui/ui";
import { useViewSearch } from "@pdlc/ui/lib";
import { useConfigurations } from "@/api/delivery-configurations";
export function DeliveryConfigurationsPage() {
  const view = useViewSearch();
  const [page, setPage] = useState({ view, offset: 0 });
  const offset = page.view === view ? page.offset : 0;
  const setOffset = (offset: number) => setPage({ view, offset });
  const [search, setSearch] = useState("");
  const configs = useConfigurations(undefined, offset, search, view);
  return (
    <div className="space-y-5">
      <PageHeader title="Непривязанные CI-конфигурации" />
      <p className="text-text-muted">
        Существующие настройки и история сохранены. Подключите конфигурацию на
        странице нужного репозитория.
      </p>
      <Input
        className="max-w-md"
        aria-label="Поиск конфигураций"
        placeholder="Поиск конфигураций…"
        value={search}
        onChange={(event) => {
          setSearch(event.target.value);
          setOffset(0);
        }}
      />
      {configs.isPending ? (
        <LoadingState message="Загружаем конфигурации…" />
      ) : configs.isError ? (
        <ErrorState message="Конфигурации недоступны." />
      ) : (
        <ResourceList asChild variant="bordered" density="comfortable">
          <ul>
            {configs.data.items.map((config) => (
              <ResourceListRow asChild key={config.id}>
                <li>
                  <TextLink asChild>
                    <Link to={`/delivery-configs/${config.id}/pipelines`}>
                      {config.name}
                    </Link>
                  </TextLink>
                  <ResourceListDescription asChild technical>
                    <p className="break-all">
                    {config.repository_url}
                  </p>
                  </ResourceListDescription>
                </li>
              </ResourceListRow>
            ))}
            {!configs.data.total && (
              <ResourceListRow asChild>
                <li className="text-text-muted">
                  Все конфигурации подключены.
                </li>
              </ResourceListRow>
            )}
          </ul>
        </ResourceList>
      )}
      <PageNavigation
        page={Math.ceil(offset / 50) + 1}
        hasNext={!!configs.data && offset + 50 < configs.data.total}
        onPageChange={(nextPage) =>
          setOffset(
            nextPage < Math.ceil(offset / 50) + 1
              ? Math.max(0, offset - 50)
              : offset + 50,
          )
        }
        label="Страницы конфигураций поставки"
        previousLabel="Назад"
        nextLabel="Далее"
      />
    </div>
  );
}
