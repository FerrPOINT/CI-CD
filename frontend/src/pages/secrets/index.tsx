import { ContentSection } from "@pdlc/ui/ui";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { useParams } from "react-router";
import {
  Eye,
  EyeOff,
  KeyRound,
  Plus,
  RotateCw,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import {
  DescriptionItem,
  ResourceListTitle,
  ActionGroup,
  AdaptivePageNavigation,
  PageHeader,
  toast,
  Button,
  Input,
  InputWithAction,
  Label,
  ResourceList,
  ResourceListRow,
  ConfirmDialog,
  SearchInput,
  Notice,
  EmptyState,
  UnsavedChangesGuard,
} from "@pdlc/ui/ui";
import {
  useDeleteSecret,
  useSecretKey,
  useSecrets,
  useUpsertSecret,
} from "@/api/hooks";
import type { SecretMetadata } from "@/api/types";

import { QueryState } from "@/shared/ui/query-state";

const emptyForm = { key: "", value: "" };

export function SecretsPage() {
  const { t } = useTranslation();
  const { projectId } = useParams();
  const upsert = useUpsertSecret(projectId);
  const remove = useDeleteSecret();
  const [showForm, setShowForm] = useState(false);
  const [editingKey, setEditingKey] = useState<string | null>(null);
  const [form, setForm] = useState(emptyForm);
  const [showValue, setShowValue] = useState(false);
  const [saveError, setSaveError] = useState("");
  const [pendingDelete, setPendingDelete] = useState<SecretMetadata | null>(
    null,
  );
  const [deleteError, setDeleteError] = useState("");
  const [search, setSearch] = useState("");
  const [offset, setOffset] = useState(0);
  const keyRef = useRef<HTMLInputElement>(null);
  const valueRef = useRef<HTMLInputElement>(null);

  const { ref, minHeight, ...list } = useSecrets(projectId, {
    search,
    anchor: offset,
    onOffsetChange: setOffset,
  });
  const visibleSecrets = list.items;
  const keyToCheck = showForm && editingKey === null ? form.key.trim() : "";
  const existing = useSecretKey(projectId, keyToCheck, Boolean(keyToCheck));
  const keyUnconfirmed = Boolean(keyToCheck && !existing.isSuccess);
  const isReplacing = editingKey !== null || existing.data === true;

  useEffect(() => {
    if (showForm) (editingKey === null ? keyRef : valueRef).current?.focus();
  }, [showForm, editingKey]);

  function closeForm() {
    setShowForm(false);
    setEditingKey(null);
    setForm(emptyForm);
    setShowValue(false);
    setSaveError("");
  }

  function openNewForm() {
    if (showForm && editingKey === null) {
      closeForm();
      return;
    }
    setForm(emptyForm);
    setEditingKey(null);
    setShowValue(false);
    setSaveError("");
    setShowForm(true);
  }

  function openReplaceForm(secret: SecretMetadata) {
    setForm({ key: secret.key, value: "" });
    setEditingKey(secret.key);
    setShowValue(false);
    setSaveError("");
    setShowForm(true);
  }

  function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const key = form.key.trim();
    if (!key || !form.value || upsert.isPending || keyUnconfirmed) return;
    setSaveError("");
    upsert.mutate(
      { key, value: form.value },
      {
        onSuccess: () => {
          closeForm();
          setSearch(key);
          setOffset(0);
          toast.success(t(isReplacing ? "secrets.replaced" : "secrets.saved"));
        },
        onError: () => setSaveError(t("secrets.saveError")),
      },
    );
  }

  return (
    <div className="min-w-0 space-y-5">
      <UnsavedChangesGuard
        when={
          showForm && (form.value !== "" || form.key !== (editingKey ?? ""))
        }
      />
      <PageHeader
        title={t("secrets.title")}
        actions={
          <>
            <Button
              type="button"
              size="sm"

              aria-expanded={showForm && editingKey === null}
              disabled={upsert.isPending}
              onClick={openNewForm}
            >
              <Plus className="h-4 w-4" aria-hidden />
              {t("secrets.add")}
            </Button>
          </>
        }
      />

      <Notice appearance="inline" separated icon={<ShieldCheck aria-hidden />}>
        <p>{t("secrets.encryptedNotice")}</p>
      </Notice>

      {showForm && (
        <ContentSection asChild dividers="end">
          <form
            onSubmit={handleSubmit}
            aria-label={t(
              editingKey !== null ? "secrets.replace" : "secrets.add",
            )}
            aria-busy={upsert.isPending}
            className="grid gap-3 sm:grid-cols-2"
          >
            <div className="min-w-0 space-y-1.5">
              {editingKey !== null ? (
                <dl>
                  <DescriptionItem label={t("secrets.key")} technical>
                    {form.key}
                  </DescriptionItem>
                </dl>
              ) : (
                <>
                  <Label htmlFor="secret-key">{t("secrets.key")}</Label>
                  <Input
                    id="secret-key"
                    ref={keyRef}
                    className="min-w-0"
                    required
                    disabled={upsert.isPending}
                    autoComplete="off"
                    placeholder="DATABASE_PASSWORD"
                    value={form.key}
                    onChange={(event) => {
                      setForm({ ...form, key: event.target.value });
                      setSaveError("");
                    }}
                  />
                </>
              )}
            </div>
            <div className="min-w-0 space-y-1.5">
              <Label htmlFor="secret-value">{t("secrets.value")}</Label>
              <InputWithAction
                id="secret-value"
                ref={valueRef}
                type={showValue ? "text" : "password"}
                className="min-w-0"
                required
                disabled={upsert.isPending}
                autoComplete="new-password"
                value={form.value}
                onChange={(event) => {
                  setForm({ ...form, value: event.target.value });
                  setSaveError("");
                }}
                action={{
                  label: t(
                    showValue ? "secrets.hideValue" : "secrets.showValue",
                  ),
                  pressed: showValue,
                  onAction: () => setShowValue(!showValue),
                  icon: showValue ? (
                    <EyeOff className="h-4 w-4" aria-hidden />
                  ) : (
                    <Eye className="h-4 w-4" aria-hidden />
                  ),
                }}
              />
            </div>
            {keyToCheck && existing.isError && (
              <Notice
                tone="danger"
                role="alert"
                actions={
                  <Button
                    variant="outline"
                    onClick={() => void existing.refetch()}
                  >
                    {t("common.retry")}
                  </Button>
                }
              >
                {t("secrets.keyCheckError")}
              </Notice>
            )}
            {isReplacing && (
              <p className="text-xs text-text-secondary sm:col-span-2">
                {t("secrets.replaceWarning")}
              </p>
            )}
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

                disabled={upsert.isPending}
                onClick={closeForm}
              >
                {t("common.cancel")}
              </Button>
              <Button
                type="submit"

                disabled={
                  upsert.isPending ||
                  !form.key.trim() ||
                  !form.value ||
                  keyUnconfirmed
                }
              >
                {t(isReplacing ? "secrets.replace" : "secrets.save")}
              </Button>
            </ActionGroup>
          </form>
        </ContentSection>
      )}

      <section aria-label={t("secrets.title")} className="space-y-3">
        <div className="max-w-xl">
          <SearchInput
            aria-label={t("secrets.search")}
            placeholder={t("secrets.search")}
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
              errorMessage={t("secrets.loadError")}
              isEmpty={(page) =>
                !search.trim() && page.items.length === 0 && list.offset === 0
              }
              empty={{ title: t("secrets.empty") }}
              onRetry={list.retry}
            >
              {() => (
                <>
                  <p className="text-xs text-text-muted">
                    {t("secrets.shown", {
                      count: visibleSecrets.length,
                    })}
                  </p>
                  {visibleSecrets.length === 0 ? (
                    <div role="status">
                      <EmptyState message={t("secrets.noMatches")} />
                    </div>
                  ) : (
                    <ResourceList asChild>
                      <ul data-page-rows>
                        {visibleSecrets.map((secret) => (
                          <ResourceListRow asChild key={secret.id}>
                            <li className="flex min-w-0 items-center gap-2">
                              <KeyRound
                                className="h-4 w-4 shrink-0 text-accent"
                                aria-hidden
                              />
                              <div className="min-w-0 flex-1">
                                <ResourceListTitle asChild technical>
                                  <p className="break-all">{secret.key}</p>
                                </ResourceListTitle>
                                <time
                                  dateTime={secret.updated_at}
                                  title={new Date(
                                    secret.updated_at,
                                  ).toLocaleString()}
                                  className="text-xs text-text-muted"
                                >
                                  <span className="sr-only sm:not-sr-only">
                                    {t("secrets.updated")}:{" "}
                                  </span>
                                  {new Date(secret.updated_at).toLocaleString(
                                    undefined,
                                    { dateStyle: "short", timeStyle: "short" },
                                  )}
                                </time>
                              </div>
                              <Button
                                variant="ghost"
                                type="button"
                                aria-label={t("secrets.replaceFor", {
                                  name: secret.key,
                                })}
                                title={t("secrets.replaceFor", {
                                  name: secret.key,
                                })}
                                disabled={upsert.isPending}
                                size="icon"
                                className="shrink-0"
                                onClick={() => openReplaceForm(secret)}
                              >
                                <RotateCw className="h-4 w-4" aria-hidden />
                              </Button>
                              <Button
                                size="icon"
                                variant="destructive-outline"
                                type="button"
                                aria-label={t("secrets.deleteFor", {
                                  name: secret.key,
                                })}
                                title={t("secrets.deleteFor", {
                                  name: secret.key,
                                })}
                                disabled={remove.isPending}
                                className="shrink-0"
                                onClick={() => {
                                  setPendingDelete(secret);
                                  setDeleteError("");
                                }}
                              >
                                <Trash2 className="h-4 w-4" aria-hidden />
                              </Button>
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
              label={t("secrets.pages")}
              previousLabel={t("secrets.previous")}
              nextLabel={t("secrets.next")}
            />
          )}
        </div>
      </section>

      <ConfirmDialog
        open={pendingDelete !== null}
        title={
          pendingDelete
            ? `${t("secrets.deleteConfirm")} "${pendingDelete.key}"?`
            : ""
        }
        description={t("secrets.deleteWarning")}
        error={deleteError || undefined}
        isPending={remove.isPending}
        closeOnConfirm={false}
        onOpenChange={(open) => {
          if (open) return;
          setPendingDelete(null);
          setDeleteError("");
        }}
        onConfirm={() => {
          if (!pendingDelete || remove.isPending) return;
          setDeleteError("");
          remove.mutate(pendingDelete.id, {
            onSuccess: () => {
              setPendingDelete(null);
              toast.success(t("secrets.deleted"));
            },
            onError: () => setDeleteError(t("secrets.deleteError")),
          });
        }}
        confirmLabel={t("common.delete")}
        pendingLabel={t("common.delete")}
      />
    </div>
  );
}
