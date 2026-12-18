#!/usr/bin/env bash
set -euo pipefail

# shellcheck source-path=SCRIPTDIR source=../../../bash/afui.sh
source "$(dirname "${BASH_SOURCE[0]}")/../../../bash/afui.sh"
afui_init "$1"

note() {
  local value model messages
  value="$("$_AFUI_DATA_BIN" object --field path /note --field value --text="$1")" || return 2
  model="$("$_AFUI_DATA_BIN" object --field update_data_model --json-file - --reveal-secret <<<"$value")" || return 2
  messages="$("$_AFUI_DATA_BIN" array --json "$model")" || return 2
  afui_send_view "$messages"
}

printf '%s\n' 'discarded stdout'
printf '%s\n' 'discarded stderr' >&2
afui_log info 'serial Provider ready'
afui_send_view '[
  {"update_data_model":{"value":{"note":"ready","field":""}}},
  {"update_components":{"components":[
    {"id":"root","component":"Section","title":"Review","children":["field"]},
    {"id":"field","component":"TextInput","label":"Field","value":{"@path":"/field"}}
  ]}},
  {"update_view":{"content":["root"]}}
]' inventory
while afui_read_event; do
  case "$AFUI_EVENT" in
    edit)
      note "edited $("$_AFUI_DATA_BIN" value - /path <<<"$AFUI_EVENT_JSON") to $("$_AFUI_DATA_BIN" value - /value <<<"$AFUI_EVENT_JSON")"
      ;;
    action)
      if [ "$("$_AFUI_DATA_BIN" value - /name <<<"$AFUI_PAYLOAD")" != go ]; then
        afui_send_error "$AFUI_REQUEST_ID" '{"code":"fixture_refused","message":"The fixture declined the request","hint":"Try again","retryable":true,"class":"conflict","details":{"holder":"console"},"retry_after_ms":1500}'
        continue
      fi
      note "heard $("$_AFUI_DATA_BIN" value - /context/field <<<"$AFUI_PAYLOAD")"
      afui_send_waiting true
      afui_send_progress "$AFUI_REQUEST_ID" '{"code":"working"}'
      field="$("$_AFUI_DATA_BIN" read - /data_model/field --reveal-secret <<<"$AFUI_EVENT_JSON")"
      detail="$("$_AFUI_DATA_BIN" object --field field --json-file - --reveal-secret <<<"$field")"
      result="$("$_AFUI_DATA_BIN" object --field code heard --field detail --json-file - --reveal-secret <<<"$detail")"
      afui_send_result "$AFUI_REQUEST_ID" "$result"
      afui_request_focus '{"demo:item":"item-1"}' inventory
      afui_send_view '[{"update_data_model":{"path":"/x","value":1}}]' missing
      ;;
    host_result)
      if [ "$("$_AFUI_DATA_BIN" value - /accepted <<<"$AFUI_PAYLOAD")" = true ]; then
        note 'focus True'
      fi
      ;;
    focus)
      selected="$("$_AFUI_DATA_BIN" value - /values/demo:item --default-text '' <<<"$AFUI_EVENT_JSON")"
      if [ -n "$selected" ]; then
        afui_send_waiting false
        note "host focused $selected"
      fi
      ;;
    fault)
      fatal="$("$_AFUI_DATA_BIN" value - /fatal <<<"$AFUI_EVENT_JSON")"
      if [ "$fatal" = true ]; then fatal=' fatal'; else fatal=' not fatal'; fi
      note "fault $("$_AFUI_DATA_BIN" value - /code <<<"$AFUI_EVENT_JSON")$fatal at '$("$_AFUI_DATA_BIN" value - /path <<<"$AFUI_EVENT_JSON")' of $("$_AFUI_DATA_BIN" value - /panel <<<"$AFUI_EVENT_JSON")"
      ;;
    view_rejected) note 'rejected' ;;
  esac
done
