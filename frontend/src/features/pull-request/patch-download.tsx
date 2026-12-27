import { useState } from "react";
import { Button, Notice } from "@pdlc/ui/ui";
import { downloadPullPatch, saveDownloadedArtifact } from "@/api/client";
import { usePullReviewContext } from "./queries";

export function PullPatchDownload({
  repositoryId,
  number,
}: {
  repositoryId: string;
  number: number;
}) {
  const context = usePullReviewContext(repositoryId, number);
  const [downloading, setDownloading] = useState(false);
  const [error, setError] = useState<string>();
  async function download() {
    if (!context.data || downloading) return;
    setDownloading(true);
    setError(undefined);
    try {
      const patch = await downloadPullPatch(
        repositoryId,
        number,
        context.data.base_sha,
        context.data.head_sha,
      );
      saveDownloadedArtifact(patch);
    } catch (failure) {
      setError(
        failure instanceof Error ? failure.message : "Не удалось скачать diff",
      );
    } finally {
      setDownloading(false);
    }
  }
  return (
    <div className="space-y-2">
      <Button
        variant="outline"
        disabled={!context.data || downloading}
        onClick={() => void download()}
      >
        {downloading ? "Скачиваем…" : "Скачать полный diff"}
      </Button>
      {error && (
        <Notice tone="danger" appearance="inline" role="alert">
          {error}
        </Notice>
      )}
    </div>
  );
}
