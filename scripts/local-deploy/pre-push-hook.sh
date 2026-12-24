#!/usr/bin/env bash
# Git pre-push entrypoint for the opt-in Steam Deck deploy lane.
# The web lane is retired: pushes to main no longer publish the web build.
set -euo pipefail

REMOTE="${1:-origin}"
TARGET_BRANCH="${MCLONE_DEPLOY_AFTER_PUSH_BRANCH:-main}"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
DECK_SCHEDULER="$SCRIPT_DIR/deploy-steam-deck-after-main-push.sh"
ZERO_OID="0000000000000000000000000000000000000000"

while read -r local_ref local_oid remote_ref remote_oid; do
  if [ "$remote_ref" != "refs/heads/$TARGET_BRANCH" ]; then
    continue
  fi

  if [ "$local_oid" = "$ZERO_OID" ]; then
    continue
  fi

  "$DECK_SCHEDULER" \
    --schedule \
    --remote "$REMOTE" \
    --branch "$TARGET_BRANCH" \
    --sha "$local_oid" || true
done
