#!/usr/bin/env bash
# Fixed test entrypoint for agent-first-ui.
#
# The single source of truth for how this spore is tested. CI, the monorepo
# driver (scripts/run.sh test agent-first-ui), and the release gate all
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
afdata_args_positional test_filter FILTER "Only the view browser tests whose name contains this (browser mode)" optional
afdata_args_parse "$@"
MODE="${test_mode:-all}"
# The listener the serve smoke starts, stopped at exit. Set before afdata_mktemp
# so the scratch directory is removed after the listener is gone.
SERVE_PID=""
trap '[ -z "$SERVE_PID" ] || afdata_stop TERM "$SERVE_PID" 5 || :' EXIT
afdata_mktemp -d TEST_TMP

run_clippy() {
  afdata_run --quiet cargo clippy --all-targets "$@" -- -D warnings
}

check_renderer_bundle() {
  local mode="$1"
  local tool_root="$TEST_TMP/renderer-tools"
  mkdir -p "$tool_root"
  cp tests/package.json tests/package-lock.json "$tool_root/"
  (
    cd "$tool_root"
    afdata_run --quiet npm ci --ignore-scripts
    afdata_run --quiet node "$ROOT_PATH/tests/renderer_bundle.mjs" "$mode"
  )
}

# The renderer conformance suite is data, and its parts must agree before anything
# runs it: every case validates against the schema, every MUST of the contract is
# covered, the manifest matches the bytes of the cases, and every component,
# property and function of the catalog has a web implementation and a case.
run_conformance_gate() {
  afdata_run --quiet node tests/renderer_conformance_check.mjs
  afdata_run --quiet node tests/renderer_conformance_manifest.mjs --check
  afdata_run --quiet cargo test --test view_conformance_gate
}

# Every tier a consumer can ask for, because a tier nothing builds is a tier
# that compiles by accident. The guard tier is the one a Provider depends on
# from an ungated template loader, and it is also the one a default
# build would never notice breaking, because the default build has axum in it.
run_static() {
  python3 -B scripts/features.py
  local tier
  # Parsing is not linting, and this ran neither until now. The pinned version
  # lives in the script itself, mirrored from the monorepo and compared byte for
  # byte there, so this spore and its siblings cannot drift onto different rules.
  "$ROOT_PATH/scripts/install-shellcheck.sh" --check "$ROOT_PATH"
  afdata_run --quiet cargo fmt --all --check
  afdata_run --quiet node --check tests/opaque_fetch_webkit.mjs
  afdata_run --quiet node --check tests/storage_origins.mjs
  afdata_run --quiet node --check tests/runtime_page.mjs
  afdata_run --quiet node --check tests/runtime_page_host_requests.mjs
  afdata_run --quiet node --check tests/wire_kernel.mjs
  afdata_run --quiet node --check tests/renderer_conformance_check.mjs
  afdata_run --quiet node --check tests/renderer_conformance_manifest.mjs
  check_renderer_bundle --check
  run_conformance_gate
  # Which layer expresses which runtime primitive, held to the Rust API and to
  # the cases each supported cell names.
  afdata_run --quiet cargo test --no-default-features --test primitive_coverage
  # The theme parameter table's generated blocks are current, and the page
  # stylesheets write no presentation literal of their own.
  afdata_run --quiet cargo run --quiet --no-default-features --example theme_generate -- --check
  # The agent's View catalog reference is the one generated from the catalog.
  afdata_run --quiet cargo run --quiet --no-default-features --example view_generate -- --check
  afdata_run --quiet "${AFDATA_BIN:-afdata}" skill validate skills/agent-first-ui
  run_clippy --no-default-features
  afdata_run --quiet cargo run --quiet --example schema_generate -- --check
  run_clippy --all-features
  run_clippy
  for tier in template web cli template,web template,cli web,cli template,web,cli; do
    run_clippy --no-default-features --features "$tier"
  done

}

isolate_test_sessions() {
  local test_launch_file="$TEST_TMP/test-launch.json"
  afdata object --field sessions_directory_path "$TEST_TMP/sessions" \
    --field config_directory_path "$TEST_TMP/config" > "$test_launch_file"
  export AFUI_LAUNCH_FILE="$test_launch_file"
}

run_unit() (
  local tier
  isolate_test_sessions
  afdata_run --quiet cargo test --config profile.test.debug=0 --config profile.test.incremental=false --doc
  afdata_run --quiet cargo test --config profile.test.debug=0 --config profile.test.incremental=false --all-targets
  afdata_run --quiet cargo test --config profile.test.debug=0 --config profile.test.incremental=false --all-targets --all-features
  afdata_run --quiet cargo test --config profile.test.debug=0 --config profile.test.incremental=false --all-targets --no-default-features
  afdata_run --quiet cargo test --config profile.test.debug=0 --config profile.test.incremental=false --doc --no-default-features --features template
  for tier in template web cli template,web template,cli web,cli template,web,cli; do
    afdata_run --quiet cargo test --config profile.test.debug=0 --config profile.test.incremental=false --all-targets --no-default-features --features "$tier"
  done
  run_transport
  python3 -B scripts/features.py
  run_page_kernel
  run_wire
  run_view
)

run_api() {
  afdata_run --quiet cargo test --no-default-features --features web,cli --lib api::commands::tests
  afdata_run --quiet cargo test --no-default-features --features web,cli --test operations_http --test api_commands
  afdata_run --quiet cargo run --no-default-features --features web,cli --example inspector -- api export --directory "$TEST_TMP"
  afdata_run --quiet afdata_cli lint --schema-document --violations-only "$TEST_TMP/openapi.json"
}

# The page kernel is JavaScript, and what it *does* is only checkable by
# running it. The Rust tests beside it cover what it is — one lexical binding,
# no markup, the reserved routes this crate answers; this covers the request-id
# correlation, the sequence gap, the stale autosave reply and the rest, in a
# sandbox with only as much browser as each primitive needs.
run_page_kernel() {
  afdata_run --quiet node tests/page_kernel.mjs
}

# The wire schema, its checked-in generated code, the fixture pairs both
# decoders are held to, and the page kernel's own codec.
run_wire() {
  afdata_run --quiet cargo test --test wire_generated
  afdata_run --quiet cargo test --test wire_samples
  afdata_run --quiet node tests/wire_kernel.mjs
}

run_transport() {
  afdata_run --quiet cargo test --lib session_transport::
  afdata_run --quiet cargo test --test transport --test session_serve --test cli_session_close
  local help
  help="$(cargo run --quiet --bin afui -- --help)"
  if [[ "$help" == *--link-credential* || "$help" == *--cipher-suite* ]]; then
    afdata_error unexpected_cli_option "AFUI help exposes a carrier option" || :
    return 1
  fi
  local tier tree dependency
  for tier in "" template web cli template,web template,cli web,cli template,web,cli; do
    local -a flags=(--no-default-features)
    if [[ -n "$tier" ]]; then
      flags+=(--features "$tier")
    fi
    tree="$(cargo tree --edges normal "${flags[@]}")"
    for dependency in chacha20poly1305 curve25519-dalek hkdf snow zstd; do
      if [[ "$tree" == *"$dependency v"* ]]; then
        afdata_error unexpected_dependency "$dependency must not be present in the '${tier:-featureless}' dependency tree" || :
        return 1
      fi
    done
  done
}

run_view() {
  afdata_run --quiet node --test tests/view_*.test.mjs
}

# The package ships the view model and its templates whole, and its spec/ is all
# an implementer in another language needs: the conformance suites are checked
# again from the spec of the unpacked crate, with nothing of this checkout
# beside it.
check_view_package() {
  local package_list file crate unpacked
  package_list="$TEST_TMP/package-files.txt"
  cargo package --list --allow-dirty > "$package_list"
  while IFS= read -r file; do
    if ! grep -Fqx "$file" "$package_list"; then
      afdata_error package_file_missing "package is missing $file" || :
      return 1
    fi
  done < <(find src/view src/templates spec -type f -print)
  afdata_run --quiet cargo package --allow-dirty --no-verify --target-dir "$TEST_TMP/package-target"
  unpacked="$TEST_TMP/unpacked"
  mkdir -p "$unpacked"
  for crate in "$TEST_TMP"/package-target/package/agent-first-ui-*.crate; do
    tar -xzf "$crate" -C "$unpacked"
  done
  # Only spec/ is kept, so a suite that reached outside it fails here.
  mkdir -p "$unpacked/only"
  mv "$unpacked"/agent-first-ui-*/spec "$unpacked/only/spec"
  afdata_run --quiet node tests/renderer_conformance_check.mjs "$unpacked/only/spec"
  afdata_run --quiet node tests/renderer_conformance_manifest.mjs --check "$unpacked/only/spec"
  cat "$package_list"
}

run_smoke() {
  local smoke_root="$TEST_TMP/workspace"
  local config_root="$TEST_TMP/config"
  local launch_file="$TEST_TMP/afui-launch.json"
  mkdir -p "$smoke_root" "$config_root"
  afdata object --field config_directory_path "$config_root" > "$launch_file"
  afdata_run --quiet cargo build --bin afui
  (
    cd "$smoke_root"
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend init reviewer case_review \
      --frontend-id custom_review
    # A new frontend starts as something a person can read rather than an empty
    # directory: what replacing the stylesheet takes on, and the floor that
    # replacing it cannot lose.
    grep -q "__afui/base.css" \
      .afui/frontends/reviewer/case_review/style.css
    grep -q -- "--afui-accent" \
      .afui/frontends/reviewer/case_review/style.css
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend check reviewer case_review
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend enable reviewer case_review
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend check reviewer case_review
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend diff reviewer case_review
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend disable reviewer case_review
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend check reviewer case_review --safe-mode
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" frontend list
    # A view template is the other kind of the same trusted pack: the same
    # verbs, the same trust store, told apart only by the noun.
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" template init case_review --from ask
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" template check case_review
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" template enable case_review
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" template diff case_review
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" template disable case_review
    AFUI_LAUNCH_FILE="$launch_file" afdata_run --quiet \
      "$ROOT_PATH/target/debug/afui" template list
  )
  run_serve_smoke "$launch_file"
  # The same verb in its other shape, where every session gets an origin of its
  # own. `*.localhost` is loopback in every browser with no DNS at all, which is
  # what makes this the shape a person tries first and the one a gate can run.
  run_serve_smoke "$launch_file" localhost
}

# `host serve` through the real binary: the CLI wiring, the credential it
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
  local launch_file="$1"
  local session_origin_host="${2:-}"
  local binary="$ROOT_PATH/target/debug/afui"
  local log="$TEST_TMP/serve.jsonl"
  local url host page wire status
  local -a extra_args=()

  [ -n "$session_origin_host" ] && extra_args=(--session-origin-host "$session_origin_host")

  afdata_run --quiet cargo build --bin afui
  # `0` is how a person says "no limit", and the gate has to prove the CLI reads
  # it that way: the alternative spelling of nothing is a listener that stops
  # answering in the middle of this script.
  afdata_spawn "$log" '&1' env AFUI_LAUNCH_FILE="$launch_file" "$binary" host serve \
    --listen 127.0.0.1:0 --idle-minutes 0 ${extra_args[@]+"${extra_args[@]}"}
  SERVE_PID="$AFDATA_SPAWN_PID"

  afdata_wait_line "$log" "$SERVE_PID" 5 >"$TEST_TMP/serving.json" || :
  url="$(afdata_cli value "$TEST_TMP/serving.json" /progress/serve_url --default-text "")"
  if [ -z "$url" ]; then
    afdata_error serve_not_started \
      "afui host serve did not report a URL" \
      "inspect $log" || :
    return 1
  fi
  # `http://<host>/<credential>/` split into the name the request claims and the
  # path it asks for.
  host="${url#http://}"
  page="/${host#*/}"
  host="${host%%/*}"
  wire="127.0.0.1:${host##*:}"

  # The control address is there for whoever holds the credential: a request
  # that is not an upgrade is refused as malformed, not as unknown.
  status="$(curl -sS -o /dev/null -w '%{http_code}' -H "Host: $host" "http://$wire${page}control")"
  [ "$status" = "400" ] || {
    afdata_error serve_control_unavailable "control answered $status, expected 400" || :
    return 1
  }
  status="$(curl -sS -o /dev/null -w '%{http_code}' -H "Host: $host" "http://$wire${page}sessions")"
  [ "$status" = "404" ] || {
    afdata_error serve_sessions_present "the removed sessions route answered $status, expected 404" || :
    return 1
  }
  status="$(curl -sS -o /dev/null -w '%{http_code}' -H "Host: $host" "http://$wire$page")"
  [ "$status" = "404" ] || {
    afdata_error serve_shell_present "the removed shell answered $status, expected 404" || :
    return 1
  }

  # Anyone without the credential, and anyone guessing a proxy path.
  for path in "/" "/sessions" "/control" "/0000000000000000000000000000000000000000000000000000000000000000/" \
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
  kill -INT "$SERVE_PID" 2>/dev/null || true
  wait "$SERVE_PID" 2>/dev/null || serve_status=$?
  SERVE_PID=""
  tail -n 1 "$log" >"$TEST_TMP/stopped.json"
  stopped_code="$(afdata_cli value "$TEST_TMP/stopped.json" /result/code --default-text "")"
  if [ "$serve_status" != 0 ] || [ "$stopped_code" != session_serve_stopped ]; then
    afdata_error serve_stop_failed \
      "afui host serve exited $serve_status without a session_serve_stopped result" \
      "inspect $log" || :
    return 1
  fi
}

# The release build, checked the way a release ships it.
run_release_smoke() {
  afdata_run --quiet cargo build --release --bin afui
  afdata_run --quiet ./scripts/release-smoke.sh target/release
}

# Pin the driver and its matching engine instead of inheriting an ambient
# installation. An explicit module override remains useful for engine audits.
setup_browser_driver() {
  if [ -z "${AFUI_TEST_PLAYWRIGHT_MODULE:-}" ]; then
    afdata_run --quiet npm ci --prefix "$ROOT_PATH/tests" --ignore-scripts
  fi
}

run_webkit() {
  setup_browser_driver
  if [ -z "${AFUI_TEST_PLAYWRIGHT_MODULE:-}" ]; then
    afdata_run node "$ROOT_PATH/tests/node_modules/playwright/cli.js" install webkit
  fi
  if [ "$(uname -s)" = Darwin ]; then
    # CFNetwork's first cookie-loader startup may block on a CoreAnalytics XPC
    # lookup after the bundled NetworkProcess enters its sandbox. Initialize an
    # ephemeral NSURLSession in a process-local constructor first; keep every
    # sandbox, cookie policy and browser origin/CSP check intact.
    export AFUI_TEST_WEBKIT_PREWARM_DYLIB="$TEST_TMP/webkit-network-prewarm.dylib"
    afdata_run --quiet xcrun clang -dynamiclib -fobjc-arc -Wall -Wextra -Werror \
      -framework Foundation tests/webkit_network_prewarm.m -o "$AFUI_TEST_WEBKIT_PREWARM_DYLIB"
  fi
  AFUI_TEST_STORAGE_ENGINE=webkit afdata_run cargo test --release --test port_origin_browser isolated_store_browser -- --ignored --exact --nocapture
  afdata_run node tests/opaque_fetch_webkit.mjs
  if [ "$(uname -s)" = Darwin ]; then
    local prewarm_process_count
    prewarm_process_count="$(awk '
      $1 == "network" && $2 == "loaded" { loaded[$3] = 1 }
      $1 == "network" && $2 == "completed" { completed[$3] = ($4 == "status=0") }
      END {
        count = 0
        for (pid in loaded) {
          if (!completed[pid]) exit 1
          count++
        }
        if (count == 0) exit 1
        print count
      }
    ' "$AFUI_TEST_WEBKIT_PREWARM_DYLIB.events")" || {
      afdata_error webkit_prewarm_failed "WebKit network initialization did not complete" || :
      return 1
    }
    afdata_log info "WebKit network initialization prewarm completed for $prewarm_process_count processes"
  fi
}

# A real browser is a release check, not a requirement of every push. The
# fixture uses only loopback servers, a fresh profile and its own registry.
run_browser() {
  local browser_binary=""
  local candidate config_root selected_config launch_file
  if [ -n "${AFUI_LAUNCH_FILE:-}" ]; then
    selected_config="$(afdata_cli value "$AFUI_LAUNCH_FILE" /config_directory_path --input-format json --default-text '')"
    if [ -n "$selected_config" ]; then
      case "$selected_config" in
        /*|[A-Za-z]:*) ;;
        *) selected_config="$(dirname "$AFUI_LAUNCH_FILE")/$selected_config" ;;
      esac
      if [ -f "$selected_config/config.json" ]; then
        browser_binary="$(afdata_cli value "$selected_config/config.json" /browser_binary_path --default-text '')"
      fi
    fi
  fi
  local -a test_args=(--release --test browser_smoke headless_browser_smoke)
  if [ "${1:-}" = window-shortcuts ]; then
    test_args=(--lib window::tests::chromium_window_close_shortcuts)
  fi
  if [ -n "$browser_binary" ]; then
    if [ ! -x "$browser_binary" ]; then
      afdata_error browser_unavailable \
        "The configured browser path must name an executable Chrome or Chromium binary" || :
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
        "window shortcut tests require Chrome or Chromium; set browser_binary_path in AFUI config.json" || :
      return 1
    fi
    afdata_log info \
      "browser smoke skipped: Chrome or Chromium is unavailable; set browser_binary_path in AFUI config.json to select it"
    return 0
  fi
  config_root="$TEST_TMP/browser-config"
  launch_file="$TEST_TMP/browser-launch.json"
  mkdir -p "$config_root"
  if command -v cygpath >/dev/null 2>&1; then
    config_root="$(cygpath -w "$config_root")"
    browser_binary="$(cygpath -w "$browser_binary")"
  fi
  afdata object --field browser_binary_path "$browser_binary" >"$config_root/config.json"
  afdata object --field config_directory_path "$config_root" >"$launch_file"
  if command -v cygpath >/dev/null 2>&1; then
    launch_file="$(cygpath -w "$launch_file")"
  fi
  local -a filter_args=()
  [ -n "${test_filter:-}" ] && filter_args=("$test_filter")
  if [ "${1:-}" != window-shortcuts ]; then
    setup_browser_driver
    AFUI_TEST_STORAGE_ENGINE=chromium AFUI_LAUNCH_FILE="$launch_file" \
      afdata_run cargo test --release --test port_origin_browser isolated_store_browser -- --ignored --exact --nocapture
    AFUI_LAUNCH_FILE="$launch_file" \
      afdata_run cargo test --test view_browser -- --ignored --nocapture --test-threads=1 ${filter_args[@]+"${filter_args[@]}"}
  fi
  AFUI_LAUNCH_FILE="$launch_file" \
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

# The Python SDK's AFDATA dependency. Beside the agent-first-data checkout it is
# that tree's own package. Standing alone, it is the published package the SDK
# declares, installed into python/.venv, whose python3 goes first on PATH so the
# unittest run and the Rust conformance tests that start `python3` both find it.
run_python_provider_sdk() {
  local sdk_path="$ROOT_PATH/python"
  local data_path="$ROOT_PATH/../agent-first-data/python"
  local search_path="$PATH"
  if [ -d "$data_path/agent_first_data" ]; then
    sdk_path="$sdk_path:$data_path"
  elif ! python3 -c 'import agent_first_data' >/dev/null 2>&1; then
    local venv="$ROOT_PATH/python/.venv" requirement bin
    requirement="$(afdata value "$ROOT_PATH/python/pyproject.toml" /project/dependencies/0)"
    afdata_run --quiet python3 -m venv "$venv"
    if [ -d "$venv/bin" ]; then bin="$venv/bin"; else bin="$venv/Scripts"; fi
    afdata_run --quiet "$bin/python" -m pip install -q "$requirement"
    search_path="$bin:$PATH"
  fi
  PATH="$search_path" PYTHONPATH="$sdk_path" afdata_run --quiet python3 -B -m unittest discover -s python/tests
  PATH="$search_path" afdata_run --quiet cargo test --all-features --test script_sdk_conformance -- --ignored python_provider_sdk
}

run_go_provider_sdk() {
  (cd go && afdata_run --quiet go test ./...)
  afdata_run --quiet cargo test --all-features --test script_sdk_conformance -- --ignored go_provider_sdk
}

run_typescript_provider_sdk() {
  (
    cd typescript
    afdata_run --quiet npm ci --ignore-scripts
    afdata_run --quiet npm run build
    afdata_run --quiet npm test
  )
  afdata_run --quiet cargo test --all-features --test script_sdk_conformance -- --ignored typescript_provider_sdk
}

run_bash_provider_sdk() {
  "$ROOT_PATH/scripts/install-shellcheck.sh" --check .
  # The helper is written against the AFDATA beside this checkout when there is
  # one, as the Python SDK is; a release behind it may lack a subcommand.
  local data_path="$ROOT_PATH/../agent-first-data" search_path="$PATH"
  if [ -f "$data_path/Cargo.toml" ]; then
    afdata_run --quiet cargo build --manifest-path "$data_path/Cargo.toml" \
      --target-dir "$data_path/target" --features skill --bin afdata
    search_path="$data_path/target/debug:$PATH"
  fi
  PATH="$search_path" afdata_run --quiet cargo test --all-features --test script_sdk_conformance -- --ignored bash_provider_sdk
}

run_provider_sdks() {
  afdata_run --quiet cargo test --all-features --test script_sdk_conformance
  run_python_provider_sdk
  run_go_provider_sdk
  run_typescript_provider_sdk
  run_bash_provider_sdk
}

# Child processes that publish implicitly must use a test registry.
case "$MODE" in
  api|launch|native-client|transport|script-provider|view|view-core|wire) isolate_test_sessions ;;
esac

case "$MODE" in
  generate)
    check_renderer_bundle --write
    cargo run --bin afui -- --docs > "$TEST_TMP/cli.md"
    # Command substitution drops trailing newlines; printf puts back exactly one.
    printf '%s\n' "$(cat "$TEST_TMP/cli.md")" >docs/cli.md
    # The conformance manifest lists every case by path and hash.
    node tests/renderer_conformance_manifest.mjs --write
    # Everything generated from the theme parameter table.
    afdata_run --quiet cargo run --quiet --no-default-features --example theme_generate -- --write
    # The agent's View catalog reference, from the catalog and its authoring notes.
    afdata_run --quiet cargo run --quiet --no-default-features --example view_generate -- --write
    # The Rust and the page kernel table generated from the protocols under spec/, and the
    # session samples and their expected content.
    AFUI_WIRE_REGENERATE=1 afdata_run --quiet cargo test --test wire_generated --test wire_samples
    ;;
  schemas)       afdata_run --quiet cargo run --quiet --example schema_generate -- --write ;;
  package)       check_view_package ;;
  format)        afdata_run --quiet cargo fmt --all ;;
  provider-check) run_clippy --all-features ;;
  provider-core) afdata_run cargo test --locked --no-default-features --test provider_core ;;
  features) python3 -B scripts/features.py ;;
  static)        run_static ;;
  unit)          run_unit ;;
  api)           run_api ;;
  launch)        afdata_run --quiet cargo test --test cli_show_ask --test hosted_delivery --test session_context ;;
  kernel)        run_page_kernel ;;
  wire)          run_wire ;;
  view-core)
    python3 -B scripts/features.py
    run_clippy --no-default-features
    afdata_run --quiet cargo test --no-default-features --lib --test view_unit
    afdata_run --quiet cargo test --no-default-features --features template --test view_unit
    afdata_run --quiet cargo test --test view_edits --test view_session
    run_view
    ;;
  view)          run_view ;;
  native-client) afdata_run --quiet cargo test --all-features --test runtime_client
                 afdata_run --quiet cargo test --all-features --test runtime_client_rows ;;
  transport)     run_transport ;;
  provider-sdks)  run_provider_sdks ;;
  provider-sdk-python) run_python_provider_sdk ;;
  provider-sdk-go) run_go_provider_sdk ;;
  provider-sdk-typescript) run_typescript_provider_sdk ;;
  provider-sdk-bash) run_bash_provider_sdk ;;
  script-provider) afdata_run --quiet cargo test --all-features --test script_provider --test script_view_provider --test script_events --test script_sdk_conformance ;;
  smoke)         run_smoke ;;
  release-smoke) run_release_smoke ;;
  browser)       run_browser ;;
  webkit)        run_webkit ;;
  window-shortcuts) run_window_shortcuts ;;
  release)       run_static; run_unit; run_smoke; run_release_smoke; run_browser ;;
  # Every push uses this portable gate. The release mode above adds the real
  # browser check without making Chrome a requirement of ordinary CI.
  all)           run_static; run_unit; run_smoke; run_release_smoke; run_provider_sdks ;;
  *)
    afdata_error cli_error "unsupported test mode '$MODE'" \
      "try: $0 generate|schemas|format|static|unit|api|launch|kernel|wire|native-client|transport|script-provider|provider-sdks|provider-sdk-python|provider-sdk-go|provider-sdk-typescript|provider-sdk-bash|smoke|release-smoke|browser|webkit|window-shortcuts|release|all" || :
    exit 2
    ;;
esac

afdata_result "agent-first-ui tests complete [$MODE]"
