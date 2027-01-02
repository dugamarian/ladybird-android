#!/usr/bin/env python3
#
# Copyright (c) 2026, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause
#
# Asks the OSV database (https://osv.dev) for known vulnerabilities of the third-party code in the app:
#
# - the C and C++ libraries from vcpkg, as vcpkg itself lists them for arm64-v8a,
# - the Rust crates in Cargo.lock, which include some that only build or test the engine,
# - the Java and Kotlin libraries that Gradle puts into a release APK.
#
# It writes a report in Markdown, to the summary of the run on GitHub Actions too, and fails when there is one that
# accepted-vulnerabilities.json doesn't explain. An entry there says why a vulnerability doesn't matter to the app, and
# ends on a date, so that someone looks at it again. One that a patch in our port of a library is named after is fixed.
#
# Needs the network, a JDK and an Android SDK for Gradle, and vcpkg as build-native.sh gets it, in Build/vcpkg-release
# or where VCPKG_ROOT says.

import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

from concurrent.futures import ThreadPoolExecutor
from datetime import date
from datetime import datetime
from datetime import timezone

ANDROID_DIR = pathlib.Path(__file__).resolve().parent
SOURCE_DIR = ANDROID_DIR.parent.parent
ACCEPTED_PATH = ANDROID_DIR / "accepted-vulnerabilities.json"

API = "https://api.osv.dev/v1"
MAXIMUM_QUERIES = 1000
TRIPLET = "arm64-android"

# OSV knows C and C++ libraries by their commits, as their versions have no common form. These are the repository of each
# port and the tag of its version, where {0} is the version as vcpkg has it, {1} with underscores and {2} with hyphens.
PORT_TAGS = {
    "abseil": ("https://github.com/abseil/abseil-cpp", "{0}"),
    "brotli": ("https://github.com/google/brotli", "v{0}"),
    "bzip2": ("https://gitlab.com/bzip2/bzip2.git", "bzip2-{0}"),
    "curl": ("https://github.com/curl/curl", "curl-{1}"),
    "dav1d": ("https://github.com/videolan/dav1d", "{0}"),
    "expat": ("https://github.com/libexpat/libexpat", "R_{1}"),
    "fast-float": ("https://github.com/fastfloat/fast_float", "v{0}"),
    "ffmpeg": ("https://github.com/FFmpeg/FFmpeg", "n{0}"),
    "freetype": ("https://github.com/freetype/freetype", "VER-{2}"),
    "harfbuzz": ("https://github.com/harfbuzz/harfbuzz", "{0}"),
    "icu": ("https://github.com/unicode-org/icu", "release-{0}"),
    "libavif": ("https://github.com/AOMediaCodec/libavif", "v{0}"),
    "libidn2": ("https://gitlab.com/libidn/libidn2.git", "v{0}"),
    "libjpeg-turbo": ("https://github.com/libjpeg-turbo/libjpeg-turbo", "{0}"),
    "liblzma": ("https://github.com/tukaani-project/xz", "v{0}"),
    "libpng": ("https://github.com/pnggroup/libpng", "v{0}"),
    "libpsl": ("https://github.com/rockdaboot/libpsl", "{0}"),
    "libspng": ("https://github.com/randy408/libspng", "v{0}"),
    "libvpx": ("https://github.com/webmproject/libvpx", "v{0}"),
    "libwebp": ("https://github.com/webmproject/libwebp", "v{0}"),
    "nghttp2": ("https://github.com/nghttp2/nghttp2", "v{0}"),
    "nghttp3": ("https://github.com/ngtcp2/nghttp3", "v{0}"),
    "ngtcp2": ("https://github.com/ngtcp2/ngtcp2", "v{0}"),
    "openssl": ("https://github.com/openssl/openssl", "openssl-{0}"),
    "opus": ("https://github.com/xiph/opus", "v{0}"),
    "pdfjs": ("https://github.com/mozilla/pdf.js", "v{0}"),
    "sdl3": ("https://github.com/libsdl-org/SDL", "release-{0}"),
    "simdjson": ("https://github.com/simdjson/simdjson", "v{0}"),
    "simdutf": ("https://github.com/simdutf/simdutf", "v{0}"),
    "sqlite3": ("https://github.com/sqlite/sqlite", "version-{0}"),
    "tiff": ("https://gitlab.com/libtiff/libtiff.git", "v{0}"),
    "wuffs": ("https://github.com/google/wuffs", "v{0}"),
    "zlib": ("https://github.com/madler/zlib", "v{0}"),
    "zmij": ("https://github.com/vitaut/zmij", "v{0}"),
    "zstd": ("https://github.com/facebook/zstd", "v{0}"),
}

# Our ports of these name a commit, rather than a version: the repository that the port's file has it for.
PORT_COMMITS = {
    "skia": "google/skia",
}

# What OSV can't tell about, which the report lists, so that nobody takes them for safe.
UNCHECKED_PORTS = {
    "angle": "its fixes are announced with Chrome's, not for ANGLE itself",
    "egl-registry": "only headers",
    "giflib": "OSV has no commits of it",
    "libiconv": "OSV has no commits of it",
    "libunistring": "OSV has no commits of it",
    "libyuv": "its fixes are announced with Chrome's, not for libyuv itself",
    "llvm-libc": "only headers",
    "opengl-registry": "only headers",
    "sfparse": "OSV has no commits of it",
    "vulkan": "only finds the system's library",
    "vulkan-headers": "only headers",
    "vulkan-memory-allocator": "OSV has no commits of it",
}


class Package:
    def __init__(self, source, name, version, query, patched=()):
        self.source = source
        self.name = name
        self.version = version
        self.query = query
        self.patched = frozenset(patched)


def run(arguments, **options):
    result = subprocess.run(
        [str(argument) for argument in arguments], capture_output=True, check=False, text=True, **options
    )
    if result.returncode != 0:
        sys.exit(f"{arguments[0]} failed:\n{result.stdout}{result.stderr}")
    return result.stdout


def request(path, body=None):
    data = None if body is None else json.dumps(body).encode()
    for attempt in range(4):
        if attempt > 0:
            time.sleep(5 * attempt)
        try:
            headers = {"Content-Type": "application/json"}
            with urllib.request.urlopen(urllib.request.Request(f"{API}/{path}", data, headers), timeout=60) as response:
                return json.load(response)
        except urllib.error.HTTPError as error:
            failure = f"{error}: {error.read(500).decode(errors='replace')}"
            if error.code != 429 and error.code < 500:
                break
        except (OSError, ValueError) as error:
            failure = str(error)
    sys.exit(f"OSV didn't answer {path}: {failure}")


def parse_plan(plan):
    """The ports that vcpkg would install for the phone, without those that only help to build on this computer."""
    line_format = re.compile(
        r"^ +(?:\* )?([a-z0-9-]+)(?:\[[^]]*\])?:([a-z0-9-]+)@([^ #]+)(?:#\d+)?(?: -- (.*))?$", re.MULTILINE
    )
    return [
        (name, version, overlay or None)
        for name, triplet, version, overlay in line_format.findall(plan)
        if triplet == TRIPLET
    ]


def commit_of_tag(repository, tag):
    listing = run(["git", "ls-remote", repository, f"refs/tags/{tag}", f"refs/tags/{tag}^{{}}"])
    commits = dict(reversed(line.split("\t")) for line in listing.splitlines())
    # An annotated tag is an object of its own, which the second name follows to the commit.
    commit = commits.get(f"refs/tags/{tag}^{{}}") or commits.get(f"refs/tags/{tag}")
    if not commit:
        sys.exit(f"{repository} has no tag {tag}: correct PORT_TAGS in {__file__}")
    return commit


def commit_of_port(name, overlay):
    if overlay:
        portfile = (pathlib.Path(overlay) / "portfile.cmake").read_text()
        if match := re.search(rf"REPO {re.escape(PORT_COMMITS[name])}\s+REF ([0-9a-f]{{40}})\b", portfile):
            return match.group(1)
    sys.exit(f"Can't tell which commit the port {name} builds: correct PORT_COMMITS in {__file__}")


def vulnerabilities_patched_by(overlay):
    """The IDs of the vulnerabilities that the patches of our port fix, such as that of CVE-2026-1234.patch."""
    if not overlay:
        return []
    portfile = (pathlib.Path(overlay) / "portfile.cmake").read_text()
    return re.findall(r"^ +((?:CVE|GHSA|OSV)-[\w-]+)\.patch$", portfile, re.MULTILINE)


def native_packages():
    """The libraries from vcpkg, and those of them that OSV can't tell about."""
    vcpkg_root = pathlib.Path(os.environ.get("VCPKG_ROOT") or SOURCE_DIR / "Build/vcpkg-release")
    with tempfile.TemporaryDirectory() as directory:
        plan = run(
            [
                vcpkg_root / "vcpkg",
                "install",
                "--dry-run",
                # Or vcpkg runs the compiler, for which it needs the NDK.
                "--feature-flags=-compilertracking",
                f"--triplet={TRIPLET}",
                f"--overlay-triplets={SOURCE_DIR / 'Meta/CMake/vcpkg/release-triplets'}",
                f"--x-manifest-root={SOURCE_DIR}",
                f"--x-install-root={directory}",
            ],
            env={**os.environ, "VCPKG_ROOT": str(vcpkg_root)},
        )
    ports = parse_plan(plan)
    if len(ports) < 20:
        sys.exit(f"vcpkg listed too few ports:\n{plan}")
    unknown = [
        name for name, _, _ in ports if name not in PORT_TAGS.keys() | PORT_COMMITS.keys() | UNCHECKED_PORTS.keys()
    ]
    if unknown:
        sys.exit(f"New ports, which PORT_TAGS or UNCHECKED_PORTS in {__file__} should have: {', '.join(unknown)}")

    def package_of(port):
        name, version, overlay = port
        if name in PORT_COMMITS:
            commit = commit_of_port(name, overlay)
        else:
            repository, tag = PORT_TAGS[name]
            commit = commit_of_tag(
                repository, tag.format(version, version.replace(".", "_"), version.replace(".", "-"))
            )
        return Package("vcpkg", name, version, {"commit": commit}, vulnerabilities_patched_by(overlay))

    with ThreadPoolExecutor(8) as executor:
        packages = list(executor.map(package_of, [port for port in ports if port[0] not in UNCHECKED_PORTS]))
    return packages, [(name, version) for name, version, _ in ports if name in UNCHECKED_PORTS]


def rust_packages():
    lock = (SOURCE_DIR / "Cargo.lock").read_text()
    # Those without a source are our own.
    crates = re.findall(r'^\[\[package\]\]\nname = "(.+)"\nversion = "(.+)"\nsource = "registry\+', lock, re.MULTILINE)
    if len(crates) < 100:
        sys.exit("Cargo.lock has too few crates")
    return [
        Package("Cargo", name, version, {"package": {"ecosystem": "crates.io", "name": name}, "version": version})
        for name, version in crates
    ]


def parse_gradle_dependencies(tree):
    # Such as "|    +--- group:name:1.0 -> 1.1 (*)", where Gradle chose another version than was asked for.
    line_format = re.compile(
        r"^[| ]*[+\\]--- ([^: ]+:[^: ]+)(?::(\{[^}\n]*\}|[^ \n]+))?(?: -> ([^ \n]+))?", re.MULTILINE
    )
    return sorted({(name, chosen or asked) for name, asked, chosen in line_format.findall(tree) if chosen or asked})


def java_packages():
    tree = run(
        [
            ANDROID_DIR / "gradlew",
            "--no-daemon",
            "--quiet",
            "dependencies",
            "--configuration=releaseRuntimeClasspath",
            # Nothing is built, but without a native build, Gradle would look for the NDK to make one.
            "-PladybirdNativeBuildDir=none",
        ],
        cwd=ANDROID_DIR,
    )
    if failed := [line for line in tree.splitlines() if line.endswith(" FAILED")]:
        sys.exit("Gradle can't get some of the libraries:\n" + "\n".join(failed))
    libraries = parse_gradle_dependencies(tree)
    if len(libraries) < 20:
        sys.exit(f"Gradle listed too few libraries:\n{tree}")
    return [
        Package("Gradle", name, version, {"package": {"ecosystem": "Maven", "name": name}, "version": version})
        for name, version in libraries
    ]


def find_vulnerabilities(packages):
    """Pairs of a package and the ID of a vulnerability it has."""
    found = []
    pending = [(package, package.query) for package in packages]
    while pending:
        batch, pending = pending[:MAXIMUM_QUERIES], pending[MAXIMUM_QUERIES:]
        results = request("querybatch", {"queries": [query for _, query in batch]})["results"]
        if len(results) != len(batch):
            sys.exit("OSV didn't answer each query")
        for (package, query), result in zip(batch, results):
            found += [(package, vulnerability["id"]) for vulnerability in result.get("vulns", [])]
            if token := result.get("next_page_token"):
                pending.append((package, {**query, "page_token": token}))
    return found


def is_informational(vulnerability, package):
    """Whether it only says, as some of RustSec's do, that nobody maintains the package any more, for example."""
    return any(
        affected.get("package", {}).get("name") == package.name
        and (affected.get("database_specific") or {}).get("informational")
        for affected in vulnerability.get("affected", [])
    )


def describe(vulnerability):
    text = vulnerability.get("summary") or vulnerability.get("details") or "No description"
    text = " ".join(text.split()).replace("|", "\\|")
    return text if len(text) <= 160 else text[:159] + "…"


def read_accepted(today):
    accepted = {}
    for entry in json.loads(ACCEPTED_PATH.read_text()):
        if date.fromisoformat(entry["until"]) >= today:
            for vulnerability_id in entry["ids"]:
                accepted[entry["package"], vulnerability_id] = entry["reason"]
    return accepted


def make_report(found, details, accepted, unchecked, package_count, today):
    """The report, and how many vulnerabilities nothing explains."""
    open_rows, accepted_rows, patched_rows, informational_rows = [], [], [], []
    seen, used = set(), set()
    for package, vulnerability_id in sorted(found, key=lambda pair: (pair[0].source, pair[0].name, pair[1])):
        vulnerability = details[vulnerability_id]
        if vulnerability.get("withdrawn"):
            continue
        # Several databases can have the same one, each under its own ID.
        ids = {vulnerability_id, *vulnerability.get("aliases", [])}
        if any((package.name, package.version, known_id) in seen for known_id in ids):
            continue
        seen.update((package.name, package.version, known_id) for known_id in ids)
        link = f"[{vulnerability_id}](https://osv.dev/vulnerability/{vulnerability_id})"
        row = f"| {package.name} {package.version} | {package.source} | {link} |"
        reasons = {
            key: accepted[key] for key in ((package.name, known_id) for known_id in sorted(ids)) if key in accepted
        }
        if ids & package.patched:
            patched_rows.append(f"{row} {describe(vulnerability)} |")
        elif reasons:
            used.update(reasons)
            accepted_rows.append(f"{row} {next(iter(reasons.values()))} |")
        elif is_informational(vulnerability, package):
            informational_rows.append(f"{row} {describe(vulnerability)} |")
        else:
            open_rows.append(f"{row} {describe(vulnerability)} |")

    def table(title, last_column, rows):
        header = [
            "",
            f"## {title} ({len(rows)})",
            "",
            f"| Package | From | ID | {last_column} |",
            "| --- | --- | --- | --- |",
        ]
        return header + rows if rows else []

    lines = [
        "# Known vulnerabilities of third-party code",
        "",
        f"Asked OSV about {package_count} packages on {today.isoformat()}.",
    ]
    if not open_rows:
        lines += ["", "Found none that isn't explained."]
    lines += table("To look at", "What it is", open_rows)
    lines += table("Accepted", "Why", accepted_rows)
    lines += table("Fixed by our patches", "What it is", patched_rows)
    lines += table("For information", "What it is", informational_rows)
    if unused := sorted(accepted.keys() - used):
        lines += ["", "## Accepted, but no longer found", ""]
        lines += [f"- {name}: {vulnerability_id}" for name, vulnerability_id in unused]
    lines += ["", "## Not checked", ""]
    lines += [f"- {name} {version}: {UNCHECKED_PORTS[name]}" for name, version in unchecked]
    return "\n".join(lines) + "\n", len(open_rows)


def main():
    today = datetime.now(timezone.utc).date()
    accepted = read_accepted(today)
    packages, unchecked = native_packages()
    packages += rust_packages() + java_packages()
    found = find_vulnerabilities(packages)
    ids = sorted({vulnerability_id for _, vulnerability_id in found})
    with ThreadPoolExecutor(8) as executor:
        details = dict(zip(ids, executor.map(lambda vulnerability_id: request(f"vulns/{vulnerability_id}"), ids)))

    report, open_count = make_report(found, details, accepted, unchecked, len(packages), today)
    print(report)
    if summary_path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary_path, "a") as summary:
            summary.write(report)
    if open_count > 0:
        sys.exit(f"{open_count} vulnerabilities to look at: update the package, or explain it in {ACCEPTED_PATH.name}")


if __name__ == "__main__":
    main()
