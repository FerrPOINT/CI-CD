#!/usr/bin/env bash
# Complete coherent workspace backup; no deletion or guessed legacy volumes.
set -euo pipefail
# Base owns canonical/legacy environment resolution.
source "$(cd "$(dirname "${BASH_SOURCE[0]}")/../../services-base/scripts" && pwd)/platform-namespace.sh"
umask 077
if [ "$#" -ne 1 ]; then echo 'Specify exactly one protected output archive' >&2; exit 2; fi
: "${PDLC_TASK:?Set the maintenance owner task}"
: "${PDLC_WORKSPACE_DIR:?Select the initialized workspace}"
: "${PDLC_PROJECT:?Set sdlc1 or sdlc2}"
: "${PDLC_DOCKER_CONTEXT:?Select the Docker context}"
: "${PDLC_SIGNING_KEY:?Select the preserved Auth signing key}"
case "$PDLC_PROJECT" in sdlc1|sdlc2) ;; *) echo 'Unknown workspace project' >&2; exit 2 ;; esac
exec python3 "$PDLC_WORKSPACE_DIR/services-base/scripts/platform_backup.py" backup \
  --project "$PDLC_PROJECT" --workspace-profile "$PDLC_WORKSPACE_DIR/workspace.local.json" \
  --compose-file "$PDLC_WORKSPACE_DIR/docker-compose.local.yml" \
  --project-directory "$PDLC_WORKSPACE_DIR" --docker-context "$PDLC_DOCKER_CONTEXT" \
  --task "$PDLC_TASK" --layout auto --quiesce --signing-key "$PDLC_SIGNING_KEY" --output "$1"
