import { useMemo } from "react";
import { useNavigate } from "react-router";
import { ArrowLeft } from "lucide-react";
import { Highlight, Prism, type PrismTheme } from "prism-react-renderer";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { useTranslation } from "react-i18next";
import {
  ActionGroup,
  Button,
  Breadcrumbs,
  BreadcrumbItem,
  Card,
  CardContent,
  CardHeader,
  CodeBlock,
  CopyButton,
  Input,
  Label,
  NamespaceLink as Link,
  Notice,
  Prose,
  ResourceListDescription,
  TextLink,
} from "@pdlc/ui/ui";
import { formatBytes } from "@pdlc/ui/lib";
import { useRepositoryBlob } from "@/api/hooks";
import { QueryState } from "@/shared/ui/query-state";

const linesPerPage = 400;
const maxHighlightLength = 128 * 1024;
const syntaxTheme: PrismTheme = {
  plain: { color: "var(--color-text-primary)", backgroundColor: "transparent" },
  styles: [
    {
      types: ["comment", "prolog", "doctype"],
      style: { color: "var(--color-text-muted)" },
    },
    {
      types: ["keyword", "tag", "builtin", "operator"],
      style: { color: "var(--color-accent)" },
    },
    {
      types: ["string", "attr-value", "char"],
      style: { color: "var(--color-success)" },
    },
    {
      types: ["number", "boolean", "constant"],
      style: { color: "var(--color-warning)" },
    },
  ],
};

function languageForPath(path: string) {
  const extension = path.split(".").pop()?.toLowerCase() ?? "";
  return (
    {
      rs: "rust",
      ts: "typescript",
      tsx: "tsx",
      js: "javascript",
      jsx: "jsx",
      json: "json",
      yaml: "yaml",
      yml: "yaml",
      py: "python",
      html: "markup",
      css: "css",
      md: "markdown",
      sql: "sql",
    } as Record<string, string>
  )[extension];
}

export function FilePreview({
  repo,
  revision,
  filePath,
  line,
  sourceView,
  onBack,
  onSourceView,
  lineHref,
  permalink,
  fileHref,
  directoryHref,
}: {
  repo: string;
  revision: string;
  filePath: string;
  line: number;
  sourceView: boolean;
  onBack: () => void;
  onSourceView: (source: boolean) => void;
  lineHref: (line: number) => string;
  permalink: (line: number) => string;
  fileHref: (path: string) => string;
  directoryHref: (path: string) => string;
}) {
  const { t, i18n } = useTranslation();
  const query = useRepositoryBlob(repo, revision, filePath);
  const markdown = /\.(md|markdown)$/i.test(filePath);
  const parts = filePath.split("/");
  return (
    <Card>
      <CardHeader className="min-w-0 flex-row flex-wrap items-center gap-2 text-sm">
        <Button
          type="button"
          variant="ghost"
          size="icon"
          aria-label={t("repositoryBrowser.backToTree")}
          onClick={onBack}
        >
          <ArrowLeft aria-hidden className="h-4 w-4" />
        </Button>
        <Breadcrumbs
          aria-label={t("repositoryBrowser.code")}
          className="min-w-0 flex-1"
        >
          <BreadcrumbItem asChild>
            <Link to={directoryHref("")}>
              {t("repositoryBrowser.rootDirectory")}
            </Link>
          </BreadcrumbItem>
          {parts.map((part, index) =>
            index === parts.length - 1 ? (
              <BreadcrumbItem key={index} asChild current>
                <span className="break-all">{part}</span>
              </BreadcrumbItem>
            ) : (
              <BreadcrumbItem key={index} asChild>
                <Link to={directoryHref(parts.slice(0, index + 1).join("/"))}>
                  {part}
                </Link>
              </BreadcrumbItem>
            ),
          )}
        </Breadcrumbs>
        {query.data && (
          <ResourceListDescription>
            {formatBytes(query.data.size, { locale: i18n.language })} ·{" "}
            {query.data.sha.slice(0, 7)}
          </ResourceListDescription>
        )}
        <CopyButton size="sm" value={permalink(line)}>
          {t("repositoryBrowser.copyPermalink", "Копировать ссылку")}
        </CopyButton>
      </CardHeader>
      <CardContent className="space-y-3">
        <QueryState
          data={query.data}
          isLoading={query.isLoading}
          error={query.error}
          errorMessage={t("repositoryBrowser.fileLoadError")}
          onRetry={() => query.refetch()}
        >
          {(blob) =>
            blob.binary ? (
              <Prose>
                <p>{t("repositoryBrowser.binaryFile")}</p>
              </Prose>
            ) : !blob.content ? (
              <Prose>
                <p>{t("repositoryBrowser.emptyFile")}</p>
              </Prose>
            ) : (
              <>
                {blob.truncated && (
                  <Notice role="status" tone="warning" appearance="inline">
                    {t("repositoryBrowser.truncatedFile")}
                  </Notice>
                )}
                {markdown && (
                  <ActionGroup
                    align="start"
                    role="group"
                    aria-label={t(
                      "repositoryBrowser.markdownMode",
                      "Режим Markdown",
                    )}
                  >
                    <Button
                      size="sm"
                      aria-pressed={!sourceView && !line}
                      variant={!sourceView && !line ? "default" : "outline"}
                      onClick={() => onSourceView(false)}
                    >
                      {t("repositoryBrowser.markdownPreview", "Просмотр")}
                    </Button>
                    <Button
                      size="sm"
                      aria-pressed={Boolean(sourceView || line)}
                      variant={sourceView || line ? "default" : "outline"}
                      onClick={() => onSourceView(true)}
                    >
                      {t("repositoryBrowser.markdownSource", "Исходник")}
                    </Button>
                  </ActionGroup>
                )}
                {markdown && !sourceView && !line ? (
                  <MarkdownPreview
                    content={blob.content}
                    path={filePath}
                    fileHref={fileHref}
                    directoryHref={directoryHref}
                  />
                ) : (
                  <SourceLines
                    content={blob.content}
                    path={filePath}
                    line={line}
                    lineHref={lineHref}
                  />
                )}
              </>
            )
          }
        </QueryState>
      </CardContent>
    </Card>
  );
}

function SourceLines({
  content,
  path,
  line,
  lineHref,
}: {
  content: string;
  path: string;
  line: number;
  lineHref: (line: number) => string;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const lines = useMemo(() => content.split("\n"), [content]);
  const start =
    Math.floor((Math.min(Math.max(1, line), lines.length) - 1) / linesPerPage) *
    linesPerPage;
  const end = Math.min(start + linesPerPage, lines.length);
  const language = languageForPath(path);
  const canHighlight =
    !!language &&
    !!Prism.languages[language] &&
    content.length <= maxHighlightLength;
  function renderLine(number: number, children: React.ReactNode) {
    return (
      <span
        key={number}
        className="flex min-w-max"
        ref={
          number === line
            ? (element) => element?.scrollIntoView?.({ block: "center" })
            : undefined
        }
      >
        <TextLink asChild>
          <Link
            to={lineHref(number)}
            tabIndex={-1}
            className="shrink-0 select-none px-3 text-right"
            style={{ width: `${String(lines.length).length + 3}ch` }}
            aria-label={`${t("repositoryBrowser.line", "Строка")} ${number}`}
            aria-current={line === number ? "location" : undefined}
          >
            {number}
          </Link>
        </TextLink>
        <span
          className={
            line === number
              ? "block min-w-0 flex-1 bg-warning/15"
              : "block min-w-0 flex-1"
          }
        >
          {children || " "}
        </span>
      </span>
    );
  }
  return (
    <div className="space-y-2">
      {line > lines.length && (
        <Notice tone="warning">
          {t(
            "repositoryBrowser.lineUnavailable",
            "Строка отсутствует в доступной части файла.",
          )}
        </Notice>
      )}
      {language && content.length > maxHighlightLength && (
        <Notice tone="neutral">
          {t(
            "repositoryBrowser.highlightLimited",
            "Для большого файла показан текст без подсветки.",
          )}
        </Notice>
      )}
      <form
        className="flex flex-wrap items-end gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          const selected = Number(
            new FormData(event.currentTarget).get("line"),
          );
          if (
            Number.isSafeInteger(selected) &&
            selected >= 1 &&
            selected <= lines.length
          )
            void navigate(lineHref(selected));
        }}
      >
        <div className="space-y-1">
          <Label htmlFor="repository-file-line">
            {t("repositoryBrowser.line", "Строка")}
          </Label>
          <Input
            key={line}
            id="repository-file-line"
            name="line"
            type="number"
            min={1}
            max={lines.length}
            defaultValue={line || ""}
            required
            className="w-28"
          />
        </div>
        <Button type="submit" size="sm" variant="outline">
          {t("repositoryBrowser.goToLine", "Перейти")}
        </Button>
      </form>
      <CodeBlock
        tabIndex={0}
        aria-label={t("repositoryBrowser.filePreview", { path })}
        className="max-h-[70vh]"
        wrap={false}
      >
        <code className="block">
          {canHighlight ? (
            <Highlight code={content} language={language!} theme={syntaxTheme}>
              {({ tokens, getTokenProps }) =>
                tokens.slice(start, end).map((tokensOnLine, index) =>
                  renderLine(
                    start + index + 1,
                    tokensOnLine.map((token, tokenIndex) => (
                      <span key={tokenIndex} {...getTokenProps({ token })} />
                    )),
                  ),
                )
              }
            </Highlight>
          ) : (
            lines
              .slice(start, end)
              .map((text, index) => renderLine(start + index + 1, text))
          )}
        </code>
      </CodeBlock>
      {lines.length > linesPerPage && (
        <div className="flex flex-wrap items-center gap-2 text-sm">
          <Button
            size="sm"
            variant="outline"
            disabled={!start}
            onClick={() =>
              void navigate(lineHref(Math.max(1, start - linesPerPage + 1)))
            }
          >
            {t("common.back")}
          </Button>
          <span>
            {start + 1}–{end} / {lines.length}
          </span>
          <Button
            size="sm"
            variant="outline"
            disabled={end === lines.length}
            onClick={() => void navigate(lineHref(end + 1))}
          >
            {t("repositoryBrowser.nextLines", "Следующие строки")}
          </Button>
        </div>
      )}
    </div>
  );
}

function MarkdownPreview({
  content,
  path,
  fileHref,
  directoryHref,
}: {
  content: string;
  path: string;
  fileHref: (path: string) => string;
  directoryHref: (path: string) => string;
}) {
  const relativeOrigin = "https://repository.invalid";
  const relativeBase = `${relativeOrigin}/${path.split("/").map(encodeURIComponent).join("/")}`;
  function renderLink(href: string | undefined, children: React.ReactNode) {
    if (!href || href.startsWith("#")) return <a href={href}>{children}</a>;
    try {
      const target = new URL(href, relativeBase);
      if (target.origin === relativeOrigin) {
        const targetPath = target.pathname
          .split("/")
          .filter(Boolean)
          .map(decodeURIComponent)
          .join("/");
        const to = target.pathname.endsWith("/")
          ? directoryHref(targetPath)
          : fileHref(targetPath);
        return <Link to={to}>{children}</Link>;
      }
      if (["https:", "http:", "mailto:"].includes(target.protocol))
        return <TextLink href={href}>{children}</TextLink>;
    } catch {
      /* malformed repository link */
    }
    return <span>{children}</span>;
  }
  return (
    <Prose>
      <ReactMarkdown
        skipHtml
        remarkPlugins={[remarkGfm]}
        components={{
          a: ({ href, children }) => renderLink(href, children),
          img: ({ src, alt }) => <>{renderLink(src, alt || src || "")}</>,
        }}
      >
        {content}
      </ReactMarkdown>
    </Prose>
  );
}
