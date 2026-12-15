import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { useQueryClient, type QueryKey } from "@tanstack/react-query";
import {
  ActionGroup, AdaptivePageNavigation, Badge, Button, FormField, Input, NamespaceLink as Link, Notice, Prose, QueryState,
  ResourceList, ResourceListDescription, ResourceListRow, SectionHeader,
  Select, Tabs, TabsContent, TabsList, TabsTrigger, Textarea, TextLink,
} from "@pdlc/ui/ui";
import { isUnknownWriteOutcome, useSessionCommand, withNamespaceLocation } from "@pdlc/ui/lib";
import { usePullReviewContext } from "./queries";
import { api, ApiError, downloadPullPatch, saveDownloadedArtifact } from "@/api/client";
import type { components } from "@/api/schema";
import { useAuth } from "@/shared/auth/auth-provider";
import { useOffsetResults } from "@/shared/lib/offset-results";

type Anchor = { path: string; side: "old" | "new"; line: number };
type CommentInput = {
  operation_id: string; base_sha: string; head_sha: string;
  body: string; severity: string; anchor: Anchor | null;
};
type Comment = components["schemas"]["PullComment"];
type CommentPage = components["schemas"]["PullCommentPage"];
type CheckPage = components["schemas"]["PullCheckPage"];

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
    (input.anchor === null ? comment.anchor == null :
      comment.anchor?.path === input.anchor.path && comment.anchor.side === input.anchor.side &&
      comment.anchor.line === input.anchor.line);
}

function PullReviewList<Row extends { id: string }>({
  queryKey, rowHeight, load, label, errorMessage, emptyTitle, renderRow,
}: {
  queryKey: QueryKey;
  rowHeight: number;
  load: (limit: number, offset: number, signal: AbortSignal) => Promise<{ items: Row[]; total: number }>;
  label: string;
  errorMessage: string;
  emptyTitle: string;
  renderRow: (item: Row) => ReactNode;
}) {
  const [anchor, setAnchor] = useState(0);
  const { ref, minHeight, ...results } = useOffsetResults({
    key: queryKey,
    anchor,
    rowHeight,
    load,
    onOffsetChange: setAnchor,
  });
  const navigation = results.navigation;
  return <div
    ref={ref}
    className="flex flex-col sm:max-h-[max(15rem,calc(100dvh_-_12rem))]"
    style={{
      height: results.size > 1 && (results.total > results.size || navigation.page > 1)
        ? minHeight
        : undefined,
    }}
  >
    <div data-page-viewport className={navigation.mobile ? undefined : "min-h-0 flex-1 overflow-auto"}>
      <QueryState
        data={results.first ? results.items : undefined}
        isLoading={results.pending}
        error={results.error}
        errorMessage={errorMessage}
        onRetry={results.retry}
        isEmpty={(items) => items.length === 0}
        empty={{ title: emptyTitle }}
      >
        {(items) => <ResourceList asChild>
          <ul data-page-rows>
            {items.map((item) => <ResourceListRow asChild key={item.id}>
              <li>{renderRow(item)}</li>
            </ResourceListRow>)}
          </ul>
        </ResourceList>}
      </QueryState>
    </div>
    {results.items.length > 0 && <AdaptivePageNavigation {...navigation} className="shrink-0" label={label} compact hideSinglePage />}
  </div>;
}

function ActorPullComments({ repositoryId, number, repo, namespace, actor }: PullCommentsProps & { actor: string }) {
  const { t } = useTranslation();
  const root = `/catalog/repositories/${repositoryId}/pulls/${number}`;
  const cache = useQueryClient();
  const queryKey = ["pull-comments", repositoryId, number];
  const context = usePullReviewContext(repositoryId, number);
  const headSha = context.data?.head_sha;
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
  const [composing, setComposing] = useState(Boolean(pending));
  const [body, setBody] = useState(() => pending?.body ?? "");
  const [severity, setSeverity] = useState(() => pending?.severity ?? "note");
  const [path, setPath] = useState(() => pending?.anchor?.path ?? "");
  const [side, setSide] = useState<string>(() => pending?.anchor?.side ?? "new");
  const [line, setLine] = useState(() => pending?.anchor ? String(pending.anchor.line) : "");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string>();
  const [saved, setSaved] = useState(false);

  async function submit(event: React.FormEvent) {
    event.preventDefault();
    if ((!context.data && !pending) || saving) return;
    setSaving(true); setError(undefined); setSaved(false);
    let posting = false;
    let input: CommentInput | null = null;
    try {
      input = pending ?? journal.capture({
        operation_id: crypto.randomUUID(), base_sha: context.data!.base_sha,
        head_sha: context.data!.head_sha, body, severity,
        anchor: path ? { path, side: side as Anchor["side"], line: Number(line) } : null,
      });
      const observed = pending ? await api<CommentPage>(`${root}/comments?operation_id=${input.operation_id}`) : undefined;
      if (!observed || (observed.total === 0 && observed.items.length === 0)) {
        posting = true;
        const result = await api<Comment>(`${root}/comments`, { method: "POST", body: JSON.stringify(input) });
        if (!matchesCommand(result, input)) throw new Error("Не удалось подтвердить сохранённое замечание. Проверьте исходную операцию.");
      } else if (observed.total !== 1 || observed.items.length !== 1 || !matchesCommand(observed.items[0], input)) {
        throw new Error("Ответ сверки не соответствует исходному замечанию. Исходная операция сохранена.");
      }
      journal.clear(input); setBody(""); setPath(""); setLine(""); setSaved(true);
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
      <TextLink asChild>
        <Link to={withNamespaceLocation(`/repositories/${encodeURIComponent(repo)}/compare?from=${context.data.base_sha}&to=${context.data.head_sha}`, namespace ?? null)}>
          Открыть diff проверяемой версии
        </Link>
      </TextLink> · {context.data.head_sha}
    </ResourceListDescription>}
    <ActionGroup align="start"><Button variant="outline" disabled={!context.data || downloading} onClick={() => void downloadPatch()}>
      {downloading ? "Скачиваем…" : "Скачать полный diff"}
    </Button></ActionGroup>
    {downloadError && <Notice tone="danger" appearance="inline" role="alert">{downloadError}</Notice>}
    <Tabs defaultValue="comments">
      <TabsList aria-label="Обсуждение и проверки PR">
        <TabsTrigger value="comments">Замечания</TabsTrigger>
        <TabsTrigger value="checks">Проверки</TabsTrigger>
      </TabsList>
      <TabsContent value="checks">
        {context.isError && <Notice tone="danger" appearance="inline">Версия PR недоступна.</Notice>}
        {headSha && (
          <PullReviewList
            key={headSha}
            queryKey={["pull-review-checks", repositoryId, number, headSha]}
            rowHeight={48}
            label="Страницы проверок"
            errorMessage="Не удалось прочитать проверки для этого SHA."
            emptyTitle="Для этой версии готовых проверок нет."
            load={async (limit, offset, signal) => {
              const { items, total } = await api<CheckPage>(`${root}/checks?head_sha=${headSha}&limit=${limit}&offset=${offset}`, { signal });
              return { total, items: items.map((check) => ({ ...check, id: check.pipeline_id })) };
            }}
            renderRow={(check) => <div className="flex flex-wrap items-center justify-between gap-2">
              <TextLink asChild>
                <Link to={withNamespaceLocation(`/pipelines/${check.pipeline_id}`, namespace ?? null)}>Проверка {check.pipeline_id.slice(0, 8)}</Link>
              </TextLink>
              <Badge>{t(`pipelines.${check.status}`)}</Badge>
            </div>}
          />
        )}
      </TabsContent>
      <TabsContent value="comments" className="space-y-4">
        {context.isError && <Notice tone="danger" appearance="inline">Версия PR недоступна. Сохранённые замечания остаются в истории.</Notice>}
        {!composing && <ActionGroup align="start"><Button type="button" variant="outline" onClick={() => setComposing(true)}>
          Новое замечание
        </Button></ActionGroup>}
        {composing && (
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
            {saved && <Notice role="status" tone="success" appearance="inline">Замечание сохранено.</Notice>}
            {pending && !saving && <Notice appearance="inline">Результат записи пока неизвестен. Повтор сохранит тот же ключ и текст.</Notice>}
            <ActionGroup align="start">
              <Button type="submit" disabled={saving || (!pending && (!context.data || !body.trim()))}>
                {saving ? "Сохраняем…" : pending ? "Повторить сохранение" : "Добавить замечание"}
              </Button>
              {!pending && <Button type="button" variant="outline" disabled={saving} onClick={() => setComposing(false)}>
                Свернуть форму
              </Button>}
            </ActionGroup>
          </form>
        )}
        <PullReviewList
          queryKey={queryKey}
          rowHeight={120}
          label="Страницы замечаний"
          errorMessage="Не удалось прочитать замечания."
          emptyTitle="Замечаний пока нет."
          load={(limit, offset, signal) => api<CommentPage>(`${root}/comments?limit=${limit}&offset=${offset}`, { signal })}
          renderRow={(comment) => {
            const outdated = context.data && (comment.base_sha !== context.data.base_sha || comment.head_sha !== context.data.head_sha);
            return <div className="min-w-0 space-y-2 break-words" id={`comment-${comment.id}`}>
              <p>{comment.author ?? "Участник"} · {new Date(comment.created_at).toLocaleString("ru-RU")} · <Badge>{comment.severity === "note" ? "Примечание" : comment.severity}</Badge>
                {outdated && <Badge>Предыдущая версия</Badge>}</p>
              {comment.anchor && <TextLink asChild>
                <Link to={withNamespaceLocation(`/repositories/${encodeURIComponent(repo)}/compare?from=${comment.base_sha}&to=${comment.head_sha}`, namespace ?? null)}>
                  {comment.anchor.path}:{comment.anchor.line} · {comment.anchor.side === "old" ? "до изменения" : "после изменения"}
                </Link>
              </TextLink>}
              <Prose><p className="whitespace-pre-wrap">{comment.body}</p></Prose>
              <ResourceListDescription technical>Commit: {comment.head_sha}</ResourceListDescription>
            </div>;
          }}
        />
      </TabsContent>
    </Tabs>
  </section>;
}
