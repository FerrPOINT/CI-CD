import { useState, type FormEvent, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { ActionGroup, Button, Checkbox, FormField, Input, Notice } from "@pdlc/ui/ui";
import { useCreateEnvironment, useUpdateEnvironment } from "@/api/hooks";
import type { Environment } from "@/api/types";

export function StandForm({ configurationId, stand, configurationChoice, onSaved, onCancel }: {
  configurationId?: string;
  stand?: Environment;
  configurationChoice?: ReactNode;
  onSaved: (stand: Environment) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const create = useCreateEnvironment(configurationId);
  const update = useUpdateEnvironment(stand?.id);
  const mutation = stand ? update : create;
  const [name, setName] = useState(stand?.name ?? "");
  const [url, setUrl] = useState(stand?.url ?? "");
  const [protectedStand, setProtectedStand] = useState(stand?.protected ?? false);
  const [approvals, setApprovals] = useState(stand?.required_approvals || 1);
  const [error, setError] = useState(false);

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!configurationId || !name.trim()) return;
    setError(false);
    const fields = {
      name: name.trim(),
      url: url.trim() || undefined,
      protected: protectedStand,
      required_approvals: protectedStand ? approvals : 0,
    };
    mutation.mutate(fields, { onSuccess: onSaved, onError: () => setError(true) });
  }

  return (
    <form className="space-y-3" onSubmit={submit}>
      {configurationChoice}
      <FormField id="stand-name" label={t("environments.name")} required>
        {(attrs) => <Input {...attrs} value={name} onChange={(event) => setName(event.target.value)} />}
      </FormField>
      <FormField id="stand-url" label={t("environments.url")} required={!!stand?.url}>
        {(attrs) => <Input {...attrs} type="url" value={url} onChange={(event) => setUrl(event.target.value)} />}
      </FormField>
      <Checkbox checked={protectedStand} onCheckedChange={(checked) => setProtectedStand(checked === true)}>
        Требовать подтверждение выкладки
      </Checkbox>
      {protectedStand && (
        <FormField id="stand-approvals" label="Число подтверждений" required>
          {(attrs) => (
            <Input {...attrs} type="number" min={1} max={10} value={approvals}
              onChange={(event) => setApprovals(Number(event.target.value))} />
          )}
        </FormField>
      )}
      {error && <Notice role="alert" tone="danger" appearance="inline">
        {stand ? "Не удалось сохранить стенд." : t("environments.createFailed")}
      </Notice>}
      <ActionGroup align="end">
        <Button type="button" variant="outline" disabled={mutation.isPending} onClick={onCancel}>Отмена</Button>
        <Button type="submit" disabled={!configurationId || !name.trim() || mutation.isPending}>
          {stand ? "Сохранить" : "Создать стенд"}
        </Button>
      </ActionGroup>
    </form>
  );
}
