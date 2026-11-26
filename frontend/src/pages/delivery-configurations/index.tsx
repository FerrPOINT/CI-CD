import { useState } from "react";
import {
  ResourceListDescription,
  AdaptivePageNavigation,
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
import { configurationKeys, listConfigurations } from "@/api/delivery-configurations";
import { useOffsetResults } from "@/shared/lib/offset-results";
export function DeliveryConfigurationsPage() {
  const view = useViewSearch();
  const [page, setPage] = useState({ view, offset: 0 });
  const offset = page.view === view ? page.offset : 0;
  const setOffset = (offset: number) => setPage({ view, offset });
  const [search, setSearch] = useState("");
  const { ref: listRef, minHeight, ...configs } = useOffsetResults({
    key: [...configurationKeys.lists, undefined, search, view],
    anchor: offset,
    rowHeight: 72,
    onOffsetChange: setOffset,
    load: (limit, offset, signal) =>
      listConfigurations(undefined, limit, offset, search, view, signal),
  });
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
      <div
        ref={listRef}
        className="flex flex-col"
        style={{ minHeight }}
      >
        {configs.pending ? (
          <LoadingState message="Загружаем конфигурации…" />
        ) : configs.unavailable ? (
          <ErrorState
            message="Конфигурации недоступны."
            onRetry={configs.retry}
          />
        ) : (
          <ResourceList asChild variant="bordered" density="comfortable">
            <ul>
              {configs.items.map((config) => (
                <ResourceListRow asChild key={config.id}>
                  <li>
                    <TextLink asChild>
                      <Link to={`/delivery-configs/${config.id}/pipelines`}>
                        {config.name}
                      </Link>
                    </TextLink>
                    <ResourceListDescription asChild technical>
                      <p className="break-all">{config.repository_url}</p>
                    </ResourceListDescription>
                  </li>
                </ResourceListRow>
              ))}
              {!configs.total && (
                <ResourceListRow asChild>
                  <li className="text-text-muted">
                    Все конфигурации подключены.
                  </li>
                </ResourceListRow>
              )}
            </ul>
          </ResourceList>
        )}
        <AdaptivePageNavigation
          {...configs.navigation}
          className="mt-auto"
          hideSinglePage
          label="Страницы конфигураций поставки"
          previousLabel="Назад"
          nextLabel="Далее"
        />
      </div>
    </div>
  );
}
