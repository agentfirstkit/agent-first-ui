"""Verify Cargo's resolved public switches and isolated library feature sets."""

import itertools
import json
import subprocess
import sys
import tempfile
from pathlib import Path


def verify_exports(args, selection):
    """Compile against the library artifact before dev dependencies can unify features."""
    result = subprocess.run(
        ["cargo", "check", "--lib", *args, "--message-format=json"],
        check=False,
        stdout=subprocess.PIPE,
    )
    built = result.stdout
    for line in built.splitlines():
        diagnostic = json.loads(line)
        if diagnostic["reason"] == "compiler-message":
            print(diagnostic["message"]["rendered"], file=sys.stderr)
    result.check_returncode()
    artifacts = [
        msg
        for line in built.splitlines()
        if (msg := json.loads(line))["reason"] == "compiler-artifact"
    ]
    (library,) = [
        Path(path)
        for msg in artifacts
        if msg["target"]["name"] == "agent_first_ui"
        for path in msg["filenames"]
        if path.endswith(".rmeta")
    ]
    directories = sorted(
        {Path(path).parent for msg in artifacts for path in msg["filenames"]}
    )
    exports = {
        "view::ViewBinding": (),
        "theme::Rgb": (),
        "ToolManifest": (),
        "operations::UiOperations": (),
        "template::Template": ("template",),
        "UiPage": ("template",),
        "cli::UiDeliveryOffer": ("cli",),
        "describe_tool": ("cli",),
        "runtime_client::UiRuntimeClient": ("web",),
        "api::UiApi": ("web",),
        "api::api_commands": ("web", "cli"),
        "cli::content::render": ("template", "cli"),
        "commands::Commands": ("web", "cli", "template"),
    }
    with tempfile.TemporaryDirectory() as directory:
        cmd = [
            "rustc",
            "--edition=2024",
            "--crate-type=lib",
            "--emit=metadata",
            "--out-dir",
            directory,
            "--error-format=json",
            *[f"-Ldependency={path}" for path in directories],
            "--extern",
            f"agent_first_ui={library}",
            "-",
        ]
        for available in (True, False):
            names = [
                name
                for name, needs in exports.items()
                if set(needs).issubset(selection) == available
            ]
            if not names:
                continue
            source = "".join(f"pub use agent_first_ui::{name};\n" for name in names)
            result = subprocess.run(
                cmd, check=False, input=source, capture_output=True, text=True
            )
            diagnostics = [json.loads(line) for line in result.stderr.splitlines()]
            missing = set()
            for diagnostic in diagnostics:
                if diagnostic["level"] != "error" or not diagnostic["spans"]:
                    continue
                if (diagnostic["code"] or {}).get("code") not in {"E0432", "E0433"}:
                    sys.exit(result.stderr)
                for span in diagnostic["spans"]:
                    if span["is_primary"]:
                        name = names[span["line_start"] - 1]
                        expected = {
                            "::".join(name.split("::")[:i])
                            for i in range(1, len(name.split("::")) + 1)
                        }
                        if diagnostic["message"] not in {
                            f"unresolved import `agent_first_ui::{item}`"
                            for item in expected
                        } | {
                            f"cannot find `{name.split('::')[0]}` in `agent_first_ui`"
                        }:
                            sys.exit(result.stderr)
                        missing.add(name)
            if (available and result.returncode) or (
                not available and (not result.returncode or missing != set(names))
            ):
                sys.exit(f"unexpected exports {selection}: {source}\n{result.stderr}")


switches = ["template", "web", "cli"]
metadata = json.loads(
    subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]
    )
)
(package,) = [p for p in metadata["packages"] if p["name"] == "agent-first-ui"]
(binary,) = [
    t for t in package["targets"] if t["name"] == "afui" and "bin" in t["kind"]
]
features = package["features"]
if (
    set(features) != {"default", *switches}
    or features["default"] != switches
    or set(binary.get("required-features", [])) != set(switches)
):
    sys.exit(
        f"Cargo.toml: unexpected AFUI switches {sorted(features)}, defaults "
        f"{features['default']}, binary {binary.get('required-features')}"
    )
failures = []
for count in range(4):
    for selection in itertools.combinations(switches, count):
        args = ["--locked", "--no-default-features"]
        if selection:
            args.extend(["--features", ",".join(selection)])
        print(package["id"], selection, flush=True)
        tree = subprocess.check_output(
            [
                "cargo",
                "tree",
                *args,
                "--edges",
                "normal,build",
                "--prefix",
                "none",
                "--format",
                "{p}|{f}",
            ],
            text=True,
        )
        if not tree.strip():
            sys.exit("empty Cargo tree")
        for line in tree.splitlines():
            pkg, flags = line.removesuffix(" (*)").split("|")
            crate = pkg.split()[0]
            if "cli" not in selection and (
                crate == "clap"
                or (
                    crate == "agent-first-data"
                    and {"cli", "skill-admin"} & set(flags.split(","))
                )
            ):
                sys.exit(f"{selection} enables command dependencies: {line}")
            if "web" not in selection and crate in {
                "axum",
                "reqwest",
                "tokio",
                "tungstenite",
                "hyper",
                "tower",
                "yawc",
            }:
                sys.exit(f"{selection} enables web dependencies: {line}")
            if "template" not in selection and crate == "minijinja":
                sys.exit(f"{selection} enables the template engine: {line}")
            if not selection and crate == "jsonschema":
                sys.exit(f"Core enables JSON Schema: {line}")
        verify_exports(args, selection)
        if subprocess.run(
            ["cargo", "check", "--keep-going", "--all-targets", *args], check=False
        ).returncode:
            failures.append(selection)
if failures:
    sys.exit(f"failed targets: {failures}")
