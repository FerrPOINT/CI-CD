import { ContentSection } from "@pdlc/ui/ui";
import {
  ResourceListTitle,
  ActionGroup,
  ResourceListDescription,
  Badge,
  AdaptivePageNavigation,
  PageHeader,
  Disclosure,
  toast,
  Button,
  Input,
  Label,
  ResourceList,
  ResourceListRow,
  Checkbox,
  ConfirmDialog,
  SearchInput,
  Notice,
  EmptyState,
} from "@pdlc/ui/ui";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { useParams } from "react-router";
import { Clock, Pencil, Plus, Trash2 } from "lucide-react";

import {
  useCreateSchedule,
  useDeleteSchedule,
  useSchedules,
  useUpdateSchedule,
} from "@/api/hooks";
import type { Schedule } from "@/api/types";

import { QueryState } from "@/shared/ui/query-state";

const emptyForm = { cron: "", git_ref: "main", enabled: true };

export function SchedulesPage() {
  const { t } = useTranslation();
  const { projectId } = useParams();
  const createSchedule = useCreateSchedule(projectId);
  const updateSchedule = useUpdateSchedule();
  const deleteSchedule = useDeleteSchedule();
  const [showForm, setShowForm] = useState(false);
  const [editing, setEditing] = useState<Schedule | null>(null);
  const [form, setForm] = useState(emptyForm);
  const [saveError, setSaveError] = useState("");
  const [pendingDelete, setPendingDelete] = useState<Schedule | null>(null);
  const [deleteError, setDeleteError] = useState("");
  const [search, setSearch] = useState("");
  const [offset, setOffset] = useState(0);
  const cronRef = useRef<HTMLInputElement>(null);
  const saving = createSchedule.isPending || updateSchedule.isPending;

  const { ref, minHeight, ...list } = useSchedules(projectId, {
    search,
    anchor: offset,
    onOffsetChange: setOffset,
  });
  const visibleSchedules = list.items;
  const hasFilters = Boolean(search.trim());

  useEffect(() => {
    if (showForm) cronRef.current?.focus();
  }, [showForm, editing]);

  function closeForm() {
    setShowForm(false);
    setEditing(null);
    setForm(emptyForm);
    setSaveError("");
  }

  function openCreateForm() {
    if (showForm && editing === null) {
      closeForm();
      return;
    }
    setEditing(null);
    setForm(emptyForm);
    setSaveError("");
    setShowForm(true);
  }

  function openEditForm(schedule: Schedule) {
    setEditing(schedule);
    setForm({
      cron: schedule.cron,
      git_ref: schedule.git_ref,
      enabled: schedule.enabled,
    });
    setSaveError("");
    setShowForm(true);
  }

  function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (saving) return;
    const input = {
      cron: form.cron.trim(),
      git_ref: form.git_ref.trim(),
      enabled: form.enabled,
    };
    if (!input.cron || !input.git_ref) return;
    setSaveError("");
    const callbacks = {
      onSuccess: () => {
        closeForm();
        toast.success(t(editing ? "schedules.updated" : "schedules.created"));
      },
      onError: () => setSaveError(t("schedules.saveError")),
    };
    if (editing) updateSchedule.mutate({ id: editing.id, ...input }, callbacks);
    else createSchedule.mutate(input, callbacks);
  }

  return (
    <div className="min-w-0 space-y-5">
      <PageHeader
        title={t("schedules.title")}
        actions={
          <>
            <Button
              type="button"
              size="sm"

              aria-expanded={showForm && editing === null}
              disabled={saving}
              onClick={openCreateForm}
            >
              <Plus className="h-4 w-4" aria-hidden />
              {t("schedules.create")}
            </Button>
          </>
        }
      />

      <Notice appearance="inline" separated>
        <p>{t("schedules.utcNotice")}</p>
      </Notice>

      {showForm && (
        <ContentSection asChild dividers="end">
          <form
            onSubmit={handleSubmit}
            aria-label={t(editing ? "schedules.edit" : "schedules.create")}
            aria-busy={saving}
            className="grid gap-3 sm:grid-cols-2"
          >
            <div className="min-w-0 space-y-1.5">
              <Label htmlFor="schedule-cron">{t("schedules.cron")}</Label>
              <Input
                id="schedule-cron"
                ref={cronRef}
                className="min-w-0 font-mono"
                required
                disabled={saving}
                placeholder="0 4 * * 1"
                value={form.cron}
                onChange={(event) => {
                  setForm({ ...form, cron: event.target.value });
                  setSaveError("");
                }}
              />
            </div>
            <div className="min-w-0 space-y-1.5">
              <Label htmlFor="schedule-ref">{t("schedules.gitRef")}</Label>
              <Input
                id="schedule-ref"
                className="min-w-0"
                required
                disabled={saving}
                value={form.git_ref}
                onChange={(event) => {
                  setForm({ ...form, git_ref: event.target.value });
                  setSaveError("");
                }}
              />
            </div>
            <Checkbox
              className="sm:col-span-2"
              checked={form.enabled}
              disabled={saving}
              onCheckedChange={(checked) => {
                setForm({ ...form, enabled: checked === true });
                setSaveError("");
              }}
            >
              {t("schedules.enabled")}
            </Checkbox>
            {saveError && (
              <Notice
                role="alert"
                className="sm:col-span-2"
                tone="danger"
                appearance="inline"
              >
                {saveError}
              </Notice>
            )}
            <ActionGroup align="end" className="sm:col-span-2">
              <Button
                type="button"
                variant="outline"

                disabled={saving}
                onClick={closeForm}
              >
                {t("common.cancel")}
              </Button>
              <Button
                type="submit"

                disabled={saving || !form.cron.trim() || !form.git_ref.trim()}
              >
                {t(editing ? "schedules.save" : "schedules.create")}
              </Button>
            </ActionGroup>
          </form>
        </ContentSection>
      )}

      <section aria-label={t("schedules.title")} className="space-y-3">
        <div className="max-w-xl">
          <SearchInput
            aria-label={t("schedules.search")}
            placeholder={t("schedules.search")}
            value={search}
            maxLength={200}
            onChange={(event) => {
              setSearch(event.target.value);
              setOffset(0);
            }}
          />
        </div>
        <div ref={ref} className="flex flex-col gap-3" style={{ height: minHeight }}>
          <div
            data-page-viewport
            className={list.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}
          >
            <QueryState
              data={list.first}
              isLoading={list.pending}
              error={list.error}
              errorMessage={t("schedules.loadError")}
              isEmpty={(page) =>
                !hasFilters && page.items.length === 0 && list.offset === 0
              }
              empty={{ title: t("schedules.empty") }}
              onRetry={list.retry}
            >
              {() => (
                <>
                  <p className="text-xs text-text-muted">
                    {t("schedules.shown", {
                      count: visibleSchedules.length,
                    })}
                  </p>
                  {visibleSchedules.length === 0 ? (
                    <div role="status">
                      <EmptyState message={t("schedules.noMatches")} />
                    </div>
                  ) : (
                    <ResourceList asChild>
                      <ul data-page-rows>
                        {visibleSchedules.map((schedule) => (
                          <ResourceListRow asChild key={schedule.id}>
                            <li className="min-w-0">
                              <div className="flex min-w-0 items-center gap-2">
                                <Clock
                                  className="h-4 w-4 shrink-0 text-accent"
                                  aria-hidden
                                />
                                <div className="min-w-0 flex-1">
                                  <ResourceListTitle asChild technical>
                                    <p className="break-all">{schedule.cron}</p>
                                  </ResourceListTitle>
                                  <ResourceListDescription
                                    asChild
                                    className="break-all"
                                  >
                                    <p>{schedule.git_ref}</p>
                                  </ResourceListDescription>
                                </div>
                                <Badge
                                  appearance="inline"
                                  tone={schedule.enabled ? "success" : "muted"}
                                  className="shrink-0"
                                >
                                  {t(
                                    schedule.enabled
                                      ? "schedules.enabledOn"
                                      : "schedules.enabledOff",
                                  )}
                                </Badge>
                                <Button
                                  variant="ghost"
                                  type="button"
                                  aria-label={t("schedules.editFor", {
                                    name: schedule.cron,
                                  })}
                                  title={t("schedules.editFor", {
                                    name: schedule.cron,
                                  })}
                                  disabled={saving}
                                  size="icon"
                                  className="shrink-0"
                                  onClick={() => openEditForm(schedule)}
                                >
                                  <Pencil className="h-4 w-4" aria-hidden />
                                </Button>
                                <Button
                                  size="icon"
                                  variant="destructive-outline"
                                  type="button"
                                  aria-label={t("schedules.deleteFor", {
                                    name: schedule.cron,
                                  })}
                                  title={t("schedules.deleteFor", {
                                    name: schedule.cron,
                                  })}
                                  disabled={deleteSchedule.isPending}
                                  className="shrink-0"
                                  onClick={() => {
                                    setPendingDelete(schedule);
                                    setDeleteError("");
                                  }}
                                >
                                  <Trash2 className="h-4 w-4" aria-hidden />
                                </Button>
                              </div>
                              <div className="ml-6 flex flex-wrap gap-x-4 gap-y-1 text-xs text-text-muted">
                                <span>
                                  {t("schedules.nextFire")}:{" "}
                                  {formatOptionalDate(schedule.next_fire_at)}
                                </span>
                                <span>
                                  {t("schedules.lastFire")}:{" "}
                                  {formatOptionalDate(schedule.last_fired_at)}
                                </span>
                              </div>
                              {schedule.last_fire_error && (
                                <Disclosure
                                  className="ml-6 min-w-0"
                                  tone="danger"
                                  size="sm"
                                  summary={<>{t("schedules.errorPaused")}</>}
                                >
                                  <p className="break-all pb-1">
                                    {schedule.last_fire_error}
                                  </p>
                                </Disclosure>
                              )}
                            </li>
                          </ResourceListRow>
                        ))}
                      </ul>
                    </ResourceList>
                  )}
                </>
              )}
            </QueryState>
          </div>
          {list.first && list.items.length > 0 && (
            <AdaptivePageNavigation
              hideSinglePage
              className="mt-auto pt-3"
              {...list.navigation}
              label={t("schedules.pages")}
              previousLabel={t("schedules.previous")}
              nextLabel={t("schedules.next")}
            />
          )}
        </div>
      </section>

      <ConfirmDialog
        open={pendingDelete !== null}
        title={
          pendingDelete
            ? t("schedules.deleteConfirm") + ' "' + pendingDelete.cron + '"?'
            : ""
        }
        description={t("schedules.deleteWarning")}
        error={deleteError || undefined}
        isPending={deleteSchedule.isPending}
        closeOnConfirm={false}
        onOpenChange={(open) => {
          if (open) return;
          setPendingDelete(null);
          setDeleteError("");
        }}
        onConfirm={() => {
          if (!pendingDelete || deleteSchedule.isPending) return;
          setDeleteError("");
          deleteSchedule.mutate(pendingDelete.id, {
            onSuccess: () => {
              setPendingDelete(null);
              toast.success(t("schedules.deleted"));
            },
            onError: () => setDeleteError(t("schedules.deleteError")),
          });
        }}
        confirmLabel={t("common.delete")}
        pendingLabel={t("common.delete")}
      />
    </div>
  );
}

function formatOptionalDate(value: string | null): string {
  return value
    ? new Date(value).toLocaleString(undefined, {
        dateStyle: "short",
        timeStyle: "short",
        timeZone: "UTC",
      }) + " UTC"
    : "-";
}
