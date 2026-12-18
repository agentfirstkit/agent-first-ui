#!/usr/bin/env bash
# A serial page Provider: publishes a shared value, then publishes what it hears
# from participants as values of its own and answers each request with its payload.
# A request naming `host` asks a host instead: `link` opens an external link and
# answers with how that ended, `hold` opens a focus request and `release`
# withdraws it. A request naming `operation` exercises what reaches participants:
# values and messages for one viewer or a key's watchers, requests to the
# asking viewer, and bytes both ways.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR source=../../../bash/afui.sh
source "$(dirname "${BASH_SOURCE[0]}")/../../../bash/afui.sh"
afui_init "$1"

field() { "$_AFUI_DATA_BIN" read - "$1" --reveal-secret <<<"$2"; }
value() { "$_AFUI_DATA_BIN" value - "$1" --reveal-secret --default-text '' <<<"$2"; }

array_has() {
  local source="$1" wanted="$2" count index item
  count="$("$_AFUI_DATA_BIN" count - <<<"$source")" || return 2
  for ((index=0; index<count; index++)); do
    item="$("$_AFUI_DATA_BIN" value - "/$index" <<<"$source")" || return 2
    [ "$item" = "$wanted" ] && return 0
  done
  return 1
}


# HEX as printf %b escapes, one \xHH per byte.
escaped() {
  local hex="$1" out=''
  while [ -n "$hex" ]; do
    out="$out\\x${hex:0:2}"
    hex="${hex:2}"
  done
  printf '%s' "$out"
}

linked='' link_request='' held=''
# The page request each request to a viewer, offer and read answers, and the
# progress a request to a viewer reported.
asking='' asking_request='' asking_progress='[]'
offered='' offer_request=''
# The bytes read so far are held as hex: a shell variable cannot hold every byte.
reading='' read_request='' read_participant='' read_ref='' read_hex=''
watched='[]'
afui_send_value transient null
afui_send_value_clear transient
afui_send_value shelf '{"shared":true,"handoff_secret":"canary"}'
while afui_read_event; do
  case "$AFUI_EVENT" in
    participant_restarted|participant_fell_behind)
      afui_start_participant "$AFUI_PARTICIPANT_ID" "$("$_AFUI_DATA_BIN" object --field started --text="$AFUI_PARTICIPANT_ID")"
      ;;
    watched)
      keys="$(field /keys "$AFUI_EVENT_JSON")"
      if array_has "$keys" ticket && ! array_has "$watched" ticket; then
        afui_send_value ticket '{"watched":"ticket"}' '{"watching":{"key":"ticket"}}'
      fi
      watched="$keys"
      ;;
    participants)
      afui_send_value roster "$(field /participants "$AFUI_EVENT_JSON")"
      ;;
    participant_values)
      keys=()
      while IFS= read -r key; do keys+=("$key"); done < <("$_AFUI_DATA_BIN" keys - /values <<<"$AFUI_EVENT_JSON")
      afui_send_value pointers "$("$_AFUI_DATA_BIN" array -- "${keys[@]}")"
      ;;
    message) afui_send_value heard "$AFUI_PAYLOAD" ;;
    request)
      case "$(value /host "$AFUI_PAYLOAD")" in
        link)
          afui_open_external 'https://example.com/'
          linked="$AFUI_HOST_REQUEST_ID" link_request="$AFUI_REQUEST_ID"
          continue
          ;;
        hold)
          afui_request_focus '{"demo:item":"item-0"}'
          held="$AFUI_HOST_REQUEST_ID"
          afui_send_result "$AFUI_REQUEST_ID" '{"held":true}'
          continue
          ;;
        release)
          afui_cancel_host "$held"
          afui_send_result "$AFUI_REQUEST_ID" '{"released":true}'
          continue
          ;;
      esac
      case "$(value /operation "$AFUI_PAYLOAD")" in
        mine)
          afui_send_value mine "$("$_AFUI_DATA_BIN" object --field for --text="$AFUI_PARTICIPANT_ID")" \
            "$("$_AFUI_DATA_BIN" object --field participant --json-file - --reveal-secret <<<"$("$_AFUI_DATA_BIN" object --field participant_id --text="$AFUI_PARTICIPANT_ID")")"
          afui_send_result "$AFUI_REQUEST_ID" '{"published":true}'
          ;;
        announce)
          afui_send_message '{"to":"all"}'
          afui_send_result "$AFUI_REQUEST_ID" '{"announced":true}'
          ;;
        notify)
          afui_send_message '{"to":"ticket"}' '{"watching":{"key":"ticket"}}'
          afui_send_result "$AFUI_REQUEST_ID" '{"notified":true}'
          ;;
        ask)
          afui_request_participant "$AFUI_PARTICIPANT_ID" '{"question":"answer"}' 10000
          asking="$AFUI_PARTICIPANT_REQUEST_ID" asking_request="$AFUI_REQUEST_ID" asking_progress='[]'
          ;;
        ask_withdraw)
          afui_request_participant "$AFUI_PARTICIPANT_ID" '{"question":"withdraw"}' 10000
          afui_cancel_participant "$AFUI_PARTICIPANT_REQUEST_ID"
          afui_send_result "$AFUI_REQUEST_ID" '{"withdrawn":true}'
          ;;
        offer)
          afui_offer_bytes "{\"memory\":{\"data_base64\":\"$(printf 'hello bytes' | base64)\"}}" text/plain revoke
          offered="$AFUI_OFFER_ID" offer_request="$AFUI_REQUEST_ID"
          ;;
        read)
          read_participant="$AFUI_PARTICIPANT_ID" read_request="$AFUI_REQUEST_ID"
          read_ref="$(value /ref_id "$AFUI_PAYLOAD")"
          read_hex=''
          afui_read_bytes "$read_participant" "$read_ref" 0 4
          reading="$AFUI_READ_ID"
          ;;
        *) afui_send_result "$AFUI_REQUEST_ID" "$AFUI_PAYLOAD" ;;
      esac
      ;;
    participant_progress)
      [ "$AFUI_REQUEST_ID" = "$asking" ] || continue
      progress_items=()
      progress_count="$("$_AFUI_DATA_BIN" count - <<<"$asking_progress")"
      for ((progress_index=0; progress_index<progress_count; progress_index++)); do
        progress_items+=(--json "$("$_AFUI_DATA_BIN" read - "/$progress_index" --reveal-secret <<<"$asking_progress")")
      done
      progress_items+=(--json "$AFUI_PAYLOAD")
      asking_progress="$("$_AFUI_DATA_BIN" array "${progress_items[@]}")"
      ;;
    participant_result)
      [ "$AFUI_REQUEST_ID" = "$asking" ] || continue
      if [ -n "$AFUI_ERROR" ]; then
        afui_send_error "$asking_request" "$AFUI_ERROR"
      else
        answer="$("$_AFUI_DATA_BIN" read - /answer --reveal-secret <<<"$AFUI_PAYLOAD")"
        afui_send_result "$asking_request" "$("$_AFUI_DATA_BIN" object --field answer --json-file - --field progress --json-fd 3 --reveal-secret <<<"$answer" 3<<<"$asking_progress")"
      fi
      ;;
    bytes_offered)
      [ "$AFUI_OFFER_ID" = "$offered" ] || continue
      if [ -n "$AFUI_ERROR" ]; then
        afui_send_error "$offer_request" "$AFUI_ERROR"
      else
        afui_send_result "$offer_request" "$("$_AFUI_DATA_BIN" object --field reference --json-file - --reveal-secret <<<"$AFUI_PAYLOAD")"
      fi
      ;;
    bytes_revoked) afui_send_value revoked true ;;
    bytes_chunk)
      [ "$AFUI_READ_ID" = "$reading" ] || continue
      if [ -n "$AFUI_ERROR" ]; then
        afui_send_error "$read_request" "$AFUI_ERROR"
        continue
      fi
      read_hex="$read_hex$(printf '%s' "$AFUI_DATA_BASE64" | base64 --decode | od -An -v -tx1 | tr -d ' \n')"
      if [ "$AFUI_BYTES_END" = true ]; then
        afui_release_bytes "$read_participant" "$read_ref"
        afui_send_result "$read_request" "$("$_AFUI_DATA_BIN" object --field text --text="$(printf '%b' "$(escaped "$read_hex")")")"
      else
        # Small reads, so the bytes arrive over several chunks.
        afui_read_bytes "$read_participant" "$read_ref" "$((${#read_hex} / 2))" 4
        reading="$AFUI_READ_ID"
      fi
      ;;
    host_result)
      if [ "$AFUI_REQUEST_ID" = "$linked" ]; then
        afui_send_result "$link_request" "$("$_AFUI_DATA_BIN" object --field code --text="$(value /code "$AFUI_ERROR")" --field class --text="$(value /class "$AFUI_ERROR")")"
      else
        # A withdrawn request is never answered.
        afui_send_value answered "$AFUI_REQUEST_ID"
      fi
      ;;
  esac
done
