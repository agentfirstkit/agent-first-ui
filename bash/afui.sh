#!/usr/bin/env bash
# Sourceable serial Provider helpers for the AFUI script protocol.


afui_init() {
  [ "$#" -le 1 ] && [ "${_AFUI_INITIALIZED:-0}" = 0 ] || return 2
  local afdata_source
  _AFUI_DATA_BIN="${1:-${AFDATA_BIN:-afdata}}"
  afdata_source="$("$_AFUI_DATA_BIN" shell bash 2>/dev/null)" || return
  # shellcheck source=/dev/stdin
  source /dev/stdin <<<"$afdata_source" || return
  exec 9>&1 >/dev/null 2>&1
  _AFUI_INITIALIZED=1
  # Each kind of the script's numbered things rises on its own. The open ones'
  # ids are kept each between spaces.
  _AFUI_HOST_ID=0
  _AFUI_OPEN_HOST=' '
  _AFUI_PARTICIPANT_ID=0
  _AFUI_OPEN_PARTICIPANT=' '
  _AFUI_OFFER_ID=0
  _AFUI_OPEN_OFFER=' '
  _AFUI_READ_ID=0
  _AFUI_OPEN_READ=' '
}

# Whether ID is in the space-separated LIST.
_afui_open() {
  case "$2" in *" $1 "*) return 0 ;; *) return 1 ;; esac
}

# How many ids the space-separated LIST holds.
_afui_count() {
  # shellcheck disable=SC2086
  set -- $1
  printf '%s' "$#"
}

_afui_emit() {
  local LC_ALL=C
  local frame="$1"
  [ "${_AFUI_INITIALIZED:-0}" = 1 ] || return 2
  [ "${#frame}" -le 1048576 ] || return 2
  "$_AFUI_DATA_BIN" validate - --strict --per-event >/dev/null <<<"$frame" || return
  printf '%s\n' "$frame" >&9
}

_afui_progress() {
  local event="$1" progress frame
  shift
  progress="$("$_AFUI_DATA_BIN" object --field event --text="$event" "$@" --reveal-secret)" || return 2
  frame="$("$_AFUI_DATA_BIN" object --field kind progress --field trace --json '{}' --field progress --json-file - --reveal-secret <<<"$progress")" || return 2
  _afui_emit "$frame"
}

_afui_payload() {
  "$_AFUI_DATA_BIN" read - --reveal-secret
}

afui_send_view() {
  [ "$("$_AFUI_DATA_BIN" type - <<<"$1")" = array ] || return 2
  _afui_progress view --field messages --json-file - ${2:+--field panel --text="$2"} <<<"$1"
}

# AUDIENCE as JSON, checked: `{"all":{}}`, `{"watching":{"key":K}}` or
# `{"participant":{"participant_id":V}}`. Empty means every participant and prints nothing.
_afui_audience() {
  local branch kind field value
  [ -n "$1" ] || return 0
  [ "$("$_AFUI_DATA_BIN" type - <<<"$1")" = object ] || return 2
  [ "$("$_AFUI_DATA_BIN" count - <<<"$1")" = 1 ] || return 2
  branch="$("$_AFUI_DATA_BIN" keys - <<<"$1")" || return 2
  case "$branch" in
    all) [ "$("$_AFUI_DATA_BIN" type - /all <<<"$1")" = object ] || return 2 ;;
    watching|participant)
      [ "$("$_AFUI_DATA_BIN" type - "/$branch" <<<"$1")" = object ] || return 2
      if [ "$branch" = watching ]; then field=key; else field=participant_id; fi
      kind="$("$_AFUI_DATA_BIN" type - "/$branch/$field" <<<"$1")" || return 2
      [ "$kind" = string ] || return 2
      value="$("$_AFUI_DATA_BIN" value - "/$branch/$field" <<<"$1")" || return 2
      [ -n "$value" ] || return 2 ;;
    *) return 2 ;;
  esac
  "$_AFUI_DATA_BIN" read - --reveal-secret <<<"$1"
}

# Publish PAYLOAD under KEY to AUDIENCE, every participant when absent. A value for
# the participants watching a key names its own KEY there. A null PAYLOAD is a value.
afui_send_value() {
  local payload audience watched
  payload="$(_afui_payload <<<"$2")" || return 2
  audience="$(_afui_audience "${3:-}")" || return 2
  if [ -n "$audience" ]; then
    watched="$("$_AFUI_DATA_BIN" value - /watching/key --default-text '' <<<"$audience")" || return 2
    [ -z "$watched" ] || [ "$watched" = "$1" ] || return 2
    _afui_progress value --field key --text="$1" --field audience --json-fd 3 --field payload --json-file - <<<"$payload" 3<<<"$audience"
  else
    _afui_progress value --field key --text="$1" --field payload --json-file - <<<"$payload"
  fi
}

# Remove KEY for AUDIENCE, every participant when absent.
afui_send_value_clear() {
  local audience watched
  audience="$(_afui_audience "${2:-}")" || return 2
  if [ -n "$audience" ]; then
    watched="$("$_AFUI_DATA_BIN" value - /watching/key --default-text '' <<<"$audience")" || return 2
    [ -z "$watched" ] || [ "$watched" = "$1" ] || return 2
    _afui_progress value_clear --field key --text="$1" --field audience --json-fd 3 3<<<"$audience"
  else
    _afui_progress value_clear --field key --text="$1"
  fi
}

# Send PAYLOAD as one ordered message to AUDIENCE, every participant when absent.
afui_send_message() {
  local payload audience
  payload="$(_afui_payload <<<"$1")" || return 2
  audience="$(_afui_audience "${2:-}")" || return 2
  if [ -n "$audience" ]; then
    _afui_progress message --field audience --json-fd 3 --field payload --json-file - <<<"$payload" 3<<<"$audience"
  else
    _afui_progress message --field payload --json-file - <<<"$payload"
  fi
}

# Hand PARTICIPANT_ID its full state as one ordered message after participant_restarted
# or participant_fell_behind, opening the gate to it.
afui_start_participant() {
  local payload
  [ -n "$1" ] || return 2
  payload="$(_afui_payload <<<"$2")" || return 2
  _afui_progress start_participant --field participant_id --text="$1" --field payload --json-file - <<<"$payload"
}

_afui_reply() {
  local event="$1" id="$2" payload
  [[ "$id" =~ ^[1-9][0-9]*$ ]] || return 2
  payload="$(_afui_payload <<<"$3")" || return 2
  _afui_progress "$event" --field request_id --json "$id" --field payload --json-file - <<<"$payload"
}

afui_send_progress() { _afui_reply request_progress "$@"; }
afui_send_result() { _afui_reply request_result "$@"; }

# Answer request ID with ERROR, AFUI's one error shape as JSON: `code` and
# `message` (non-empty), and optionally `hint`, `retryable` (default false),
# `class` (one of AFUI's request error classes, default internal), `details`
# and `retry_after_ms`. A host_result that failed carries the same object in
# AFUI_ERROR.
afui_send_error() {
  local error code message retryable class retry_after_ms hint_type
  [[ "$1" =~ ^[1-9][0-9]*$ ]] || return 2
  error="$(_afui_payload <<<"$2")" || return 2
  [ "$("$_AFUI_DATA_BIN" type - <<<"$error")" = object ] || return 2
  [ "$("$_AFUI_DATA_BIN" type - /code <<<"$error")" = string ] || return 2
  [ "$("$_AFUI_DATA_BIN" type - /message <<<"$error")" = string ] || return 2
  code="$("$_AFUI_DATA_BIN" value - /code <<<"$error")" || return 2
  message="$("$_AFUI_DATA_BIN" value - /message <<<"$error")" || return 2
  [ -n "$code" ] && [ -n "$message" ] || return 2
  if [ "$("$_AFUI_DATA_BIN" has - /hint <<<"$error")" = true ]; then
    hint_type="$("$_AFUI_DATA_BIN" type - /hint <<<"$error")" || return 2
    case "$hint_type" in string|null) ;; *) return 2 ;; esac
  fi
  retryable="$("$_AFUI_DATA_BIN" read - /retryable --default false <<<"$error")" || return 2
  case "$retryable" in true|false) ;; *) return 2 ;; esac
  class="$("$_AFUI_DATA_BIN" value - /class --default-text internal <<<"$error")" || return 2
  case "$class" in invalid|denied|not_found|conflict|too_large|internal|unprocessable|unsupported|unavailable) ;; *) return 2 ;; esac
  retry_after_ms="$("$_AFUI_DATA_BIN" value - /retry_after_ms --default-text 0 <<<"$error")" || return 2
  [[ "$retry_after_ms" =~ ^(0|[1-9][0-9]*)$ ]] || return 2
  _afui_progress request_error --field request_id --json "$1" --field error --json-file - <<<"$error"
}

afui_send_waiting() {
  case "$1" in true|false) ;; *) return 2 ;; esac
  _afui_progress session_waiting --field waits_for_decision --json "$1"
}

# Ask a host: METHOD is the host method's name (focus, open_external) and BODY
# that method's body as JSON. Sets AFUI_HOST_REQUEST_ID; the answer arrives as a
# host_result event with that AFUI_REQUEST_ID. At most 32 are open at once.
afui_request_host() {
  local method
  [[ "$1" =~ ^[a-z][a-z0-9_]*$ ]] || return 2
  [ "$(_afui_count "$_AFUI_OPEN_HOST")" -lt 32 ] || return 2
  [ "$("$_AFUI_DATA_BIN" type - <<<"$2")" = object ] || return 2
  method="$("$_AFUI_DATA_BIN" object --field "$1" --json-file - --reveal-secret <<<"$2")" || return 2
  _afui_progress host_request --field request_id --json "$((_AFUI_HOST_ID + 1))" --field method --json-file - <<<"$method" || return
  _AFUI_HOST_ID=$((_AFUI_HOST_ID + 1))
  _AFUI_OPEN_HOST="${_AFUI_OPEN_HOST}${_AFUI_HOST_ID} "
  # shellcheck disable=SC2034
  AFUI_HOST_REQUEST_ID="$_AFUI_HOST_ID"
}

# Withdraw open host request ID. No host_result follows.
afui_cancel_host() {
  _afui_open "$1" "$_AFUI_OPEN_HOST" || return 2
  _afui_progress host_cancel --field request_id --json "$1" || return
  _AFUI_OPEN_HOST="${_AFUI_OPEN_HOST/ $1 / }"
}

# Ask a host to take focus with VALUES (a JSON object) from PANEL, the default
# panel when absent: afui_request_host with the focus method.
afui_request_focus() {
  local body
  [ "$("$_AFUI_DATA_BIN" type - <<<"$1")" = object ] || return 2
  if [ -n "${2:-}" ]; then
    body="$("$_AFUI_DATA_BIN" object --field panel --text="$2" --field values --json-file - --reveal-secret <<<"$1")" || return 2
  else
    body="$("$_AFUI_DATA_BIN" object --field values --json-file - --reveal-secret <<<"$1")" || return 2
  fi
  afui_request_host focus "$body"
}

# Ask a host to open a plain http or https URL in the person's own browser:
# afui_request_host with the open_external method.
afui_open_external() {
  local body
  body="$("$_AFUI_DATA_BIN" object --field url --text="$1")" || return 2
  afui_request_host open_external "$body"
}

# Ask participant PARTICIPANT_ID with PAYLOAD; it has TIMEOUT_MS (at least 1) to answer.
# Sets AFUI_PARTICIPANT_REQUEST_ID; the participant's progress arrives as participant_progress
# and its answer as participant_result events with that AFUI_REQUEST_ID. At most 32
# are open at once.
afui_request_participant() {
  local payload
  [ -n "$1" ] && [[ "$3" =~ ^[1-9][0-9]*$ ]] || return 2
  [ "$(_afui_count "$_AFUI_OPEN_PARTICIPANT")" -lt 32 ] || return 2
  payload="$(_afui_payload <<<"$2")" || return 2
  _afui_progress participant_request --field participant_id --text="$1" --field request_id --json "$((_AFUI_PARTICIPANT_ID + 1))" --field timeout_ms --json "$3" --field payload --json-file - <<<"$payload" || return
  _AFUI_PARTICIPANT_ID=$((_AFUI_PARTICIPANT_ID + 1))
  _AFUI_OPEN_PARTICIPANT="${_AFUI_OPEN_PARTICIPANT}${_AFUI_PARTICIPANT_ID} "
  # shellcheck disable=SC2034
  AFUI_PARTICIPANT_REQUEST_ID="$_AFUI_PARTICIPANT_ID"
}

# Withdraw open participant request ID. The participant is told; no participant_result follows.
afui_cancel_participant() {
  _afui_open "$1" "$_AFUI_OPEN_PARTICIPANT" || return 2
  _afui_progress participant_cancel --field request_id --json "$1" || return
  _AFUI_OPEN_PARTICIPANT="${_AFUI_OPEN_PARTICIPANT/ $1 / }"
}

# Offer bytes from SOURCE, one-key JSON: `{"memory":{"data_base64":B64}}`,
# `{"file":{"path":ABSOLUTE}}` or `{"growing":{"sequential":BOOL}}`, as
# MEDIA_TYPE. With `revoke` as the third argument the first reader's release
# withdraws the offer and a bytes_revoked event follows. Sets AFUI_OFFER_ID;
# the reference (or AFUI_ERROR) arrives as a bytes_offered event.
afui_offer_bytes() {
  local source branch
  [ -n "$2" ] || return 2
  case "${3:-}" in ''|revoke) ;; *) return 2 ;; esac
  source="$(_afui_payload <<<"$1")" || return 2
  [ "$("$_AFUI_DATA_BIN" type - <<<"$source")" = object ] || return 2
  [ "$("$_AFUI_DATA_BIN" count - <<<"$source")" = 1 ] || return 2
  branch="$("$_AFUI_DATA_BIN" keys - <<<"$source")" || return 2
  case "$branch" in
    memory) [ "$("$_AFUI_DATA_BIN" type - /memory/data_base64 <<<"$source")" = string ] || return 2 ;;
    file) [ "$("$_AFUI_DATA_BIN" type - /file/path <<<"$source")" = string ] || return 2 ;;
    growing) [ "$("$_AFUI_DATA_BIN" type - /growing <<<"$source")" = object ] || return 2 ;;
    *) return 2 ;;
  esac
  if [ "${3:-}" = revoke ]; then
    _afui_progress bytes_offer --field media_type --text="$2" --field offer_id --json "$((_AFUI_OFFER_ID + 1))" --field revoke_on_release --json true --field source --json-file - <<<"$source" || return
  else
    _afui_progress bytes_offer --field media_type --text="$2" --field offer_id --json "$((_AFUI_OFFER_ID + 1))" --field source --json-file - <<<"$source" || return
  fi
  _AFUI_OFFER_ID=$((_AFUI_OFFER_ID + 1))
  _AFUI_OPEN_OFFER="${_AFUI_OPEN_OFFER}${_AFUI_OFFER_ID} "
  AFUI_OFFER_ID="$_AFUI_OFFER_ID"
}

# Add the bytes of FILE at the end of growing offer ID.
afui_append_bytes() {
  local data
  _afui_open "$1" "$_AFUI_OPEN_OFFER" && [ -f "$2" ] || return 2
  data="$(base64 <"$2" | tr -d '\n')" || return 2
  _afui_progress bytes_append --field offer_id --json "$1" --field data_base64 --json-file - <<<"\"$data\""
}

# End growing offer ID; readers at its end are answered.
afui_finish_bytes() {
  _afui_open "$1" "$_AFUI_OPEN_OFFER" || return 2
  _afui_progress bytes_finish --field offer_id --json "$1"
}

# Withdraw offer ID: its reference no longer resolves.
afui_withdraw_bytes() {
  _afui_open "$1" "$_AFUI_OPEN_OFFER" || return 2
  _afui_progress bytes_withdraw --field offer_id --json "$1" || return
  _AFUI_OPEN_OFFER="${_AFUI_OPEN_OFFER/ $1 / }"
}

# Read up to MAX_LEN bytes at OFFSET of REF_ID, which participant PARTICIPANT_ID
# offered. Sets AFUI_READ_ID; the bytes arrive as one bytes_chunk event. At
# most 32 reads are open at once.
afui_read_bytes() {
  [ -n "$1" ] && [ -n "$2" ] && [[ "$3" =~ ^(0|[1-9][0-9]*)$ ]] && [[ "$4" =~ ^[1-9][0-9]*$ ]] || return 2
  [ "$(_afui_count "$_AFUI_OPEN_READ")" -lt 32 ] || return 2
  _afui_progress bytes_read --field participant_id --text="$1" --field ref_id --text="$2" --field read_id --json "$((_AFUI_READ_ID + 1))" --field offset --json "$3" --field max_len --json "$4" || return
  _AFUI_READ_ID=$((_AFUI_READ_ID + 1))
  _AFUI_OPEN_READ="${_AFUI_OPEN_READ}${_AFUI_READ_ID} "
  AFUI_READ_ID="$_AFUI_READ_ID"
}

# Withdraw open read ID. No bytes_chunk follows.
afui_cancel_read() {
  _afui_open "$1" "$_AFUI_OPEN_READ" || return 2
  _afui_progress bytes_read_cancel --field read_id --json "$1" || return
  _AFUI_OPEN_READ="${_AFUI_OPEN_READ/ $1 / }"
}

# Tell participant PARTICIPANT_ID the script no longer needs REF_ID it offered.
afui_release_bytes() {
  [ -n "$1" ] && [ -n "$2" ] || return 2
  _afui_progress bytes_release --field participant_id --text="$1" --field ref_id --text="$2"
}

afui_log() {
  local frame
  frame="$("$_AFUI_DATA_BIN" emit log --output json --output-to stdout -- "$1" "$2")" || return
  _afui_emit "$frame"
}

# The value at FILTER of the event LINE, compact; empty when it is absent.
_afui_field() {
  "$_AFUI_DATA_BIN" read - "$1" --reveal-secret --default null <<<"$2"
}

# The value at FILTER of the event LINE, raw; empty when it is absent.
_afui_text() {
  "$_AFUI_DATA_BIN" value - "$1" --reveal-secret --default-text '' <<<"$2"
}

# Read the next known host event. Answers to the script's own numbered things
# (host_result, participant_progress, participant_result, bytes_offered, bytes_revoked,
# bytes_chunk) are delivered only while that thing is open.
# The AFUI_* variables are the return values for callers sourcing this helper.
# shellcheck disable=SC2034
afui_read_event() {
  local LC_ALL=C
  local line event method pair kind ids id_index id_value
  while IFS= read -r line || [ -n "${line:-}" ]; do
    [ "${#line}" -le 1048576 ] || return 2
    "$_AFUI_DATA_BIN" validate - --strict --per-event >/dev/null <<<"$line" || return 2
    pair="$("$_AFUI_DATA_BIN" values - /kind /progress/event --default-text '' <<<"$line")" || return 2
    kind="${pair%%$'\n'*}"
    [ "$kind" = progress ] || continue
    event="${pair#*$'\n'}"
    case "$event" in
      request|message|participants|participant_values|participant_restarted|participant_fell_behind|participant_refused|watched|focus|cancel|action|edit|view_rejected|fault) ;;
      host_result|participant_progress|participant_result|bytes_offered|bytes_revoked|bytes_chunk) ;;
      *) continue ;;
    esac
    ids="$("$_AFUI_DATA_BIN" values - /progress/request_id /progress/offer_id /progress/read_id --default-text '' <<<"$line")" || return 2
    AFUI_REQUEST_ID='' AFUI_OFFER_ID='' AFUI_READ_ID=''
    id_index=0
    while IFS= read -r id_value; do
      case "$id_index" in
        0) AFUI_REQUEST_ID="$id_value" ;;
        1) AFUI_OFFER_ID="$id_value" ;;
        2) AFUI_READ_ID="$id_value" ;;
      esac
      id_index=$((id_index + 1))
    done <<<"$ids"
    AFUI_ERROR="$(_afui_field /progress/error "$line")" || return 2
    [ "$AFUI_ERROR" = null ] && AFUI_ERROR=
    case "$event" in
      host_result)
        _afui_open "$AFUI_REQUEST_ID" "$_AFUI_OPEN_HOST" || continue
        _AFUI_OPEN_HOST="${_AFUI_OPEN_HOST/ $AFUI_REQUEST_ID / }"
        ;;
      participant_progress)
        _afui_open "$AFUI_REQUEST_ID" "$_AFUI_OPEN_PARTICIPANT" || continue
        ;;
      participant_result)
        _afui_open "$AFUI_REQUEST_ID" "$_AFUI_OPEN_PARTICIPANT" || continue
        _AFUI_OPEN_PARTICIPANT="${_AFUI_OPEN_PARTICIPANT/ $AFUI_REQUEST_ID / }"
        ;;
      bytes_offered|bytes_revoked)
        _afui_open "$AFUI_OFFER_ID" "$_AFUI_OPEN_OFFER" || continue
        # A refused or revoked offer is over.
        if [ "$event" = bytes_revoked ] || [ -n "$AFUI_ERROR" ]; then
          _AFUI_OPEN_OFFER="${_AFUI_OPEN_OFFER/ $AFUI_OFFER_ID / }"
        fi
        ;;
      bytes_chunk)
        _afui_open "$AFUI_READ_ID" "$_AFUI_OPEN_READ" || continue
        _AFUI_OPEN_READ="${_AFUI_OPEN_READ/ $AFUI_READ_ID / }"
        ;;
    esac
    AFUI_EVENT="$event"
    AFUI_PARTICIPANT_ID="$(_afui_text /progress/participant_id "$line")" || return 2
    AFUI_PANEL="$(_afui_text /progress/panel "$line")" || return 2
    case "$event" in
      # The method's result body; null when the request failed.
      host_result)
        if [ "$("$_AFUI_DATA_BIN" has - /progress/result <<<"$line")" = true ]; then
          method="$("$_AFUI_DATA_BIN" keys - /progress/result <<<"$line")" || return 2
          if [ -n "$method" ]; then
            AFUI_PAYLOAD="$(_afui_field "/progress/result/$method" "$line")" || return 2
          else AFUI_PAYLOAD=null; fi
        else AFUI_PAYLOAD=null; fi ;;
      # The reference to the offered bytes; null when the offer was refused.
      bytes_offered) AFUI_PAYLOAD="$(_afui_field /progress/reference "$line")" || return 2 ;;
      *) AFUI_PAYLOAD="$(_afui_field /progress/payload "$line")" || return 2 ;;
    esac
    AFUI_DATA_BASE64="$(_afui_text /progress/data_base64 "$line")" || return 2
    AFUI_BYTES_END="$(_afui_text /progress/end "$line")" || return 2
    [ "$AFUI_BYTES_END" = true ] || AFUI_BYTES_END=false
    AFUI_EVENT_JSON="$(_afui_field /progress "$line")" || return 2
    return 0
  done
  return 1
}
