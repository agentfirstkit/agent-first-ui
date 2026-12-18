#!/usr/bin/env bash
set -euo pipefail

# shellcheck source-path=SCRIPTDIR source=../afui.sh
source "$(dirname "${BASH_SOURCE[0]}")/../afui.sh"
afui_init "${1:-}"

afui_send_view '[
  {"update_components":{"components":[
    {"id":"approval","component":"Section","title":"Approval","children":["summary","approve"]},
    {"id":"summary","component":"Text","text":"Approve this item?"},
    {"id":"approve","component":"Button","label":"Approve","action":{"event":{"name":"approve"}}}
  ]}},
  {"update_view":{"content":["approval"]}}
]'
afui_send_waiting true

while afui_read_event; do
  [ "$AFUI_EVENT" = action ] || continue
  if [ "$("$_AFUI_DATA_BIN" value - /name --default-text '' <<<"$AFUI_PAYLOAD")" = approve ]; then
    afui_send_progress "$AFUI_REQUEST_ID" '{"code":"acknowledging"}'
    afui_send_waiting false
    afui_send_result "$AFUI_REQUEST_ID" '{"code":"approved"}'
    break
  fi
  afui_send_error "$AFUI_REQUEST_ID" '{"code":"unknown_action","message":"This action is unavailable","class":"unsupported"}'
done
