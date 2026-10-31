#!/usr/bin/env bash
# Fixed test entrypoint for agent-first-ui.
#
# The single source of truth for how this spore is tested. CI, the monorepo
# driver (scripts/projects.sh test agent-first-ui), and the release gate all
# call this file, so a mode can never mean one thing locally and another in CI.
set -euo pipefail

_AFDATA_BASH_SOURCE="$("${AFDATA_BIN:-afdata}" shell bash)"
# shellcheck source=/dev/stdin
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE

ROOT_PATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_PATH"

afdata_args_begin "$0 [MODE]"
afdata_args_positional test_mode MODE "Test mode" optional
afdata_args_parse "$@"
MODE="${test_mode:-all}"
TEST_TMP="$(mktemp -d "${TMPDIR:-/tmp}/agent-first-ui-test.XXXXXX")"
trap 'rm -rf "$TEST_TMP"' EXIT

run_clippy() {
  afdata_run --quiet cargo clippy --all-targets "$@" -- -D warnings
}

# Every tier a consumer can ask for, because a tier nothing builds is a tier
# that compiles by accident. The guard tier is the one a Provider depends on
# from an ungated template loader, and it is also the one a default
# build would never notice breaking, because the default build has axum in it.
run_static() {
  # Parsing is not linting, and this ran neither until now. The pinned version
  # lives in the script itself, mirrored from the monorepo and compared byte for
  # byte there, so this spore and its siblings cannot drift onto different rules.
  "$ROOT_PATH/scripts/install-shellcheck.sh" --check "$ROOT_PATH"
  afdata_run --quiet cargo fmt --all --check
  afdata_run --quiet "${AFDATA_BIN:-afdata}" skill validate skills/agent-first-ui
  run_clippy --no-default-features
  # `page` is orthogonal to `session` — a build that renders and checks a
  # page but binds no port. Nothing else in this gate compiles it.
  run_clippy --no-default-features --features page
  run_clippy
  # What a consumer's own test suite compiles against. A tier nothing builds is
  # a tier that compiles by accident.
  run_clippy --features test-support
}

run_unit() {
  afdata_run --quiet cargo test --all-targets --no-default-features
  afdata_run --quiet cargo test --all-targets --no-default-features --features page
  afdata_run --quiet cargo test --all-targets
  afdata_run --quiet cargo test --doc
  afdata_run --quiet cargo test --doc --no-default-features --features page
  afdata_run --quiet cargo test --all-targets --features test-support
  check_guard_tier_dependencies
  run_page_kernel
}

# The page kernel is JavaScript, and what it *does* is only checkable by
# running it. The Rust tests beside it cover what it is — one lexical binding,
# no markup, the reserved routes this crate answers; this covers the request-id
# correlation, the sequence gap, the stale autosave reply and the rest, in a
# sandbox with only as much browser as each primitive needs.
run_page_kernel() {
  afdata_run --quiet node tests/page_kernel.mjs
}

# The guard tier's whole point is what it does *not* pull in.
#
# A Provider puts this crate in its ungated `[dependencies]` so its template
# loader can call the markup guard, and gates that build with a
# `--no-default-features` clippy profile. If a server crate ever leaks back into
# the featureless build, every such minimal build grows a runtime and nothing
# else here would say so. `page` gets the same check under its own flag: it
# adds minijinja and nothing session brings with it, so axum and tokio must
# still be absent from that tree too.
check_guard_tier_dependencies() {
  local tree dependency flags
  for flags in "--no-default-features" "--no-default-features --features page"; do
    # shellcheck disable=SC2086
    tree="$(cargo tree $flags --edges normal --prefix none)"
    for dependency in axum tokio tower hyper agent-first-data; do
      if [[ "$tree" == *"$dependency v"* ]]; then
        afdata_error unexpected_dependency \
          "$dependency must not be present in the '$flags' dependency tree" \
          "keep it behind the session feature" || :
        return 1
      fi
    done
  done
}

run_smoke() {
  local smoke_root="$TEST_TMP/workspace"
  local config_root="$TEST_TMP/config"
  mkdir -p "$smoke_root" "$config_root"
  afdata_run --quiet cargo build --bin afui
  (
    cd "$smoke_root"
    AFUI_CONFIG_DIR="$config_root" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend init reviewer case_review \
      --frontend-id custom_review
    # A new frontend starts as something a person can read rather than an empty
    # directory: what replacing the stylesheet takes on, and the floor that
    # replacing it cannot lose.
    grep -q "__afui/base.css" \
      .afui/frontends/reviewer/case_review/style.css
    grep -q -- "--afui-accent" \
      .afui/frontends/reviewer/case_review/style.css
    AFUI_CONFIG_DIR="$config_root" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend check reviewer case_review
    AFUI_CONFIG_DIR="$config_root" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend enable reviewer case_review
    AFUI_CONFIG_DIR="$config_root" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend check reviewer case_review
    AFUI_CONFIG_DIR="$config_root" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend diff reviewer case_review
    AFUI_CONFIG_DIR="$config_root" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend disable reviewer case_review
    AFUI_CONFIG_DIR="$config_root" AFUI_SAFE_MODE=1 afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend check reviewer case_review
  )
  run_serve_smoke "$config_root"
  # The same verb in its other shape, where every session gets an origin of its
  # own. `*.localhost` is loopback in every browser with no DNS at all, which is
  # what makes this the shape a person tries first and the one a gate can run.
  run_serve_smoke "$config_root" localhost
}

# `session serve` through the real binary: the CLI wiring, the credential it
# mints, and the refusal of anyone who does not have it.
#
# Deliberately self-contained. What a browser and a real Provider do with the
# page is covered by tests/session_serve.rs, which drives both in-process; this
# spore's gate must not need any consuming Provider to be built.
#
# Every request names its authority in a `Host` header and connects to loopback
# regardless, because a session's own name is not something this machine's
# resolver has ever been told about.
run_serve_smoke() {
  local config_root="$1"
  local session_origin_host="${2:-}"
  local binary="$ROOT_PATH/target/debug/afui"
  local log="$TEST_TMP/serve.jsonl"
  local serve_pid url host page wire status
  local -a extra_args=()

  [ -n "$session_origin_host" ] && extra_args=(--session-origin-host "$session_origin_host")

  afdata_run --quiet cargo build --bin afui
  # `0` is how a person says "no limit", and the gate has to prove the CLI reads
  # it that way: the alternative spelling of nothing is a listener that stops
  # answering in the middle of this script.
  AFUI_CONFIG_DIR="$config_root" "$binary" session serve --listen 127.0.0.1:0 \
    --idle-minutes 0 "${extra_args[@]}" >"$log" 2>&1 &
  serve_pid=$!
  # shellcheck disable=SC2064
  trap "kill $serve_pid 2>/dev/null || true; rm -rf '$TEST_TMP'" EXIT

  for _ in $(seq 1 50); do
    [ -s "$log" ] && break
    sleep 0.1
  done
  head -n 1 "$log" >"$TEST_TMP/serving.json"
  url="$(afdata value "$TEST_TMP/serving.json" progress.serve_url --default "")"
  if [ -z "$url" ]; then
    afdata_error serve_not_started \
      "afui session serve did not report a URL" \
      "inspect $log" || :
    return 1
  fi
  # `http://<host>/<credential>/` split into the name the request claims and the
  # path it asks for.
  host="${url#http://}"
  page="/${host#*/}"
  host="${host%%/*}"
  wire="127.0.0.1:${host##*:}"

  for path in "$page" "${page}sessions"; do
    status="$(curl -sS -o /dev/null -w '%{http_code}' -H "Host: $host" "http://$wire$path")"
    [ "$status" = "200" ] || {
      afdata_error serve_page_unavailable "$path answered $status, expected 200" || :
      return 1
    }
  done

  # Anyone without the credential, and anyone guessing a proxy path.
  for path in "/" "/sessions" "/0000000000000000000000000000000000000000000000000000000000000000/" \
              "/s/00112233445566778899aabbccddeeff/"; do
    status="$(curl -sS -o /dev/null -w '%{http_code}' -H "Host: $host" "http://$wire$path")"
    [ "$status" = "404" ] || {
      afdata_error serve_unauthenticated_allowed \
        "$path answered $status; an unauthenticated request must be refused" || :
      return 1
    }
  done

  if [ -n "$session_origin_host" ]; then
    # The page answers under one name and no other, and a session's name opens
    # only the mount it belongs to — of which there are none here.
    local -a refused=(
      "127.0.0.1:${host##*:}|$page"
      "s-$(printf 'a%.0s' $(seq 1 52)).$host|/"
      "s-nope.$host|/"
    )
    local pair claimed
    for pair in "${refused[@]}"; do
      claimed="${pair%%|*}"
      path="${pair##*|}"
      status="$(curl -sS -o /dev/null -w '%{http_code}' -H "Host: $claimed" "http://$wire$path")"
      [ "$status" = "404" ] || {
        afdata_error serve_foreign_name_allowed \
          "$claimed$path answered $status; only the page's own name and a live session's may" || :
        return 1
      }
    done
  fi

  # An interrupt is the normal way to stop serving: the terminal event must be
  # a result and the exit status 0, the mirror image of a failed start.
  local serve_status=0
  kill -INT "$serve_pid" 2>/dev/null || true
  wait "$serve_pid" 2>/dev/null || serve_status=$?
  # shellcheck disable=SC2064
  trap "rm -rf '$TEST_TMP'" EXIT
  tail -n 1 "$log" >"$TEST_TMP/stopped.json"
  if [ "$serve_status" != 0 ] ||
    [ "$(afdata value "$TEST_TMP/stopped.json" result.code --default "")" != session_serve_stopped ]; then
    afdata_error serve_stop_failed \
      "afui session serve exited $serve_status without a session_serve_stopped result" \
      "inspect $log" || :
    return 1
  fi
}

# The release build, checked the way a release ships it.
run_release_smoke() {
  afdata_run --quiet cargo build --release --bin afui
  afdata_run --quiet ./scripts/release-smoke.sh target/release
}

# A real browser is a release check, not a requirement of every push. The
# fixture uses only loopback servers, a fresh profile and its own registry.
run_browser() {
  local browser_binary="${AFUI_TEST_BROWSER_BINARY:-}"
  local candidate config_root
  local -a test_args=(--release --test browser_smoke headless_browser_smoke)
  if [ "${1:-}" = window-shortcuts ]; then
    test_args=(--lib window::tests::chromium_window_close_shortcuts)
  fi
  if [ -n "$browser_binary" ]; then
    if [ ! -x "$browser_binary" ]; then
      afdata_error browser_unavailable \
        "AFUI_TEST_BROWSER_BINARY must name an executable Chrome or Chromium binary" || :
      return 1
    fi
  else
    for candidate in google-chrome google-chrome-stable chromium chromium-browser chrome chrome.exe; do
      browser_binary="$(command -v "$candidate" || true)"
      [ -n "$browser_binary" ] && break
    done
    if [ -z "$browser_binary" ]; then
      for candidate in \
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
        "/Applications/Chromium.app/Contents/MacOS/Chromium" \
        "${PROGRAMFILES:-/nonexistent}/Google/Chrome/Application/chrome.exe" \
        "${LOCALAPPDATA:-/nonexistent}/Google/Chrome/Application/chrome.exe"; do
        if [ -x "$candidate" ]; then
          browser_binary="$candidate"
          break
        fi
      done
    fi
  fi
  if [ -z "$browser_binary" ]; then
    if [ "${1:-}" = window-shortcuts ]; then
      afdata_error browser_unavailable \
        "window shortcut tests require Chrome or Chromium; set AFUI_TEST_BROWSER_BINARY" || :
      return 1
    fi
    afdata_log info \
      "browser smoke skipped: Chrome or Chromium is unavailable; set AFUI_TEST_BROWSER_BINARY to select it"
    return 0
  fi
  config_root="$TEST_TMP/browser-config"
  mkdir -p "$config_root"
  if command -v cygpath >/dev/null 2>&1; then
    config_root="$(cygpath -w "$config_root")"
    browser_binary="$(cygpath -w "$browser_binary")"
  fi
  AFUI_CONFIG_DIR="$config_root" AFUI_SAFE_MODE=1 AFUI_NO_REGISTRY=0 \
    AFUI_TEST_BROWSER_BINARY="$browser_binary" \
    afdata_run --quiet cargo test "${test_args[@]}" -- --ignored --exact
}

# A desktop check is separate from the headless page check: native menu
# dispatch, browser accelerators and Alt+F4 need a real desktop event loop.
# Linux callers provide an X11 display with a window manager and xdotool.
run_window_shortcuts() {
  case "$(uname -s)" in
    Darwin)
      afdata_run --quiet cargo test --lib window::tests::macos_window_close_shortcut \
        -- --ignored --exact
      afdata_run --quiet cargo test --lib window::tests::macos_window_minimise_is_not_a_close \
        -- --ignored --exact
      ;;
    Linux)
      if [ -z "${DISPLAY:-}" ] || ! command -v xdotool >/dev/null 2>&1; then
        afdata_error desktop_unavailable \
          "window shortcut tests require DISPLAY, an X11 window manager and xdotool" || :
        return 1
      fi
      run_browser window-shortcuts
      ;;
    MINGW*|MSYS*|CYGWIN*) run_browser window-shortcuts ;;
    *)
      afdata_error desktop_unavailable "window shortcut tests do not support this platform" || :
      return 1
      ;;
  esac
}

case "$MODE" in
  static)        run_static ;;
  unit)          run_unit ;;
  kernel)        run_page_kernel ;;
  smoke)         run_smoke ;;
  release-smoke) run_release_smoke ;;
  browser)       run_browser ;;
  window-shortcuts) run_window_shortcuts ;;
  release)       run_static; run_unit; run_smoke; run_release_smoke; run_browser ;;
  # Every push uses this portable gate. The release mode above adds the real
  # browser check without making Chrome a requirement of ordinary CI.
  all)           run_static; run_unit; run_smoke; run_release_smoke ;;
  *)
    afdata_error cli_error "unsupported test mode '$MODE'" \
      "try: $0 static|unit|kernel|smoke|release-smoke|browser|window-shortcuts|release|all" || :
    exit 2
    ;;
esac

afdata_result "agent-first-ui tests complete [$MODE]"
