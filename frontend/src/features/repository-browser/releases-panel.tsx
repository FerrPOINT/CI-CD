import {
  ActionGroup, AdaptivePageNavigation, AutocompleteInput, Badge, Button, Card, CardContent,
  Checkbox, ConfirmDialog, Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle,
  EmptyState, FormField, Input, Label, LoadingState, Notice, Prose, ResourceList,
  ResourceListButton, ResourceListDescription, ResourceListRow, ResourceListTitle,
  ResourceStateView, Textarea, toast,
} from "@pdlc/ui/ui";
import { useDebouncedValue } from "@pdlc/ui/lib";
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Package, Pencil, Plus, Tag, Trash2 } from "lucide-react";
import { ApiError } from "@/api/client";
import { listRepositoryTags, useRepositoryTags } from "@/api/hooks";
import { formatDate } from "@/shared/lib/format";
import { QueryState } from "@/shared/ui/query-state";
import { useDeleteRelease, useReleasePages, useSaveRelease, type Release } from "./releases-query";

export function ReleasesList({ repo, suggestionLimit }: { repo: string; suggestionLimit: number }) {
  const { t, i18n } = useTranslation();
  const [anchor, setAnchor] = useState(0);
  const { ref, minHeight, ...releases } = useReleasePages(repo, anchor, setAnchor);
  const [open, setOpen] = useState(false);
  const [editingTag, setEditingTag] = useState<string | null>(null);
  const saveRelease = useSaveRelease(repo, editingTag);
  const deleteRelease = useDeleteRelease(repo);
  const [pendingDelete, setPendingDelete] = useState<string | null>(null);
  const [tagError, setTagError] = useState<string | null>(null);
  const [form, setForm] = useState({
    tag_name: "",
    name: "",
    description: "",
    prerelease: false,
  });
  const deferredTag = useDebouncedValue(form.tag_name.trim());
  const tagsQuery = useRepositoryTags(repo, {
    limit: suggestionLimit,
    search: deferredTag,
  });

  function openCreate() {
    setEditingTag(null);
    setTagError(null);
    setForm({ tag_name: "", name: "", description: "", prerelease: false });
    setOpen(true);
  }

  function openEdit(release: Release) {
    setEditingTag(release.tag_name);
    setTagError(null);
    setForm({
      tag_name: release.tag_name,
      name: release.name,
      description: release.description,
      prerelease: release.prerelease,
    });
    setOpen(true);
  }

  function handleSubmit(e: React.FormEvent) {
    e.preventDefault();
    const tagName = form.tag_name.trim();
    if (!tagName) {
      setTagError(t("releases.tagRequired"));
      return;
    }
    setTagError(null);
    saveRelease.mutate(
      {
        tag_name: tagName,
        name: form.name.trim() || tagName,
        description: form.description.trim(),
        prerelease: form.prerelease,
      },
      {
        onSuccess: () => {
          toast.success(
            t(editingTag ? "releases.updated" : "releases.created"),
          );
          setOpen(false);
        },
        onError: (err) => {
          if (editingTag === null && err instanceof ApiError && err.status === 409 &&
              err.message === "release_tag_already_exists") {
            setTagError(t("releases.alreadyExists"));
          } else {
            toast.error(err.message);
          }
        },
      },
    );
  }

  return (
    <div className="space-y-3">
      <div className="flex justify-end">
        <Button
          type="button"

          disabled={!releases.first}
          onClick={openCreate}
        >
          <Plus className="h-4 w-4" aria-hidden />
          {t("releases.create")}
        </Button>
      </div>
      <div
        ref={ref}
        className="flex flex-col sm:max-h-[max(15rem,calc(100dvh_-_12rem))]"
        style={{
          height: releases.total > releases.size || releases.navigation.page > 1
            ? minHeight
            : undefined,
        }}
      >
        <div
          data-page-viewport
          className={releases.navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}
        >
          <QueryState
            data={releases.first ? releases.items : undefined}
            isLoading={releases.pending}
            error={releases.error}
            errorMessage={t("repositoryBrowser.releasesLoadError")}
            onRetry={releases.retry}
            isEmpty={(items) => items.length === 0}
            empty={{ title: t("releases.none") }}
          >
            {(items) => (
              <ResourceList asChild variant="bordered">
                <ul data-page-rows>
                  {items.map((rel) => (
                    <ResourceListRow asChild key={rel.id}>
                      <li className="flex min-w-0 flex-wrap items-start gap-x-3 gap-y-1 text-sm sm:flex-nowrap">
                        <Package
                          className="mt-1 h-4 w-4 shrink-0 text-accent"
                          aria-hidden
                        />
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                            <ResourceListTitle
                              asChild
                              className="min-w-0 break-words"
                            >
                              <span>{rel.name}</span>
                            </ResourceListTitle>
                            {rel.prerelease && (
                              <Badge tone="warning">
                                {t("releases.prerelease")}
                              </Badge>
                            )}
                          </div>
                          <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-text-muted">
                            <span className="flex min-w-0 items-center gap-1 break-all">
                              <Tag className="h-3 w-3 shrink-0" aria-hidden />
                              {rel.tag_name}
                            </span>
                            <time dateTime={rel.created_at}>
                              {formatDate(rel.created_at, i18n.language)}
                            </time>
                          </div>
                          {rel.description && (
                            <Prose asChild>
                              <p className="mt-2 whitespace-pre-wrap break-words">
                                {rel.description}
                              </p>
                            </Prose>
                          )}
                        </div>
                        <ActionGroup
                          align="end"
                          className="w-full shrink-0 sm:w-auto"
                        >
                          <Button
                            variant="ghost"
                            type="button"
                            size="icon"
                            aria-label={`${t("releases.edit")} ${rel.tag_name}`}
                            title={`${t("releases.edit")} ${rel.tag_name}`}
                            onClick={() => openEdit(rel)}
                          >
                            <Pencil className="h-4 w-4" aria-hidden />
                          </Button>
                          <Button
                            size="icon"
                            variant="destructive-outline"
                            type="button"

                            aria-label={`${t("releases.deleteAction")} ${rel.tag_name}`}
                            title={`${t("releases.deleteAction")} ${rel.tag_name}`}
                            disabled={deleteRelease.isPending}
                            onClick={() => setPendingDelete(rel.tag_name)}
                          >
                            <Trash2 className="h-4 w-4" aria-hidden />
                          </Button>
                        </ActionGroup>
                      </li>
                    </ResourceListRow>
                  ))}
                </ul>
              </ResourceList>
            )}
          </QueryState>
        </div>
        {releases.items.length > 0 && (
          <AdaptivePageNavigation
            {...releases.navigation}
            className="shrink-0"
            label={t("releases.pages")}
            separated
            hideSinglePage
          />
        )}
      </div>

      <Dialog
        open={open}
        onOpenChange={(next) => {
          if (!saveRelease.isPending) setOpen(next);
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              {t(editingTag ? "releases.edit" : "releases.create")}
            </DialogTitle>
          </DialogHeader>
          <form
            onSubmit={handleSubmit}
            aria-label={t(editingTag ? "releases.edit" : "releases.create")}
            className="grid gap-3"
          >
            <div className="space-y-1.5">
              <Label htmlFor="rel-tag">{t("releases.tag")}</Label>
              <AutocompleteInput
                id="rel-tag"
                value={form.tag_name}
                onValueChange={(nextValue) => {
                  setForm({ ...form, tag_name: nextValue });
                  setTagError(null);
                }}
                options={
                  tagsQuery.data?.items.map((tag) => ({ value: tag.name, label: tag.name })) ?? []
                }
                readOnly={!!editingTag}
                aria-invalid={!!tagError}
                aria-describedby={tagError ? "rel-tag-error" : undefined}
                placeholder="v1.0.0"
                required
              />

              {tagError && (
                <Notice
                  id="rel-tag-error"
                  role="alert"

                  tone="danger"
                  appearance="inline"
                >
                  {tagError}
                </Notice>
              )}
              {tagsQuery.isLoading && (
                <Notice role="status" tone="neutral" appearance="inline">
                  {t("repositoryBrowser.loadingRefs")}
                </Notice>
              )}
              {(tagsQuery.data?.total ?? 0) > suggestionLimit && (
                <Notice role="status" tone="warning" appearance="inline">
                  {t("repositoryBrowser.refSuggestionsLimited")}
                </Notice>
              )}
              {Boolean(tagsQuery.error) && (
                <Notice
                  role="alert"

                  tone="warning"
                  appearance="panel"
                  actions={
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"

                      onClick={() => void tagsQuery.refetch()}
                    >
                      {t("common.retry")}
                    </Button>
                  }
                >
                  <span>{t("repositoryBrowser.refsUnavailable")}</span>
                </Notice>
              )}
            </div>
            <FormField id="rel-name" label={t("releases.name")}>
              {(baseFieldAttrs) => (
                <Input
                  {...baseFieldAttrs}
                  value={form.name}
                  onChange={(e) => setForm({ ...form, name: e.target.value })}
                />
              )}
            </FormField>
            <FormField id="rel-desc" label={t("releases.description")}>
              {(baseFieldAttrs) => (
                <Textarea
                  {...baseFieldAttrs}
                  rows={4}
                  value={form.description}
                  onChange={(e) =>
                    setForm({ ...form, description: e.target.value })
                  }
                />
              )}
            </FormField>
            <div className="flex items-center gap-2">
              <Checkbox
                id="rel-pre"
                checked={form.prerelease}
                onCheckedChange={(checked) =>
                  setForm({ ...form, prerelease: checked === true })
                }
              />
              <Label htmlFor="rel-pre">{t("releases.prerelease")}</Label>
            </div>
            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                disabled={saveRelease.isPending}
                onClick={() => setOpen(false)}
              >
                {t("common.cancel")}
              </Button>
              <Button type="submit" disabled={saveRelease.isPending}>
                {saveRelease.isPending
                  ? t("common.saving")
                  : t(editingTag ? "common.save" : "common.create")}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      <ConfirmDialog
        open={pendingDelete !== null}
        title={
          pendingDelete
            ? `${t("releases.deleteTitle")} «${pendingDelete}»?`
            : ""
        }
        description={t("releases.deleteConfirm")}
        isPending={deleteRelease.isPending}
        closeOnConfirm={false}
        onOpenChange={(open) => {
          if (open) return;
          setPendingDelete(null);
        }}
        onConfirm={() => {
          if (!pendingDelete) return;
          deleteRelease.mutate(pendingDelete, {
            onSuccess: () => {
              setPendingDelete(null);
              toast.success(t("releases.deleted"));
            },
            onError: (error) => toast.error(error.message),
          });
        }}
        confirmLabel={t("common.delete")}
        pendingLabel={t("common.delete")}
      />
    </div>
  );
}
