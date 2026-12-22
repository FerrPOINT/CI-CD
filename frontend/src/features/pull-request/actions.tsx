import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { GitMerge, RotateCcw, XCircle } from "lucide-react";
import {toast, ConfirmDialog, Button, ActionGroup} from '@pdlc/ui/ui'
import { usePullRequestAction } from "./queries";
import type { PullRequest } from "@/api/types";



type ConfirmedAction = "merge" | "close";

export function PullRequestActions({
  repositoryId,
  pullRequest,
  compact = false,
}: {
  repositoryId: string;
  pullRequest: PullRequest;
  compact?: boolean;
}) {
  const { t } = useTranslation();
  const action = usePullRequestAction(repositoryId);
  const [pendingAction, setPendingAction] = useState<ConfirmedAction | null>(
    null,
  );
  const actionTrigger = useRef<HTMLButtonElement | null>(null);

  function runAction(nextAction: ConfirmedAction | "reopen") {
    action.mutate(
      { number: pullRequest.number, action: nextAction },
      {
        onSuccess: () => {
          setPendingAction(null);
          toast.success(t(`pulls.action_${nextAction}`));
        },
        onError: (error) => toast.error(error.message),
      },
    );
  }

  const buttonClass = compact ? undefined : "justify-start";

  return (
    <>
      <ActionGroup orientation={compact ? "horizontal" : "vertical"}>
        {pullRequest.status === "open" && (
          <>
            <Button
              type="button"
              size={compact ? "icon" : "default"}
              className={buttonClass}
              disabled={action.isPending}
              aria-label={compact ? t("pulls.merge") : undefined}
              title={compact ? t("pulls.merge") : undefined}
              onClick={(event) => {
                actionTrigger.current = event.currentTarget;
                setPendingAction("merge");
              }}
            >
              <GitMerge className="h-4 w-4" aria-hidden />
              {!compact && t("pulls.merge")}
            </Button>
            <Button
              type="button"
              size={compact ? "icon" : "default"}
              variant="outline"
              className={buttonClass}
              disabled={action.isPending}
              aria-label={compact ? t("pulls.close") : undefined}
              title={compact ? t("pulls.close") : undefined}
              onClick={(event) => {
                actionTrigger.current = event.currentTarget;
                setPendingAction("close");
              }}
            >
              <XCircle className="h-4 w-4" aria-hidden />
              {!compact && t("pulls.close")}
            </Button>
          </>
        )}
        {pullRequest.status === "closed" && (
          <Button
            type="button"
            size={compact ? "icon" : "default"}
            variant="outline"
            className={buttonClass}
            disabled={action.isPending}
            aria-label={compact ? t("pulls.reopen") : undefined}
            title={compact ? t("pulls.reopen") : undefined}
            onClick={() => runAction("reopen")}
          >
            <RotateCcw className="h-4 w-4" aria-hidden />
            {!compact && t("pulls.reopen")}
          </Button>
        )}
      </ActionGroup>
      <ConfirmDialog
        returnFocusRef={actionTrigger}
        open={pendingAction !== null}
        title={pendingAction ? t(`pulls.confirm_${pendingAction}`) : ""}
        description={t("pulls.confirmDescription", {
          number: pullRequest.number,
          source: pullRequest.source_branch,
          target: pullRequest.target_branch,
        })}
        confirmLabel={pendingAction ? t(`pulls.${pendingAction}`) : ""}
        confirmVariant={pendingAction === "merge" ? "default" : "destructive"}
        isPending={action.isPending}
        closeOnConfirm={false}
        onOpenChange={(open) => {
          if (!open) setPendingAction(null);
        }}
        onConfirm={() => {
          if (pendingAction) runAction(pendingAction);
        }}
      />
    </>
  );
}
