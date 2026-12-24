#!/usr/bin/env python3
"""Reports what the patched copy of tiberius needs, as GitHub issues.

Looks for newer releases and for security advisories. Dependabot and similar
tools do not see a copied dependency. Without --open-issues it only prints.

See docs/decisions/0005-patched-tiberius.md.
"""

import json
import re
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INDEX = "https://index.crates.io/ti/be/tiberius"
ADVISORIES = "https://api.osv.dev/v1/query"
DECISION = "docs/decisions/0005-patched-tiberius.md"


def fetch(url, body=None):
    data = json.dumps(body).encode() if body else None
    headers = {"User-Agent": "timora-ci", "Content-Type": "application/json"}
    request = urllib.request.Request(url, data, headers)
    with urllib.request.urlopen(request, timeout=30) as response:
        return response.read().decode()


def current_version():
    manifest = (ROOT / "vendor/tiberius/Cargo.toml").read_text()
    return re.search(r'^version = "(.+)"', manifest, re.MULTILINE).group(1)


def number(version):
    return tuple(int(part) for part in version.split("."))


def new_release(current):
    """The newest stable release after the current one, or None."""
    releases = [json.loads(line) for line in fetch(INDEX).splitlines()]
    versions = [
        release["vers"]
        for release in releases
        if not release["yanked"] and re.fullmatch(r"\d+\.\d+\.\d+", release["vers"])
    ]
    newest = max(versions, key=number)
    return newest if number(newest) > number(current) else None


def patch_applies(version):
    with tempfile.TemporaryDirectory() as directory:
        script = ROOT / "scripts/vendor-tiberius.sh"
        return subprocess.run([script, version, directory]).returncode == 0


def release_issue(current, version):
    applies = "still applies" if patch_applies(version) else "does **not** apply any more"
    return (
        f"tiberius {version} is available",
        f"""Timora uses a patched copy of tiberius {current}. Our patch {applies} to {version}.

1. Check whether {version} contains the fix: point the workspace at the published
   crate, without `[patch.crates-io]`, and run `cargo test -p timora-drivers` with Docker.
2. If the `cancel` tests pass, delete `vendor/` and its scripts and workflow.
3. Otherwise run `scripts/vendor-tiberius.sh {version}`, update the version in
   `Cargo.toml` and run the tests again. If the message test fails, correct
   `INFO_LINE` in `messages.rs`.

Background: `{DECISION}`.""",
    )


def advisory_issues(current):
    package = {"name": "tiberius", "ecosystem": "crates.io"}
    answer = json.loads(fetch(ADVISORIES, {"package": package, "version": current}))
    seen = set()
    for advisory in answer.get("vulns", []):
        names = {advisory["id"], *advisory.get("aliases", [])}
        if not names & seen:
            yield (
                f"Security advisory {advisory['id']} affects tiberius {current}",
                f"""{advisory.get("summary", "No summary.")}

https://osv.dev/vulnerability/{advisory["id"]}

Timora uses a patched copy of this version, so a fixed release does not arrive
by itself. Move to one, or add the fix to `vendor/tiberius.patch`.

Background: `{DECISION}`.""",
            )
        seen |= names


def open_issue(title, body):
    listing = ["gh", "issue", "list", "--state", "all", "--limit", "1000", "--json", "title"]
    issues = json.loads(subprocess.check_output(listing))
    # A closed issue counts too: someone has already decided about it.
    if any(issue["title"] == title for issue in issues):
        print("There is already an issue.")
        return
    subprocess.run(["gh", "issue", "create", "--title", title, "--body", body], check=True)


def main():
    current = current_version()
    findings = list(advisory_issues(current))
    release = new_release(current)
    if release:
        findings.append(release_issue(current, release))
    if not findings:
        print(f"tiberius {current} is the newest release and has no known advisories.")
    for title, body in findings:
        print(f"\n{title}\n\n{body}\n")
        if "--open-issues" in sys.argv[1:]:
            open_issue(title, body)


if __name__ == "__main__":
    main()
