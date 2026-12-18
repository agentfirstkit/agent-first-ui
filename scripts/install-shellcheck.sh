#!/bin/bash
# Provision the one ShellCheck version this project's checks are defined
# against, and own the version number so nothing else has to repeat it.
#
# ShellCheck's rule set moves between releases, and not only by adding rules:
# 0.9.0 reports SC2015 on an `A && B || C` whose C is an error handler, 0.11.0
# recognizes the handler and stays quiet. So "whatever shellcheck is on PATH"
# makes this check say different things on two machines, and the disagreement
# does not surface until the gate passes locally and the same tree fails in CI
# — the one moment it costs the most.
#
# A pin cannot be satisfied by a package manager. Ubuntu 24.04's archive ships
# 0.9.0, two majors behind, and Homebrew tracks latest, so neither can be asked
# for a specific version. The upstream release binaries can, which is why this
# downloads rather than installs.
#
# Local machines are not asked to run this. A developer's ShellCheck comes from
# their own package manager, and the check that uses it compares that version
# against --print-version and says so when the two have drifted apart. The
# download is for CI, where the runner image's version is not ours to choose.
#
# This file is mirrored verbatim into every spore that runs the check in its own
# CI, and the copies are compared byte for byte, so nothing in it may depend on
# where it sits.

# shellcheck disable=SC2154  # Argument variables are assigned by the Bash kit.
set -euo pipefail

_AFDATA_BASH_SOURCE="$("${AFDATA_BIN:-afdata}" shell bash)"
# shellcheck source=/dev/stdin
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE

SHELLCHECK_VERSION=0.11.0

# A user-level cache rather than one inside the checkout. That keeps this file
# byte-identical wherever it sits — it never has to work out which project it
# belongs to — so the copies can be verified by comparison instead of by
# reading them. It also survives the `target/` wipes releases do to reclaim
# disk, and is shared by every project on the machine.
cache_dir() {
  local root="${SHELLCHECK_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/agentfirstkit}"
  printf '%s\n' "$root/shellcheck-$SHELLCHECK_VERSION"
}

# Name the upstream asset for this host. Windows is deliberately absent: see
# the refusal in `install` below.
asset_name() {
  local kernel machine
  kernel="$(uname -s)"
  machine="$(uname -m)"
  case "$kernel" in
    Linux) kernel=linux ;;
    Darwin) kernel=darwin ;;
    *)
      printf 'unsupported\n'
      return 0
      ;;
  esac
  case "$machine" in
    x86_64 | amd64) machine=x86_64 ;;
    arm64 | aarch64) machine=aarch64 ;;
    *)
      printf 'unsupported\n'
      return 0
      ;;
  esac
  printf 'shellcheck-v%s.%s.%s.tar.gz\n' "$SHELLCHECK_VERSION" "$kernel" "$machine"
}

# The version a ShellCheck binary reports: its `--version` output is a
# `version: X` line among others, which is read here without any pattern.
binary_version() {
  local report line
  report="$("$1" --version)" || return
  while IFS= read -r line; do
    case "$line" in
      "version: "*)
        printf '%s\n' "${line#version: }"
        return 0
        ;;
    esac
  done <<<"$report"
  afdata_error shellcheck_version_unreadable "$1 did not report a version" || :
  return 1
}

install() {
  local dir binary asset url
  dir="$(cache_dir)"
  binary="$dir/shellcheck"
  if [ -x "$binary" ]; then
    printf '%s\n' "$binary"
    return 0
  fi

  asset="$(asset_name)"
  if [ "$asset" = unsupported ]; then
    # Shell scripts are platform-independent text, so the Linux and macOS legs
    # already check every byte of them. A third run on a platform upstream
    # publishes no tarball for would add no coverage, so this is a refusal
    # rather than a gap — and `scripts/test.sh` says out loud which platforms
    # carry the check.
    afdata_error shellcheck_unsupported_platform \
      "no pinned ShellCheck build for $(uname -s)/$(uname -m)" \
      "the Linux and macOS legs check the same files" || :
    return 1
  fi

  url="https://github.com/koalaman/shellcheck/releases/download/v$SHELLCHECK_VERSION/$asset"
  afdata_log info "Provisioning ShellCheck $SHELLCHECK_VERSION from $url"
  mkdir -p "$dir"
  # Extracted straight into its final directory, so there is no temporary tree
  # to clean up and therefore no `rm -rf` in a script that runs in CI.
  # --strip-components drops the archive's own `shellcheck-v<version>/` prefix;
  # both GNU and BSD tar accept it.
  # --retry-all-errors because the default --retry ignores a connection reset
  # part-way through the transfer, which is the failure this download actually
  # sees; without it a flaky network reads as a broken pin.
  afdata_run --quiet curl -fsSL --retry 6 --retry-all-errors "$url" -o "$dir/$asset" || return
  afdata_run --quiet tar -xzf "$dir/$asset" -C "$dir" --strip-components=1 || return
  rm -f "$dir/$asset"
  if [ ! -x "$binary" ]; then
    afdata_error shellcheck_archive_invalid "$asset did not contain a shellcheck binary" || :
    return 1
  fi
  # Prove the download is the version it was asked for before anything trusts
  # it: a redirected or cached archive that is silently a different release
  # would reintroduce exactly the drift this pin exists to remove.
  local got
  got="$(binary_version "$binary")" || return
  if [ "$got" != "$SHELLCHECK_VERSION" ]; then
    afdata_error shellcheck_version_mismatch \
      "downloaded ShellCheck reports $got, expected $SHELLCHECK_VERSION" || :
    return 1
  fi
  printf '%s\n' "$binary"
}

# Resolve the binary to check with: the provisioned pin if CI put one there,
# otherwise the machine's own, which is then held to the same version. Prints
# the path, or the word `skip` on a platform upstream publishes no build for.
resolve_for_check() {
  local binary found
  binary="$(cache_dir)/shellcheck"
  if [ ! -x "$binary" ]; then
    if command -v shellcheck >/dev/null 2>&1; then
      binary=shellcheck
    else
      case "$(uname -s)" in
        Linux | Darwin)
          afdata_error shellcheck_missing \
            "ShellCheck $SHELLCHECK_VERSION is required and was not found" \
            "install it (e.g. brew install shellcheck), or run $0 --install to fetch the pinned build" || :
          return 1
          ;;
        *)
          printf 'skip\n'
          return 0
          ;;
      esac
    fi
  fi
  found="$(binary_version "$binary")" || return
  if [ "$found" != "$SHELLCHECK_VERSION" ]; then
    # Its rules differ between releases, so a tree that passes here would not
    # necessarily pass CI.
    afdata_error shellcheck_version_drift \
      "ShellCheck $found is installed, but these checks are defined against $SHELLCHECK_VERSION" \
      "upgrade to $SHELLCHECK_VERSION, or, if $found is the newer one, move the pin in this file and re-run" || :
    return 1
  fi
  printf '%s\n' "$binary"
}

check() {
  local root="${1:-.}"
  local binary files script
  binary="$(resolve_for_check)" || return 1
  if [ "$binary" = skip ]; then
    # Shell scripts are platform-independent text and the Linux and macOS runs
    # read every byte of them, so coverage is complete without this platform.
    # Said out loud, because a skip that prints nothing looks like a pass.
    afdata_result "ShellCheck skipped on $(uname -s): the Linux and macOS runs check the same files"
    return 0
  fi

  # One argument list, not a loop: shellcheck reads stdin, so a `while read`
  # loop feeding it filenames has the rest of its input swallowed by the first
  # call and silently checks a single file.
  files=()
  while IFS= read -r script; do
    [ -n "$script" ] || continue
    files+=("$script")
  done < <(find "$root" \
    \( -name .git -o -name target -o -name node_modules -o -name .venv \
      -o -name dist -o -name build -o -name __pycache__ \) -prune -o \
    -name '*.sh' -type f -print 2>/dev/null | LC_ALL=C sort)

  if [ "${#files[@]}" -eq 0 ]; then
    afdata_result "ShellCheck: no shell scripts under $root"
    return 0
  fi
  # A checked script may use `source=/dev/stdin` for generated runtime code.
  # Under `-x`, inheriting an interactive terminal makes ShellCheck wait for
  # input forever; CI happens to provide EOF, so close stdin explicitly and
  # keep local and CI behavior identical.
  if ! "$binary" -x "${files[@]}" </dev/null; then
    afdata_error shellcheck_failed "ShellCheck reported findings" "fix the findings listed above" || :
    return 1
  fi
  afdata_result "ShellCheck $SHELLCHECK_VERSION clean: ${#files[@]} script(s)"
}

# --print-version, --print-path and --install write a bare value on stdout for
# their callers; --check reports through ordinary AFDATA events.
afdata_args_begin "install-shellcheck.sh [--print-version | --print-path | --install | --check [ROOT]]"
afdata_args_positional check_root ROOT "Directory --check scans (default: the current directory)" optional
afdata_args_flag print_version --print-version "Print the pinned version and exit"
afdata_args_flag print_path --print-path "Print where --install puts the binary, and exit"
afdata_args_flag install_pinned --install "Download the pinned version if it is not already there, then print the binary's path (default)"
afdata_args_flag check_tree --check "ShellCheck every *.sh under ROOT with the pinned version"
case "${1:-}" in
  --check) ;;
  *) afdata_args_raw_output ;;
esac
afdata_args_parse "$@"

modes=0
for chosen in "$print_version" "$print_path" "$install_pinned" "$check_tree"; do
  if [ "$chosen" = true ]; then modes=$((modes + 1)); fi
done
if [ "$modes" -gt 1 ]; then
  afdata_error cli_error "choose one of --print-version, --print-path, --install and --check" || :
  exit 2
fi
if [ -n "$check_root" ] && [ "$check_tree" != true ]; then
  afdata_error cli_error "ROOT is only used with --check" || :
  exit 2
fi

if [ "$print_version" = true ]; then
  printf '%s\n' "$SHELLCHECK_VERSION"
elif [ "$print_path" = true ]; then
  printf '%s\n' "$(cache_dir)/shellcheck"
elif [ "$check_tree" = true ]; then
  check "${check_root:-.}"
else
  install
fi
