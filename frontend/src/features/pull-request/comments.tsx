import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ActionGroup, Badge, Button, FormField, Input, Notice, Prose,
  ResourceList, ResourceListDescription, ResourceListRow, SectionHeader,
  Select, Textarea, TextLink,
} from "@pdlc/ui/ui";
import { isUnknownWriteOutcome, useSessionCommand, withNamespaceLocation } from "@pdlc/ui/lib";
import { usePullReviewContext } from "@/api/hooks";
import { api, ApiError, downloadPullPatch, saveDownloadedArtifact } from "@/api/client";
import type { Status } from "@/api/types";
import { useAuth } from "@/shared/auth/auth-provider";

type Anchor = { path: string; side: "old" | "new"; line: number };
type CommentInput = {
  operation_id: string; base_sha: string; head_sha: string;
  body: string; severity: string; anchor: Anchor | null;
};
type Comment = CommentInput & { id: string; author: string | null; created_at: string };

type PullCommentsProps = {
  repositoryId: string; number: number; repo: string;
  namespace?: { registry_instance_id: string; namespace_id: string } | null;
};

export function PullComments(props: PullCommentsProps) {
  const { session } = useAuth();
  if (!session?.subject) return <Notice tone="danger">Требуется действующая SSO-сессия.</Notice>;
  return <ActorPullComments key={`${session.subject}:${props.repositoryId}:${props.number}`} actor={session.subject} {...props} />;
}

function matchesCommand(comment: Comment, input: CommentInput): boolean {
  return comment.operation_id === input.operation_id &&
    comment.base_sha === input.base_sha && comment.head_sha === input.head_sha &&
    comment.body === input.body && comment.severity === input.severity &&
    (input.anchor === null ? comment.anchor === null :
      comment.anchor?.path === input.anchor.path && comment.anchor.side === input.anchor.side &&
      comment.anchor.line === input.anchor.line);
}

function ActorPullComments({ repositoryId, number, repo, namespace, actor }: PullCommentsProps & { actor: string }) {
  const { t } = useTranslation();
  const root = `/catalog/repositories/${repositoryId}/pulls/${number}`;
  const cache = useQueryClient();
  const queryKey = ["pull-comments", repositoryId, number];
  const context = usePullReviewContext(repositoryId, number);
  const comments = useQuery({ queryKey, queryFn: async ({ signal }) => {
    const all: Comment[] = [];
    for (let offset = 0; ; offset += 100) {
      const page = await api<Comment[]>(`${root}/comments?limit=100&offset=${offset}`, { signal });
      all.push(...page);
      if (page.length < 100) return all;
    }
  }});
  const headSha = context.data?.head_sha;
  const checks = useQuery({
    queryKey: ["pull-review-checks", repositoryId, number, headSha], enabled: Boolean(headSha),
    queryFn: async ({ signal }) => {
      const all: { pipeline_id: string; commit_sha: string; status: Status }[] = [];
      for (let offset = 0; ; offset += 100) {
        const page = await api<typeof all>(`${root}/checks?head_sha=${headSha}&limit=100&offset=${offset}`, { signal });
        all.push(...page);
        if (page.length < 100) return all;
      }
    },
  });
  const [downloading, setDownloading] = useState(false);
  const [downloadError, setDownloadError] = useState<string>();
  async function downloadPatch() {
    if (!context.data || downloading) return;
    setDownloading(true); setDownloadError(undefined);
    try {
      const patch = await downloadPullPatch(repositoryId, number, context.data.base_sha, context.data.head_sha);
      saveDownloadedArtifact(patch);
    } catch (failure) {
      setDownloadError(failure instanceof Error ? failure.message : "Не удалось скачать diff");
    } finally { setDownloading(false); }
  }
  const journal = useSessionCommand<CommentInput>(`forge:pull-comment:${actor}:${repositoryId}:${number}`);
  const pending = journal.command;
  const [body, setBody] = useState(() => pending?.body ?? "");
  const [severity, setSeverity] = useState(() => pending?.severity ?? "note");
  const [path, setPath] = useState(() => pending?.anchor?.path ?? "");
  const [side, setSide] = useState<string>(() => pending?.anchor?.side ?? "new");
  const [line, setLine] = useState(() => pending?.anchor ? String(pending.anchor.line) : "");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string>();

  async function submit(event: React.FormEvent) {
    event.preventDefault();
    if ((!context.data && !pending) || saving) return;
    setSaving(true); setError(undefined);
    let posting = false;
    let input: CommentInput | null = null;
    try {
      input = pending ?? journal.capture({
        operation_id: crypto.randomUUID(), base_sha: context.data!.base_sha,
        head_sha: context.data!.head_sha, body, severity,
        anchor: path ? { path, side: side as Anchor["side"], line: Number(line) } : null,
      });
      const observed = pending ? await api<Comment[]>(`${root}/comments?operation_id=${input.operation_id}`) : [];
      if (observed.length === 0) {
        posting = true;
        const saved = await api<Comment>(`${root}/comments`, { method: "POST", body: JSON.stringify(input) });
        if (!matchesCommand(saved, input)) throw new Error("Не удалось подтвердить сохранённое замечание. Проверьте исходную операцию.");
      } else if (observed.length !== 1 || !matchesCommand(observed[0], input)) {
        throw new Error("Ответ сверки не соответствует исходному замечанию. Исходная операция сохранена.");
      }
      journal.clear(input); setBody(""); setPath(""); setLine("");
      await cache.invalidateQueries({ queryKey });
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : "Не удалось сохранить замечание");
      if (posting && input && failure instanceof ApiError && failure.kind === "api" && !isUnknownWriteOutcome(failure)) {
        journal.clear(input);
        await context.refetch();
      }
    } finally { setSaving(false); }
  }

  return <section className="space-y-4" aria-label="Замечания к PR">
    <SectionHeader title="Замечания к PR" />
    {context.data && <ResourceListDescription technical>
      <TextLink href={withNamespaceLocation(`/repositories/${encodeURIComponent(repo)}/compare?from=${context.data.base_sha}&to=${context.data.head_sha}`, namespace ?? null)}>
        Открыть diff проверяемой версии
      </TextLink> · {context.data.head_sha}
    </ResourceListDescription>}
    <ActionGroup align="start"><Button variant="outline" disabled={!context.data || downloading} onClick={() => void downloadPatch()}>
      {downloading ? "Скачиваем…" : "Скачать полный diff"}
    </Button></ActionGroup>
    {downloadError && <Notice tone="danger" appearance="inline" role="alert">{downloadError}</Notice>}
    <SectionHeader title="Готовые проверки этой версии" />
    {checks.isError && <Notice tone="danger" appearance="inline">Не удалось прочитать проверки для этого SHA.</Notice>}
    {checks.isSuccess && checks.data.length === 0 && <ResourceListDescription>Для этой версии готовых проверок нет.</ResourceListDescription>}
    <ResourceList>{checks.data?.map((check) => <ResourceListRow key={check.pipeline_id}>
      <TextLink href={withNamespaceLocation(`/pipelines/${check.pipeline_id}`, namespace ?? null)}>Проверка {check.pipeline_id.slice(0, 8)}</TextLink>
      <Badge>{t(`pipelines.${check.status}`)}</Badge>
    </ResourceListRow>)}</ResourceList>
    <SectionHeader title="Сохранённые замечания" />
    {comments.isError && <Notice tone="danger" appearance="inline" role="alert">Не удалось прочитать замечания.</Notice>}
    <ResourceList>
      {comments.data?.map((comment) => {
        const outdated = context.data && (comment.base_sha !== context.data.base_sha || comment.head_sha !== context.data.head_sha);
        return <ResourceListRow key={comment.id}>
          <div className="min-w-0 space-y-2" id={`comment-${comment.id}`}>
            <p>{comment.author ?? "Участник"} · {new Date(comment.created_at).toLocaleString("ru-RU")} · <Badge>{comment.severity === "note" ? "Примечание" : comment.severity}</Badge>
              {outdated && <Badge>Предыдущая версия</Badge>}</p>
            {comment.anchor && <TextLink href={withNamespaceLocation(`/repositories/${encodeURIComponent(repo)}/compare?from=${comment.base_sha}&to=${comment.head_sha}`, namespace ?? null)}>
              {comment.anchor.path}:{comment.anchor.line} · {comment.anchor.side === "old" ? "до изменения" : "после изменения"}
            </TextLink>}
            <Prose><p className="whitespace-pre-wrap">{comment.body}</p></Prose>
            <ResourceListDescription technical>Commit: {comment.head_sha}</ResourceListDescription>
          </div>
        </ResourceListRow>;
      })}
    </ResourceList>
    {context.isError && <Notice tone="danger" appearance="inline">Версия PR недоступна. Сохранённые замечания остаются в истории.</Notice>}
    <form onSubmit={(event) => void submit(event)} className="space-y-3" aria-label="Новое замечание">
      <FormField id={`comment-body-${repositoryId}`} label="Замечание" required>
        {(attrs) => <Textarea {...attrs} value={body} disabled={Boolean(pending)} onChange={(event) => setBody(event.target.value)} />}
      </FormField>
      <div className="grid gap-3 sm:grid-cols-2">
        <FormField id={`comment-severity-${repositoryId}`} label="Важность">
          {(attrs) => <Select {...attrs} value={severity} disabled={Boolean(pending)} onValueChange={setSeverity}
            options={[{ value: "note", label: "Примечание" }, ...["P0", "P1", "P2", "P3"].map((value) => ({ value, label: value }))]} />}
        </FormField>
        <FormField id={`comment-path-${repositoryId}`} label="Файл" hint="Оставьте пустым для общего замечания">
          {(attrs) => <Input {...attrs} value={path} disabled={Boolean(pending)} onChange={(event) => setPath(event.target.value)} />}
        </FormField>
        {path && <>
          <FormField id={`comment-side-${repositoryId}`} label="Сторона diff">
            {(attrs) => <Select {...attrs} value={side} disabled={Boolean(pending)} onValueChange={setSide}
              options={[{ value: "old", label: "До изменения" }, { value: "new", label: "После изменения" }]} />}
          </FormField>
          <FormField id={`comment-line-${repositoryId}`} label="Строка" required>
            {(attrs) => <Input {...attrs} type="number" min={1} value={line} disabled={Boolean(pending)} onChange={(event) => setLine(event.target.value)} />}
          </FormField>
        </>}
      </div>
      {error && <Notice role="alert" tone="danger" appearance="inline">{error}</Notice>}
      {pending && !saving && <Notice appearance="inline">Результат записи пока неизвестен. Повтор сохранит тот же ключ и текст.</Notice>}
      <ActionGroup align="start"><Button type="submit" disabled={saving || (!pending && (!context.data || !body.trim()))}>
        {saving ? "Сохраняем…" : pending ? "Повторить сохранение" : "Добавить замечание"}
      </Button></ActionGroup>
    </form>
  </section>;
}
