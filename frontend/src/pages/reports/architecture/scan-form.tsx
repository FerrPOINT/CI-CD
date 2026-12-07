import { useId, useState, type FormEvent } from "react";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { transportViewSelection, useSessionCommand, useViewSearch } from "@pdlc/ui/lib";
import { Button, Input, Notice, SearchableSelect, Select } from "@pdlc/ui/ui";
import { useAuth } from "@/shared/auth/auth-provider";
import { ApiError, api } from "@/api/client";
import { listConfigurations, useConfiguration } from "@/api/delivery-configurations";
import { useRepositoryRefs } from "@/api/hooks";
import type { components } from "@/api/schema";
import { useNamespaceRef } from "@/widgets/namespace-context";

type Repository = components["schemas"]["CatalogRepository"];
type ScanSource = { project_id: string; commit: string };
type Source = { repository: Repository; configuration: string; commit: string };
type Command = { key: string; sources: ScanSource[] };

const pageSize = 30;
const commitPattern = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;

export function ScanForm({ projectId, onAccepted }: {
  projectId: string;
  onAccepted: (scan: string) => void;
}) {
  const { t } = useTranslation();
  const { session } = useAuth();
  const { ref } = useNamespaceRef();
  const configuration = useConfiguration(projectId, ref);
  const journal = useSessionCommand<Command>(`forge:architecture:${session?.subject}:${projectId}`);
  const [sources, setSources] = useState<Source[]>([]);
  const [draft, setDraft] = useState<Repository>();
  const [search, setSearch] = useState("");
  const [offset, setOffset] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const view = useViewSearch();
  const catalog = useQuery({
    queryKey: ["architecture-catalog", session?.subject, view, offset, search],
    queryFn: ({ signal }) =>
      api<components["schemas"]["CatalogPage"]>(
        transportViewSelection(
          `/catalog/repositories?${new URLSearchParams({ limit: String(pageSize), offset: String(offset), search })}`,
          view,
        ),
        { signal },
      ),
    enabled: !journal.command,
    retry: false,
  });
  const label = (name: string) => t(`reports.architecture.${name}`);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy || !session?.subject) return;
    const command = journal.capture({
      key: crypto.randomUUID(),
      sources: sources.map((source) => ({
        project_id: source.configuration,
        commit: source.commit,
      })),
    });
    setBusy(true);
    setError(false);
    try {
      const { id } = await api<components["schemas"]["Reservation"]>(
        `/projects/${projectId}/reports/architecture/scans`,
        {
          method: "POST",
          headers: { "Idempotency-Key": command.key },
          body: JSON.stringify({ sources: command.sources }),
        },
      );
      onAccepted(id);
      journal.clear(command);
      setSources([]);
    } catch (reason) {
      if (reason instanceof ApiError && [400, 403, 409].includes(reason.status)) {
        journal.clear(command);
      }
      setError(true);
    } finally {
      setBusy(false);
    }
  }

  return (
    <form className="space-y-3" onSubmit={(event) => void submit(event)}>
      {!journal.command && (
        <>
          <SearchableSelect
            label={label("repository")}
            placeholder={label("chooseRepository")}
            value={draft?.id ?? ""}
            selectedLabel={draft?.public_name}
            allowEmpty={false}
            disabled={catalog.isError}
            options={(catalog.data?.items ?? [])
              .filter((repository) =>
                repository.kind === "hosted" && repository.ready &&
                !sources.some((source) => source.repository.id === repository.id),
              )
              .map((repository) => ({ value: repository.id, label: repository.public_name }))}
            search={search}
            onSearch={(value) => {
              setSearch(value);
              setOffset(0);
            }}
            total={catalog.data?.total ?? 0}
            offset={offset}
            pageSize={pageSize}
            onPage={setOffset}
            onChange={(value) => setDraft(catalog.data?.items.find(({ id }) => id === value))}
          />
          {catalog.isError && <p role="alert">{label("loadFailed")}</p>}
          {draft && (
            <SourceFields
              key={draft.id}
              repository={draft}
              defaultConfiguration={configuration.data?.repository_id === draft.id ? projectId : ""}
              onAdd={(source) => {
                setSources((current) => [...current, source]);
                setDraft(undefined);
              }}
            />
          )}
          {sources.map((source) => (
            <div className="flex flex-wrap items-center gap-2 text-sm" key={source.repository.id}>
              <span>{source.repository.public_name}</span>
              <code className="break-all">{source.commit}</code>
              <Button
                type="button"
                variant="ghost"
                onClick={() => setSources((current) => current.filter((entry) => entry !== source))}
              >
                {label("remove")}
              </Button>
            </div>
          ))}
        </>
      )}
      {error && <Notice role="alert" tone="danger">{label("startFailed")}</Notice>}
      <Button type="submit" disabled={busy || (!journal.command && sources.length === 0)}>
        {label(journal.command && !busy ? "retry" : "start")}
      </Button>
    </form>
  );
}

function SourceFields({ repository, defaultConfiguration, onAdd }: {
  repository: Repository;
  defaultConfiguration: string;
  onAdd: (source: Source) => void;
}) {
  const { t } = useTranslation();
  const [configuration, setConfiguration] = useState(defaultConfiguration);
  const [commit, setCommit] = useState("");
  const [offset, setOffset] = useState(0);
  const [search, setSearch] = useState("");
  const inputId = useId();
  const view = useViewSearch();
  const choices = useQuery({
    queryKey: ["architecture-configurations", repository.id, view, offset, search],
    queryFn: ({ signal }) => listConfigurations(repository.id, pageSize, offset, search, view, signal),
    enabled: !defaultConfiguration,
    retry: false,
  });
  const branches = useRepositoryRefs(repository.public_name, { limit: 50, kind: "branch" });
  const label = (name: string) => t(`reports.architecture.${name}`);

  return (
    <div className="space-y-2 border-l border-border pl-3">
      {!defaultConfiguration && (
        <SearchableSelect
          label={label("configuration")}
          placeholder={label("configuration")}
          value={configuration}
          allowEmpty={false}
          disabled={choices.isError}
          options={(choices.data?.items ?? []).map(({ id, name }) => ({ value: id, label: name }))}
          search={search}
          onSearch={(value) => {
            setSearch(value);
            setOffset(0);
          }}
          total={choices.data?.total ?? 0}
          offset={offset}
          pageSize={pageSize}
          onPage={setOffset}
          onChange={setConfiguration}
        />
      )}
      {choices.isError && <p role="alert">{label("loadFailed")}</p>}
      <Select
        aria-label={label("branch")}
        placeholder={label("branch")}
        value={branches.data?.items.some(({ sha }) => sha === commit) ? commit : ""}
        disabled={!branches.data?.items.length}
        options={Array.from(new Map((branches.data?.items ?? []).map(({ name, sha }) => [
          sha, { value: sha, label: `${name} · ${sha.slice(0, 10)}` },
        ])).values())}
        onValueChange={setCommit}
      />
      <label className="block text-sm" htmlFor={inputId}>{label("commit")}</label>
      <Input
        id={inputId}
        value={commit}
        onChange={(event) => setCommit(event.target.value.trim().toLowerCase())}
      />
      <Button type="button" variant="outline" disabled={!configuration || !commitPattern.test(commit)}
        onClick={() => onAdd({ repository, configuration, commit })}>
        {label("add")}
      </Button>
    </div>
  );
}
