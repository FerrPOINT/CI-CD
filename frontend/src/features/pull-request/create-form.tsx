import { ActionGroup, AutocompleteInput, Button, ContentSection, FormField, Input, Notice, Textarea, toast } from "@pdlc/ui/ui";
import { useDebouncedValue } from "@pdlc/ui/lib";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "@/api/client";
import { useRepositoryRefs } from "@/api/hooks";
import { currentSession } from "@/api/auth";
import { useCreatePullRequest } from "./queries";

export function CreatePullRequestForm({
  repo,
  onClose,
  initialSource = "",
  initialTarget = "",
  onCreated,
  onPendingChange,
}: {
  repo: string;
  onClose: () => void;
  initialSource?: string;
  initialTarget?: string;
  onCreated?: () => void;
  onPendingChange?: (pending: boolean) => void;
}) {
  const { t } = useTranslation();
  const createPullRequest = useCreatePullRequest(repo);
  const [form, setForm] = useState({
    task: "",
    title: "",
    description: "",
    source_branch: initialSource,
    target_branch: initialTarget,
  });
  const [resolvingTask, setResolvingTask] = useState(false);
  const pending = resolvingTask || createPullRequest.isPending;
  useEffect(() => onPendingChange?.(pending), [onPendingChange, pending]);
  const deferredSource = useDebouncedValue(form.source_branch.trim());
  const deferredTarget = useDebouncedValue(form.target_branch.trim());
  const sourceRefs = useRepositoryRefs(repo, {
    kind: "branch",
    limit: 50,
    search: deferredSource,
  });
  const targetRefs = useRepositoryRefs(repo, {
    kind: "branch",
    limit: 50,
    search: deferredTarget,
  });
  const refsLoading = sourceRefs.isLoading || targetRefs.isLoading;
  const refsError = sourceRefs.error || targetRefs.error;
  const sameBranch = Boolean(
    form.source_branch.trim() &&
    form.source_branch.trim() === form.target_branch.trim(),
  );

  async function handleSubmit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (
      sameBranch ||
      !form.task.trim() ||
      !form.title.trim() ||
      !form.source_branch.trim() ||
      !form.target_branch.trim()
    )
      return;
    setResolvingTask(true);
    try {
      const selected = await api<{
        task: { tracker_instance_id: string; task_id: string };
      }>(
        `/repos/${encodeURIComponent(repo)}/task?identifier=${encodeURIComponent(form.task.trim())}`,
      );
      createPullRequest.mutate(
        {
          primary_task: selected.task,
          repository_name: repo,
          title: form.title.trim(),
          description: form.description.trim() || undefined,
          source_branch: form.source_branch.trim(),
          target_branch: form.target_branch.trim(),
          author: currentSession()?.username,
        },
        {
          onSuccess: () => {
            toast.success(t("pulls.created"));
            if (onCreated) onCreated();
            else onClose();
          },
          onError: (error) => toast.error(error.message),
        },
      );
    } catch (error) {
      toast.error(
        error instanceof Error ? error.message : "Не удалось выбрать задачу",
      );
    } finally {
      setResolvingTask(false);
    }
  }

  return (
    <ContentSection asChild dividers="both">
      <form
        aria-label={t("pulls.create")}
        onSubmit={handleSubmit}
        className="grid gap-4 sm:grid-cols-2"
      >
        <FormField
          id="pr-task"
          label="Задача"
          required
          hint="Номер задачи из Tracker, например PROJECT-123"
        >
          {(attrs) => (
            <Input
              {...attrs}
              value={form.task}
              disabled={resolvingTask || createPullRequest.isPending}
              onChange={(event) =>
                setForm({ ...form, task: event.target.value })
              }
            />
          )}
        </FormField>
        <div className="sm:col-span-2">
          <FormField id="pr-title" label={t("pulls.titleField")} required>
            {(attrs) => (
              <Input
                {...attrs}
                value={form.title}
                onChange={(event) =>
                  setForm({ ...form, title: event.target.value })
                }
              />
            )}
          </FormField>
        </div>
        <FormField id="pr-source" label={t("pulls.sourceBranch")} required>
          {(attrs) => (
            <AutocompleteInput
              {...attrs}
              options={
                sourceRefs.data?.items.map((ref) => ({ value: ref.name, label: ref.name })) ?? []
              }
              className="font-mono"
              value={form.source_branch}
              onValueChange={(nextValue) =>
                setForm({ ...form, source_branch: nextValue })
              }
            />
          )}
        </FormField>
        <FormField id="pr-target" label={t("pulls.targetBranch")} required>
          {(attrs) => (
            <AutocompleteInput
              {...attrs}
              options={
                targetRefs.data?.items.map((ref) => ({ value: ref.name, label: ref.name })) ?? []
              }
              className="font-mono"
              value={form.target_branch}
              onValueChange={(nextValue) =>
                setForm({ ...form, target_branch: nextValue })
              }
            />
          )}
        </FormField>
        {sameBranch && (
          <Notice
            role="alert"
            tone="danger"
            appearance="inline"
            className="sm:col-span-2"
          >
            {t("pulls.branchesMustDiffer")}
          </Notice>
        )}
        {refsLoading && (
          <Notice
            role="status"
            tone="neutral"
            appearance="inline"
            className="sm:col-span-2"
          >
            {t("pulls.loadingRefs")}
          </Notice>
        )}
        {((sourceRefs.data?.total ?? 0) > 50 ||
          (targetRefs.data?.total ?? 0) > 50) && (
          <Notice
            role="status"
            tone="neutral"
            appearance="inline"
            className="sm:col-span-2"
          >
            {t("pulls.refSuggestionsLimited")}
          </Notice>
        )}
        {Boolean(refsError) && (
          <Notice
            tone="warning"
            appearance="inline"
            role="alert"
            className="sm:col-span-2"
            actions={
              <Button
                type="button"
                size="sm"
                variant="outline"

                onClick={() => {
                  if (sourceRefs.error) void sourceRefs.refetch();
                  if (targetRefs.error) void targetRefs.refetch();
                }}
              >
                {t("common.retry")}
              </Button>
            }
          >
            {t("pulls.refsUnavailable")}
          </Notice>
        )}
        <div className="sm:col-span-2">
          <FormField id="pr-description" label={t("pulls.descriptionField")}>
            {(attrs) => (
              <Textarea
                {...attrs}
                rows={3}
                value={form.description}
                onChange={(event) =>
                  setForm({ ...form, description: event.target.value })
                }
              />
            )}
          </FormField>
        </div>
        <ActionGroup align="start" className="sm:col-span-2">
          <Button
            type="submit"

            disabled={
              resolvingTask || createPullRequest.isPending || sameBranch
            }
          >
            {t("pulls.create")}
          </Button>
          <Button
            type="button"
            variant="ghost"
            disabled={pending}
            onClick={onClose}
          >
            {t("common.cancel")}
          </Button>
        </ActionGroup>
      </form>
    </ContentSection>
  );
}
