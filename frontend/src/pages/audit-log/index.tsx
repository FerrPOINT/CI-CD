import { useCallback, useEffect, useLayoutEffect, useRef, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { useSearchParams } from "react-router";
import { History, Search } from "lucide-react";

import { listAuditLog } from "@/api/hooks";
import { useOffsetResults } from "@/shared/lib/offset-results";
import { QueryState } from "@/shared/ui/query-state";
import {
  ResourceListDescription,
  ResourceListTitle,
  DescriptionItem,
  AdaptivePageNavigation,
  PageHeader,
  Select,
  InitialsAvatar as UserAvatar,
  Button,
  Card,
  Label,
  ResourceList,
  ResourceListRow,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  SearchInput,
  EmptyState,
} from "@pdlc/ui/ui";

export function AuditLogPage() {
  const { t, i18n } = useTranslation();
  const [searchParams, setSearchParams] = useSearchParams();
  const rawOffset = Number(searchParams.get("offset"));
  const anchor =
    Number.isSafeInteger(rawOffset) &&
    rawOffset >= 0 &&
    rawOffset <= 2_147_483_647
      ? rawOffset
      : 0;
  const action = searchParams.get("action")?.trim() ?? "";
  const query = searchParams.get("q")?.trim() ?? "";
  const [searchDraft, setSearchDraft] = useState(query);
  const changingFilters = useRef(false);
  useLayoutEffect(() => {
    changingFilters.current = false;
  }, [searchParams]);
  const changeOffset = useCallback((offset: number, replace = false) => {
    if (changingFilters.current) return;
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
  const { ref, minHeight, ...audit } = useOffsetResults({
    key: ["audit-log", action, query],
    anchor,
    rowHeight: 62,
    measureRows: true,
    load: (limit, offset, signal) =>
      listAuditLog({ limit, offset, action, q: query }, signal),
    onOffsetChange: changeOffset,
  });
  const actions = audit.first?.actions ?? [];
  const actionOptions =
    action && !actions.includes(action) ? [action, ...actions] : actions;
  useEffect(() => {
    if (!audit.first || audit.navigation.mobile) return;
    const lastOffset =
      Math.max(0, Math.ceil(audit.total / audit.size) - 1) * audit.size;
    if (audit.offset > lastOffset) changeOffset(lastOffset, true);
  }, [
    audit.first,
    audit.navigation.mobile,
    audit.offset,
    audit.size,
    audit.total,
    changeOffset,
  ]);
  const hasFilters = Boolean(action || query);
  const timeFormatter = new Intl.DateTimeFormat(i18n.language, {
    dateStyle: "short",
    timeStyle: "short",
  });

  useEffect(() => setSearchDraft(query), [query]);



  function changeFilter(name: "action" | "q", value: string) {
    const next = new URLSearchParams(searchParams);
    if (value) next.set(name, value);
    else next.delete(name);
    next.delete("offset");
    if (next.toString() === searchParams.toString()) return;
    changingFilters.current = true;
    setSearchParams(next, { replace: true });
  }

  function submitSearch(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    changeFilter("q", searchDraft.trim());
  }

  function clearSearch() {
    setSearchDraft("");
    changeFilter("q", "");
  }

  return (
    <div className="space-y-4">
      <PageHeader
        title={t("auditLog.title")}
        leading={
          <>
            <History className="h-5 w-5 text-accent" aria-hidden />
          </>
        }
      />

      <div className="grid gap-2 lg:grid-cols-[minmax(18rem,1fr)_minmax(12rem,18rem)]">
        <form
          onSubmit={submitSearch}
          role="search"
          className="flex min-w-0 gap-2"
        >
          <div className="min-w-0 flex-1">
            <SearchInput
              aria-label={t("auditLog.search")}
              placeholder={t("auditLog.search")}
              maxLength={128}
              value={searchDraft}
              onChange={(event) => setSearchDraft(event.target.value)}
              clear={
                searchDraft || query
                  ? {
                      label: t("auditLog.clearSearch"),
                      onClear: clearSearch,
                    }
                  : undefined
              }
            />
          </div>
          <Button
            type="submit"
            size="sm"

            disabled={searchDraft.trim() === query}
          >
            <Search className="h-4 w-4" aria-hidden />
            {t("auditLog.searchButton")}
          </Button>
        </form>
        <div>
          <Label htmlFor="audit-action" className="sr-only">
            {t("auditLog.actionFilter")}
          </Label>
          <Select
            id="audit-action"
            value={action}
            onValueChange={(nextValue) => changeFilter("action", nextValue)}
            className="w-full min-w-0"
            options={[
              { value: "", label: String(t("auditLog.allActions")) },
              ...(actionOptions.map((value) => ({
                value: String(value),
                label: String(
                  t(`auditLog.actions.${value}`, {
                    defaultValue: value,
                  }),
                ),
              })) ?? []),
            ]}
          />
        </div>
      </div>
      <div ref={ref} className="flex flex-col" style={{ height: minHeight }}>
        <QueryState
          data={audit.first}
          isLoading={audit.pending}
          error={audit.error}
          errorMessage={t("auditLog.loadFailed")}
          onRetry={audit.retry}
          isEmpty={(result) => result.total === 0 && !hasFilters}
          empty={{ title: t("auditLog.empty") }}
        >
          {(result) => {
            const firstItem = result.total === 0 ? 0 : result.offset + 1;
            const lastItem = result.offset + audit.items.length;
            return (
              <section
                aria-label={t("auditLog.title")}
                aria-busy={audit.navigation.pending}
                className="flex min-h-0 grow flex-col gap-3"
              >
                <p
                  className="flex shrink-0 flex-wrap gap-2 text-xs text-text-muted"
                  aria-live="polite"
                >
                  <span>
                    {t("auditLog.shown", {
                      from: firstItem,
                      to: lastItem,
                      total: result.total,
                    })}
                  </span>
                  {audit.navigation.pending && (
                    <span>{t("common.loading")}</span>
                  )}
                </p>

                <div
                  data-page-viewport
                  className={
                    audit.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"
                  }
                >
                  {result.total === 0 ? (
                    <div role="status">
                      <EmptyState message={t("auditLog.noMatches")} />
                    </div>
                  ) : audit.navigation.mobile ? (
                    <ResourceList asChild>
                      <ul>
                        {audit.items.map((event) => (
                          <ResourceListRow asChild key={event.id}>
                            <li className="min-w-0 space-y-2 text-sm">
                              <div className="flex min-w-0 items-start justify-between gap-3">
                                <ResourceListTitle
                                  asChild
                                  className="min-w-0 break-words"
                                >
                                  <span>
                                    {t(`auditLog.actions.${event.action}`, {
                                      defaultValue: event.action,
                                    })}
                                  </span>
                                </ResourceListTitle>
                                <time
                                  className="shrink-0 text-xs text-text-muted"
                                  dateTime={event.created_at}
                                  title={event.created_at}
                                >
                                  {timeFormatter.format(
                                    new Date(event.created_at),
                                  )}
                                </time>
                              </div>
                              <dl className="min-w-0 space-y-1">
                                <DescriptionItem
                                  label={<>{t("auditLog.resource")}</>}
                                  layout="inline"
                                >
                                  {t(
                                    `auditLog.resources.${event.resource_type}`,
                                    { defaultValue: event.resource_type },
                                  )}
                                  {event.resource_id && (
                                    <ResourceListDescription asChild technical>
                                      <span className="ml-2">
                                        {event.resource_id.slice(0, 8)}
                                      </span>
                                    </ResourceListDescription>
                                  )}
                                </DescriptionItem>
                                <DescriptionItem
                                  label={<>{t("auditLog.actor")}</>}
                                  layout="inline"
                                >
                                  {event.actor || "—"}
                                </DescriptionItem>
                              </dl>
                            </li>
                          </ResourceListRow>
                        ))}
                      </ul>
                    </ResourceList>
                  ) : (
                    <Card className="overflow-hidden">
                      <Table>
                        <TableHeader>
                          <TableRow>
                            <TableHead>{t("auditLog.action")}</TableHead>
                            <TableHead>{t("auditLog.resource")}</TableHead>
                            <TableHead>{t("auditLog.actor")}</TableHead>
                            <TableHead>{t("auditLog.time")}</TableHead>
                          </TableRow>
                        </TableHeader>
                        <TableBody data-page-rows>
                          {audit.items.map((event) => (
                            <TableRow key={event.id}>
                              <TableCell size="sm">
                                {t(`auditLog.actions.${event.action}`, {
                                  defaultValue: event.action,
                                })}
                              </TableCell>
                              <TableCell size="sm">
                                <span className="text-text-muted">
                                  {t(
                                    `auditLog.resources.${event.resource_type}`,
                                    { defaultValue: event.resource_type },
                                  )}
                                </span>
                                {event.resource_id && (
                                  <ResourceListDescription asChild technical>
                                    <span className="ml-2">
                                      {event.resource_id.slice(0, 8)}
                                    </span>
                                  </ResourceListDescription>
                                )}
                              </TableCell>
                              <TableCell className="text-text-muted" size="sm">
                                {event.actor ? (
                                  <span className="inline-flex min-w-0 items-center gap-1.5">
                                    <UserAvatar name={event.actor} size="xs" />
                                    <span className="min-w-0 break-all">
                                      {event.actor}
                                    </span>
                                  </span>
                                ) : (
                                  "—"
                                )}
                              </TableCell>
                              <TableCell className="text-text-muted" size="sm">
                                <time
                                  dateTime={event.created_at}
                                  title={event.created_at}
                                >
                                  {timeFormatter.format(
                                    new Date(event.created_at),
                                  )}
                                </time>
                              </TableCell>
                            </TableRow>
                          ))}
                        </TableBody>
                      </Table>
                    </Card>
                  )}
                </div>

                {result.total > 0 && (
                  <AdaptivePageNavigation
                    className="shrink-0"
                    {...audit.navigation}
                    label={t("auditLog.pages")}
                    previousLabel={t("auditLog.previous")}
                    nextLabel={t("auditLog.next")}
                    compact
                    numbered
                  />
                )}
              </section>
            );
          }}
        </QueryState>
      </div>
    </div>
  );
}
