import { useOffsetResults } from "@/shared/lib/offset-results";
import {
  ActionGroup,
  EmptyState,
  ResourceListDescription,
  ResourceListTitle,
  AdaptivePageNavigation,
  CardContent,
} from "@pdlc/ui/ui";
import { FormField } from "@pdlc/ui/ui";
import { Notice, Badge, PageHeader, SectionHeader } from "@pdlc/ui/ui";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useParams, useSearchParams } from "react-router";
import {
  listWebhooks,
  useCreateWebhook,
  useDeleteWebhook,
  listOutboxDeliveries,
  useProjectDeliveryChanges,
  useOutboxDelivery,
  useRequeueOutboxDelivery,
  useNotifications,
  useNotificationEvents,
  useSaveNotifications,
} from "@/api/hooks";
import {
  Select,
  Card,
  ResourceList,
  ResourceListRow,
  Button,
  Input,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  toast,
  ConfirmDialog,
} from "@pdlc/ui/ui";

import { RotateCcw, Webhook, Plus, Trash2, X } from "lucide-react";

import { QueryState } from "@/shared/ui/query-state";
import { ForbiddenState } from "@/shared/ui/forbidden-state";
import { ApiError } from "@/api/client";
import type {
  NotificationConfig,
  NotificationEvent,
  NotificationInput,
  OutboxDelivery,
  Webhook as WebhookType,
} from "@/api/types";

const deliveryStatuses = [
  "pending",
  "retry_scheduled",
  "delivered",
  "failed",
] as const;
const deliveryChannels = ["webhook", "notification", "sse"] as const;
type DeliveryStatusFilter = (typeof deliveryStatuses)[number] | "all";
type DeliveryChannelFilter = (typeof deliveryChannels)[number] | "all";

export function WebhooksPage() {
  const { t } = useTranslation();
  const { projectId } = useParams();
  const [searchParams, setSearchParams] = useSearchParams();
  const viewParam = searchParams.get("view");
  const view =
    viewParam === "deliveries" || viewParam === "notifications" || viewParam === "notification-channels"
      ? viewParam
      : "webhooks";
  const rawWebhookOffset = Number(searchParams.get("webhook_offset"));
  const webhookOffset =
    Number.isSafeInteger(rawWebhookOffset) && rawWebhookOffset >= 0 ? rawWebhookOffset : 0;
  const setWebhookOffset = useCallback((offset: number, replace = false) => {
    setSearchParams((current) => {
      const next = new URLSearchParams(current);
      if (offset) next.set("webhook_offset", String(offset));
      else next.delete("webhook_offset");
      return next;
    }, { replace });
  }, [setSearchParams]);
  const { ref: webhookListRef, minHeight: webhookListHeight, ...webhooksQuery } = useOffsetResults({
    key: ["webhooks", projectId],
    anchor: webhookOffset,
    enabled: Boolean(projectId) && view === "webhooks",
    rowHeight: 66,
    rowLimit: 200,
    load: (limit, offset, signal) => listWebhooks(projectId!, limit, offset, signal),
    onOffsetChange: setWebhookOffset,
  });
  const createWebhook = useCreateWebhook(projectId);
  const deleteWebhook = useDeleteWebhook();
  const [showForm, setShowForm] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<WebhookType | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [form, setForm] = useState({
    url: "",
    events: "pipeline.started, pipeline.finished",
  });

  function changeView(next: string) {
    const params = new URLSearchParams(searchParams);
    if (next === "webhooks") params.delete("view");
    else params.set("view", next);
    setSearchParams(params, { replace: true });
  }

  function handleSubmit(e: React.FormEvent) {
    e.preventDefault();
    createWebhook.mutate(
      {
        url: form.url,
        events: form.events
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean),
      },
      {
        onSuccess: () => {
          setWebhookOffset(0);
          setShowForm(false);
          setForm({ url: "", events: "pipeline.started, pipeline.finished" });
          toast.success(t("webhooks.created"));
        },
        onError: (err) => toast.error(err.message),
      },
    );
  }

  function handleDelete(w: WebhookType) {
    setDeleteError(null);
    setPendingDelete(w);
  }

  return (
    <div className="space-y-4">
      <PageHeader
        title={t("webhooks.pageTitle")}
        leading={<Webhook className="h-5 w-5 text-accent" />}
      />
      <Tabs value={view} onValueChange={changeView}>
        <TabsList className="grid h-auto w-full max-w-3xl grid-cols-2 sm:grid-cols-4">
          <TabsTrigger value="webhooks" className="min-w-0 whitespace-normal">
            {t("webhooks.title")}
          </TabsTrigger>
          <TabsTrigger value="deliveries" className="min-w-0 whitespace-normal">
            {t("deliveries.title")}
          </TabsTrigger>
          <TabsTrigger
            value="notifications"
            className="min-w-0 whitespace-normal"
          >
            {t("notifications.title")}
          </TabsTrigger>
          <TabsTrigger value="notification-channels" className="min-w-0 whitespace-normal">
            {t("notifications.capabilityTitle")}
          </TabsTrigger>
        </TabsList>

        <TabsContent value="webhooks" className="mt-4 space-y-4">
          <div className="flex justify-end">
            <Button
              type="button"
              size="sm"

              onClick={() => setShowForm((v) => !v)}
            >
              <Plus className="h-4 w-4" />
              {t("webhooks.create")}
            </Button>
          </div>
          {showForm && (
            <Card>
              <CardContent>
                <form onSubmit={handleSubmit} className="grid gap-3">
                  <FormField id="wh-url" label={t("webhooks.url")} required>
                    {(attrs) => (
                      <Input
                        {...attrs}

                        placeholder="https://example.com/hook"
                        value={form.url}
                        onChange={(e) =>
                          setForm({ ...form, url: e.target.value })
                        }
                      />
                    )}
                  </FormField>
                  <FormField id="wh-events" label={t("webhooks.events")}>
                    {(attrs) => (
                      <Input
                        {...attrs}

                        placeholder="pipeline.started, pipeline.finished"
                        value={form.events}
                        onChange={(e) =>
                          setForm({ ...form, events: e.target.value })
                        }
                      />
                    )}
                  </FormField>
                  <ActionGroup align="start">
                    <Button
                      type="submit"

                      disabled={createWebhook.isPending}
                    >
                      {t("webhooks.create")}
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"

                      onClick={() => setShowForm(false)}
                    >
                      {t("common.cancel")}
                    </Button>
                  </ActionGroup>
                </form>
              </CardContent>
            </Card>
          )}

          <section ref={webhookListRef} className="flex flex-col gap-4"
            style={{ height: webhookListHeight }}>
          <div data-page-viewport className={webhooksQuery.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}>
          <QueryState
            data={webhooksQuery.items}
            isLoading={webhooksQuery.pending}
            error={webhooksQuery.error}
            errorMessage={t("webhooks.loadFailed")}
            onRetry={webhooksQuery.retry}
            isEmpty={(list) => list.length === 0}
            empty={{ title: t("webhooks.empty") }}
          >
            {(webhooks) => (
              <Card className="overflow-hidden">
                <ResourceList asChild>
                  <div data-page-rows className="md:hidden">
                    {webhooks.map((w) => (
                      <ResourceListRow asChild key={w.id}>
                        <div className="flex items-start gap-2">
                          <div className="min-w-0 flex-1 space-y-2">
                            <ResourceListTitle asChild technical>
                              <p className="break-all">
                              {w.url}
                            </p>
                            </ResourceListTitle>
                            <ResourceListDescription asChild>
                              <p >
                              {w.events.length ? w.events.join(", ") : "—"}
                            </p>
                            </ResourceListDescription>
                            <WebhookStatusBadge enabled={w.enabled} />
                          </div>
                          <Button
                            type="button"
                            size="icon"
                            variant="destructive-outline"
                            aria-label={`${t("common.delete")} ${w.url}`}
                            title={t("common.delete")}
                            className="shrink-0"
                            onClick={() => handleDelete(w)}
                          >
                            <Trash2 className="h-4 w-4" />
                          </Button>
                        </div>
                      </ResourceListRow>
                    ))}
                  </div>
                </ResourceList>
                <div className="hidden overflow-x-auto md:block">
                  <Table>
                    <TableHeader>
                      <TableRow>
                        <TableHead>{t("webhooks.url")}</TableHead>
                        <TableHead>{t("webhooks.events")}</TableHead>
                        <TableHead>{t("webhooks.enabled")}</TableHead>
                        <TableHead className="w-14">
                          <span className="sr-only">{t("common.actions")}</span>
                        </TableHead>
                      </TableRow>
                    </TableHeader>
                    <TableBody data-page-rows>
                      {webhooks.map((w) => (
                        <TableRow key={w.id}>
                          <TableCell className="max-w-xl break-all" technical size="sm">
                            {w.url}
                          </TableCell>
                          <TableCell className="text-text-secondary" size="sm">
                            {w.events.length ? w.events.join(", ") : "—"}
                          </TableCell>
                          <TableCell>
                            <WebhookStatusBadge enabled={w.enabled} />
                          </TableCell>
                          <TableCell>
                            <Button
                              type="button"
                              size="icon"
                              variant="destructive-outline"
                              aria-label={`${t("common.delete")} ${w.url}`}
                              title={t("common.delete")}

                              onClick={() => handleDelete(w)}
                            >
                              <Trash2 className="h-4 w-4" />
                            </Button>
                          </TableCell>
                        </TableRow>
                      ))}
                    </TableBody>
                  </Table>
                </div>
              </Card>
            )}
          </QueryState>
          </div>
          {webhooksQuery.first && webhooksQuery.items.length > 0 && (
            <AdaptivePageNavigation className="shrink-0"
              label={t("webhooks.title")} previousLabel={t("common.previous")}
              nextLabel={t("common.next")} {...webhooksQuery.navigation} />
          )}
          </section>
        </TabsContent>
        <TabsContent value="deliveries" className="mt-4">
          <DeliveryHistorySection key={projectId} />
        </TabsContent>
        <TabsContent value="notifications" className="mt-4">
          <NotificationHistorySection key={projectId} />
        </TabsContent>
        <TabsContent value="notification-channels" className="mt-4">
          <NotificationChannelsSection />
        </TabsContent>
      </Tabs>

      <ConfirmDialog
        open={pendingDelete !== null}
        title={t("webhooks.deleteConfirm")}
        description={deleteError ?? pendingDelete?.url}
        isPending={deleteWebhook.isPending}
        closeOnConfirm={false}
        onOpenChange={(open) => {
          if (open) return;
          setPendingDelete(null);
          setDeleteError(null);
        }}
        onConfirm={() => {
          if (pendingDelete)
            deleteWebhook.mutate(pendingDelete.id, {
              onSuccess: () => {
                if (!webhooksQuery.navigation.mobile && webhooksQuery.items.length === 1) {
                  setWebhookOffset(Math.max(0, webhooksQuery.offset - webhooksQuery.size));
                }
                setPendingDelete(null);
                toast.success(t("webhooks.deleted"));
              },
              onError: () => setDeleteError(t("webhooks.deleteFailed")),
            });
        }}
        confirmLabel={t("common.delete")}
        pendingLabel={t("common.delete")}
      />
    </div>
  );
}

function WebhookStatusBadge({ enabled }: { enabled: boolean }) {
  const { t } = useTranslation();
  return (
    <Badge tone={enabled ? "success" : "muted"}>
      {enabled ? t("webhooks.on") : t("webhooks.off")}
    </Badge>
  );
}

function DeliveryHistorySection() {
  const { t } = useTranslation();
  const { projectId } = useParams();
  const { requestReady, forbidden } = useProjectDeliveryChanges(projectId);
  const [searchParams, setSearchParams] = useSearchParams();
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const rawOffset = Number(searchParams.get("offset"));
  const anchor = Number.isSafeInteger(rawOffset) && rawOffset >= 0 && rawOffset <= 0xffffffff ? rawOffset : 0;
  const rawStatus = searchParams.get("status");
  const status: DeliveryStatusFilter = deliveryStatuses.includes(
    rawStatus as (typeof deliveryStatuses)[number],
  )
    ? (rawStatus as (typeof deliveryStatuses)[number])
    : "all";
  const rawChannel = searchParams.get("channel");
  const channel: DeliveryChannelFilter = deliveryChannels.includes(
    rawChannel as (typeof deliveryChannels)[number],
  )
    ? (rawChannel as (typeof deliveryChannels)[number])
    : "all";
  const changeOffset = useCallback((offset: number, replace = false) => {
    setSearchParams((current) => {
      const next = new URLSearchParams(current);
      if (offset) next.set("offset", String(offset));
      else next.delete("offset");
      return next;
    }, { replace });
  }, [setSearchParams]);
  const { ref, minHeight, ...deliveries } = useOffsetResults({
    key: ["outbox-deliveries", projectId, status, channel],
    anchor,
    enabled: !!projectId,
    requestReady,
    rowHeight: 78,
    rowLimit: 200,
    retainOnRefreshFailure: true,
    load: (limit, offset, signal) => listOutboxDeliveries(projectId!, {
      limit, offset,
      status: status === "all" ? undefined : status,
      channel: channel === "all" ? undefined : channel,
    }, signal),
    onOffsetChange: changeOffset,
  });
  const accessDenied = forbidden ||
    (deliveries.error instanceof ApiError && deliveries.error.status === 403);
  const detail = useOutboxDelivery(projectId, accessDenied ? null : selectedId);
  const requeue = useRequeueOutboxDelivery(projectId);
  const selectedDelivery = detail.data?.delivery;
  const hasFilters = status !== "all" || channel !== "all";

  useEffect(() => setSelectedId(null), [anchor, status, channel, projectId]);

  if (accessDenied) return <ForbiddenState />;

  function changeFilter(key: "status" | "channel", value: string) {
    setSearchParams(
      (current) => {
        const next = new URLSearchParams(current);
        if (value === "all") next.delete(key);
        else next.set(key, value);
        next.delete("offset");
        return next;
      },
      { replace: true },
    );
  }

  function handleRequeue(delivery: OutboxDelivery) {
    requeue.mutate(delivery.id, {
      onSuccess: (result) => {
        setSelectedId(result.id);
        toast.success(t("deliveries.requeued"));
      },
      onError: (err) => toast.error(err.message),
    });
  }

  return (
    <div className="space-y-4">
              <div className="grid gap-2 sm:grid-cols-2">
                <FormField
                  id="delivery-status"
                  label={t("deliveries.statusFilter")}
                >
                  {(attrs) => (
                    <Select
                      {...attrs}
                      value={status}
                      onValueChange={(nextValue) =>
                        changeFilter("status", nextValue)
                      }
                      className="w-full"
                      options={[
                        {
                          value: "all",
                          label: String(t("deliveries.allStatuses")),
                        },
                        ...(deliveryStatuses.map((value) => ({
                          value: String(value),
                          label: String(
                            t(
                              value === "retry_scheduled"
                                ? "deliveries.retryScheduled"
                                : `deliveries.${value}`,
                            ),
                          ),
                        })) ?? []),
                      ]}
                    />
                  )}
                </FormField>
                <FormField
                  id="delivery-channel"
                  label={t("deliveries.channelFilter")}
                >
                  {(attrs) => (
                    <Select
                      {...attrs}
                      value={channel}
                      onValueChange={(nextValue) =>
                        changeFilter("channel", nextValue)
                      }
                      className="w-full"
                      options={[
                        {
                          value: "all",
                          label: String(t("deliveries.allChannels")),
                        },
                        ...(deliveryChannels.map((value) => ({
                          value: String(value),
                          label: String(t(`deliveries.channel_${value}`)),
                        })) ?? []),
                      ]}
                    />
                  )}
                </FormField>
              </div>
      <div ref={ref} className="flex flex-col gap-3" style={{ height: minHeight }}>
      <div data-page-viewport className={deliveries.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}>
      <QueryState
        data={deliveries.first}
        isLoading={deliveries.pending}
        error={deliveries.error}
        errorMessage={t("deliveries.loadFailed")}
        onRetry={deliveries.retry}
        isEmpty={(result) => result.total === 0 && !hasFilters}
        empty={{ title: t("deliveries.empty") }}
      >
        {(result) => {
          const offset = deliveries.navigation.mobile ? 0 : deliveries.offset;
          const firstItem = deliveries.items.length === 0 ? 0 : offset + 1;
          const lastItem = deliveries.items.length === 0 ? 0 : offset + deliveries.items.length;
          return (
            <section
              aria-label={t("deliveries.title")}
              aria-busy={deliveries.navigation.pending}
              className="flex grow flex-col gap-3"
            >

              <p
                className="flex flex-wrap gap-2 text-xs text-text-muted"
                aria-live="polite"
              >
                <span>
                  {t("deliveries.shown", {
                    from: firstItem,
                    to: lastItem,
                    total: result.total,
                  })}
                </span>
                {deliveries.navigation.pending && (
                  <span>{t("common.loading")}</span>
                )}
              </p>
              {result.total === 0 ? (
                <Notice tone="neutral" appearance="inline" role="status">
                  {t("deliveries.noMatches")}
                </Notice>
              ) : (
                <Card className="overflow-hidden">
                  <ResourceList asChild>
                    <div data-page-rows className="md:hidden">
                      {deliveries.items.map((delivery) => (
                        <ResourceListRow asChild key={delivery.id}>
                          <div className="space-y-2">
                            <DeliveryOpenButton
                              delivery={delivery}
                              selected={selectedId === delivery.id}
                              onClick={() =>
                                setSelectedId((current) =>
                                  current === delivery.id ? null : delivery.id,
                                )
                              }
                            />
                            <ResourceListDescription asChild technical>
                              <p className="break-all">
                              {delivery.channel} / {delivery.destination}
                            </p>
                            </ResourceListDescription>
                            <div className="flex flex-wrap items-center gap-3 text-xs text-text-secondary">
                              <DeliveryStatusBadge status={delivery.status} />
                              <span>
                                {t("deliveries.attempts")}: {delivery.attempts}
                              </span>
                              <time dateTime={delivery.created_at}>
                                {new Date(delivery.created_at).toLocaleString()}
                              </time>
                            </div>
                            {delivery.status === "failed" && (
                              <Button
                                type="button"
                                size="sm"
                                variant="outline"

                                disabled={requeue.isPending}
                                onClick={() => handleRequeue(delivery)}
                              >
                                <RotateCcw className="h-4 w-4" />{" "}
                                {t("deliveries.requeue")}
                              </Button>
                            )}
                          </div>
                        </ResourceListRow>
                      ))}
                    </div>
                  </ResourceList>
                  <div className="hidden overflow-x-auto md:block">
                    <Table>
                      <TableHeader>
                        <TableRow>
                          <TableHead>{t("deliveries.event")}</TableHead>
                          <TableHead>{t("deliveries.destination")}</TableHead>
                          <TableHead>{t("deliveries.status")}</TableHead>
                          <TableHead>{t("deliveries.attempts")}</TableHead>
                          <TableHead>{t("deliveries.created")}</TableHead>
                          <TableHead className="w-28">
                            <span className="sr-only">
                              {t("common.actions")}
                            </span>
                          </TableHead>
                        </TableRow>
                      </TableHeader>
                      <TableBody data-page-rows>
                        {deliveries.items.map((delivery) => (
                          <TableRow key={delivery.id}>
                            <TableCell className="max-w-xl">
                              <DeliveryOpenButton
                                delivery={delivery}
                                selected={selectedId === delivery.id}
                                onClick={() =>
                                  setSelectedId((current) =>
                                    current === delivery.id
                                      ? null
                                      : delivery.id,
                                  )
                                }
                              />
                            </TableCell>
                            <TableCell className="max-w-md break-all" technical size="sm">
                              {delivery.channel} / {delivery.destination}
                            </TableCell>
                            <TableCell>
                              <DeliveryStatusBadge status={delivery.status} />
                            </TableCell>
                            <TableCell technical size="sm">
                              {delivery.attempts}
                            </TableCell>
                            <TableCell className="text-text-secondary" size="sm">
                              <time dateTime={delivery.created_at}>
                                {new Date(delivery.created_at).toLocaleString()}
                              </time>
                            </TableCell>
                            <TableCell>
                              {delivery.status === "failed" && (
                                <Button
                                  type="button"
                                  size="sm"
                                  variant="ghost"

                                  disabled={requeue.isPending}
                                  onClick={() => handleRequeue(delivery)}
                                >
                                  <RotateCcw className="h-4 w-4" />{" "}
                                  {t("deliveries.requeue")}
                                </Button>
                              )}
                            </TableCell>
                          </TableRow>
                        ))}
                      </TableBody>
                    </Table>
                  </div>
                </Card>
              )}
            </section>
          );
        }}
      </QueryState>
      {deliveries.refreshError && (
        <Notice role="alert" appearance="inline" tone="warning">
          {t("deliveries.loadFailed")}
          <Button variant="outline" size="sm" onClick={deliveries.retry}>{t("common.retry")}</Button>
        </Notice>
      )}
      </div>
      {deliveries.first && deliveries.items.length > 0 && (
        <AdaptivePageNavigation
          className="shrink-0"
          {...deliveries.navigation}
          label={t("deliveries.pages")}
          previousLabel={t("deliveries.previous")}
          nextLabel={t("deliveries.next")}
        />
      )}
      </div>
      {selectedId && (
        <Card id="delivery-details">
          <CardContent>
            <div className="mb-3 flex items-center justify-between gap-3">
              <SectionHeader level={3} title={t("deliveries.details")} />
              <ActionGroup align="start">
                {selectedDelivery?.status === "failed" && (
                  <Button
                    type="button"
                    size="sm"

                    disabled={requeue.isPending}
                    onClick={() => handleRequeue(selectedDelivery)}
                  >
                    <RotateCcw className="h-4 w-4" /> {t("deliveries.requeue")}
                  </Button>
                )}
                <Button
                  type="button"
                  size="icon"
                  variant="ghost"

                  aria-label={t("common.close")}
                  title={t("common.close")}
                  onClick={() => setSelectedId(null)}
                >
                  <X className="h-4 w-4" />
                </Button>
              </ActionGroup>
            </div>
            <QueryState
              data={detail.data}
              isLoading={detail.isLoading}
              error={detail.error}
              errorMessage={t("deliveries.detailFailed")}
              onRetry={() => void detail.refetch()}
            >
              {(data) =>
                data.attempts.length === 0 ? (
                  <EmptyState message={t("deliveries.noAttempts")} />
                ) : (
                  <>
                    <ResourceList asChild>
                      <div className="md:hidden">
                        {data.attempts.map((attempt) => (
                          <ResourceListRow asChild key={attempt.id}>
                            <div className="space-y-1 text-xs">
                              <div className="flex items-center justify-between gap-2">
                                <ResourceListTitle asChild>
                                  <span >
                                  #{attempt.attempt_number}
                                </span>
                                </ResourceListTitle>
                                <DeliveryStatusBadge status={attempt.outcome} />
                              </div>
                              <ResourceListDescription asChild>
                                <p>
                                {t("deliveries.httpStatus")}:{" "}
                                {attempt.http_status ?? "—"} ·{" "}
                                {attempt.duration_ms} ms
                              </p>
                              </ResourceListDescription>
                              {attempt.error_message && (
                                <Notice
                                  tone="danger"
                                  appearance="inline"
                                  className="break-all"
                                >
                                  {attempt.error_message}
                                </Notice>
                              )}
                            </div>
                          </ResourceListRow>
                        ))}
                      </div>
                    </ResourceList>
                    <div className="hidden overflow-x-auto md:block">
                      <Table>
                        <TableHeader>
                          <TableRow>
                            <TableHead>{t("deliveries.attempt")}</TableHead>
                            <TableHead>{t("deliveries.outcome")}</TableHead>
                            <TableHead>{t("deliveries.httpStatus")}</TableHead>
                            <TableHead>{t("deliveries.duration")}</TableHead>
                            <TableHead>{t("deliveries.error")}</TableHead>
                          </TableRow>
                        </TableHeader>
                        <TableBody>
                          {data.attempts.map((attempt) => (
                            <TableRow key={attempt.id}>
                              <TableCell technical size="sm">
                                {attempt.attempt_number}
                              </TableCell>
                              <TableCell>
                                <DeliveryStatusBadge status={attempt.outcome} />
                              </TableCell>
                              <TableCell technical size="sm">
                                {attempt.http_status ?? "—"}
                              </TableCell>
                              <TableCell technical size="sm">
                                {attempt.duration_ms} ms
                              </TableCell>
                              <TableCell className="max-w-lg break-all text-text-secondary" size="sm">
                                {attempt.error_message ?? "—"}
                              </TableCell>
                            </TableRow>
                          ))}
                        </TableBody>
                      </Table>
                    </div>
                  </>
                )
              }
            </QueryState>
          </CardContent>
        </Card>
      )}
    </div>
  );
}

function DeliveryOpenButton({
  delivery,
  selected,
  onClick,
}: {
  delivery: OutboxDelivery;
  selected: boolean;
  onClick: () => void;
}) {
  const { t } = useTranslation();
  return (
    <Button
      variant="ghost"
      type="button"
      className="w-full flex-col items-start whitespace-normal text-left"
      aria-label={t("deliveries.openDetails", {
        event: delivery.event_type,
        id: delivery.aggregate_id.slice(0, 8),
      })}
      aria-expanded={selected}
      aria-controls={selected ? "delivery-details" : undefined}
      onClick={onClick}
    >
      <span className="block text-sm font-medium">{delivery.event_type}</span>
      <span className="mt-1 block font-mono text-xs text-text-secondary">
        {delivery.aggregate_type} · {delivery.aggregate_id.slice(0, 8)} · gen{" "}
        {delivery.generation}
      </span>
      {delivery.last_error && (
        <span className="mt-1 block text-xs text-danger">
          {delivery.last_error}
        </span>
      )}
    </Button>
  );
}

function DeliveryStatusBadge({ status }: { status: string }) {
  const { t } = useTranslation();
  const tone =
    status === "delivered"
      ? "success"
      : status === "failed"
        ? "danger"
        : status === "retry_scheduled"
          ? "warning"
          : "muted";
  const labelKey =
    status === "retry_scheduled"
      ? "deliveries.retryScheduled"
      : `deliveries.${status}`;
  return <Badge tone={tone}>{t(labelKey)}</Badge>;
}

function NotificationChannelsSection() {
  const { t } = useTranslation();
  const { projectId } = useParams();
  const notificationsQuery = useNotifications(projectId);
  const save = useSaveNotifications(projectId);
  const [items, setItems] = useState<NotificationInput[]>([]);
  const [loadedData, setLoadedData] = useState<
    NotificationConfig[] | undefined
  >();
  const [saveError, setSaveError] = useState<string | null>(null);

  useEffect(() => {
    if (notificationsQuery.data) {
      setItems(
        notificationsQuery.data.map((n) => ({
          channel: n.channel,
          target: n.target,
          enabled: n.enabled,
          aggregation_window_secs: n.aggregation_window_secs,
          quiet_start_min: n.quiet_start_min,
          quiet_end_min: n.quiet_end_min,
          quiet_action: n.quiet_action,
          quiet_bypass_statuses: n.quiet_bypass_statuses,
        })),
      );
      setLoadedData(notificationsQuery.data);
    }
  }, [notificationsQuery.data]);

  function handleSubmit(e: React.FormEvent) {
    e.preventDefault();
    setSaveError(null);
    save.mutate(items, {
      onSuccess: () => toast.success(t("notifications.saved")),
      onError: () => setSaveError(t("notifications.saveFailed")),
    });
  }

  return (
      <Card>
        <CardContent>
          <QueryState
            data={notificationsQuery.data}
            isLoading={
              notificationsQuery.isLoading ||
              (!notificationsQuery.error &&
                notificationsQuery.data !== undefined &&
                loadedData !== notificationsQuery.data)
            }
            error={notificationsQuery.error}
            errorMessage={t("notifications.loadFailed")}
            onRetry={() => void notificationsQuery.refetch()}
          >
            {() => (
              <form onSubmit={handleSubmit} className="space-y-3">
                {items.map((item, i) => (
                  <div
                    key={i}
                    className="grid gap-2 sm:grid-cols-[1fr_2fr_auto]"
                  >
                    <Input
                      required
                      placeholder={t("notifications.channelPlaceholder")}
                      value={item.channel}
                      onChange={(e) =>
                        setItems(
                          items.map((it, idx) =>
                            idx === i ? { ...it, channel: e.target.value } : it,
                          ),
                        )
                      }
                    />
                    <Input
                      required
                      placeholder={t("notifications.targetPlaceholder")}
                      value={item.target}
                      onChange={(e) =>
                        setItems(
                          items.map((it, idx) =>
                            idx === i ? { ...it, target: e.target.value } : it,
                          ),
                        )
                      }
                    />
                    <Button
                      type="button"
                      variant="destructive-outline"
                      size="icon"
                      aria-label={t("common.delete")}
                      title={t("common.delete")}

                      onClick={() =>
                        setItems(items.filter((_, idx) => idx !== i))
                      }
                    >
                      <Trash2 className="h-4 w-4" />
                    </Button>
                  </div>
                ))}
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"

                  onClick={() =>
                    setItems([
                      ...items,
                      {
                        channel: "in_app",
                        target: "dashboard",
                        enabled: true,
                        aggregation_window_secs: 0,
                        quiet_start_min: 0,
                        quiet_end_min: 0,
                        quiet_action: "hold",
                        quiet_bypass_statuses: [],
                      },
                    ])
                  }
                >
                  <Plus className="h-4 w-4" /> {t("notifications.add")}
                </Button>
                {saveError && (
                  <Notice role="alert" tone="danger" appearance="inline">
                    {saveError}
                  </Notice>
                )}
                <div className="flex gap-2">
                  <Button
                    type="submit"

                    disabled={save.isPending}
                  >
                    {t("common.save")}
                  </Button>
                </div>
              </form>
            )}
          </QueryState>
        </CardContent>
      </Card>
  );
}

function NotificationHistorySection() {
  const { t } = useTranslation();
  const { projectId } = useParams();
  const [params, setParams] = useSearchParams();
  const rawOffset = Number(params.get("events_offset"));
  const anchor = Number.isSafeInteger(rawOffset) && rawOffset >= 0 && rawOffset <= 0xffffffff ? rawOffset : 0;
  const changeOffset = useCallback((offset: number, replace = false) => {
    setParams((current) => {
      const next = new URLSearchParams(current);
      if (offset) next.set("events_offset", String(offset));
      else next.delete("events_offset");
      return next;
    }, { replace });
  }, [setParams]);
  const { ref: eventsRef, minHeight: eventsHeight, ...eventsQuery } = useNotificationEvents(projectId, anchor, changeOffset);

  if (eventsQuery.forbidden) return <ForbiddenState />;

  return (
      <div ref={eventsRef} className="flex flex-col gap-3" style={{ height: eventsHeight }}>
      <div data-page-viewport className={eventsQuery.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}>
      <QueryState
        data={eventsQuery.items}
        isLoading={eventsQuery.pending}
        error={eventsQuery.error}
        errorMessage={t("notifications.eventsFailed")}
        onRetry={eventsQuery.retry}
      >
        {(events) =>
          events.length === 0 ? (
            <EmptyState message={t("notifications.noEvents")} />
          ) : (
            <Card className="overflow-hidden">
              <ResourceList asChild>
                <div data-page-rows className="md:hidden">
                  {events.map((event) => (
                    <ResourceListRow asChild key={event.id}>
                      <div className="space-y-2">
                        <ResourceListTitle asChild className="break-words">
                          <p >
                          {event.message}
                        </p>
                        </ResourceListTitle>
                        <ResourceListDescription asChild technical>
                          <p className="break-all">
                          {event.event_type} · {event.pipeline_id.slice(0, 8)}
                        </p>
                        </ResourceListDescription>
                        <ResourceListDescription asChild technical>
                          <p className="break-all">
                          {event.channel} / {event.target}
                        </p>
                        </ResourceListDescription>
                        <div className="flex flex-wrap items-center gap-2 text-xs text-text-secondary">
                          <NotificationStatusBadge event={event} />
                          <time dateTime={event.created_at}>
                            {new Date(event.created_at).toLocaleString()}
                          </time>
                        </div>
                      </div>
                    </ResourceListRow>
                  ))}
                </div>
              </ResourceList>
              <div className="hidden overflow-x-auto md:block">
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>{t("notifications.event")}</TableHead>
                      <TableHead>{t("notifications.channel")}</TableHead>
                      <TableHead>{t("notifications.delivery")}</TableHead>
                      <TableHead>{t("notifications.created")}</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody data-page-rows>
                    {events.map((event) => (
                      <TableRow key={event.id}>
                        <TableCell>
                          <div className="max-w-xl">
                            <p className="text-sm font-medium">
                              {event.message}
                            </p>
                            <p className="mt-1 font-mono text-xs text-text-muted">
                              {event.event_type} -{" "}
                              {event.pipeline_id.slice(0, 8)}
                            </p>
                          </div>
                        </TableCell>
                        <TableCell className="break-all" technical size="sm">
                          {event.channel} / {event.target}
                        </TableCell>
                        <TableCell>
                          <NotificationStatusBadge event={event} />
                        </TableCell>
                        <TableCell className="text-text-muted" size="sm">
                          {new Date(event.created_at).toLocaleString()}
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </div>
            </Card>
          )
        }
      </QueryState>
        {eventsQuery.refreshError && (
          <Notice role="alert" appearance="inline" tone="warning">
            {t("notifications.eventsFailed")}
            <Button variant="outline" size="sm" onClick={eventsQuery.retry}>{t("common.retry")}</Button>
          </Notice>
        )}
      </div>
        {eventsQuery.first && eventsQuery.items.length > 0 && (
          <AdaptivePageNavigation className="shrink-0"
            {...eventsQuery.navigation} label={t("notifications.eventsPages")}
            previousLabel={t("common.previous")} nextLabel={t("common.next")} />
        )}
      </div>
  );
}

function NotificationStatusBadge({ event }: { event: NotificationEvent }) {
  const { t } = useTranslation();
  return (
    <Badge
      tone={
        event.last_error ? "danger" : event.delivered_at ? "success" : "warning"
      }
    >
      {event.last_error
        ? t("notifications.failed")
        : event.delivered_at
          ? t("notifications.delivered")
          : t("notifications.pending")}
    </Badge>
  );
}
