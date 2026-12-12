#!/usr/bin/env python3
"""Generate the signed-manifest payload (latest.json) for Sharlayan releases.

Conforms to Confluence RELEASE_PIPELINE §4 (schema v1):
- Scans the release output directory for the expected tarball and AppImage
- Computes exact byte sizes and lowercase SHA-256 digests from disk
- Emits dual-source URLs (Bitiful CDN primary, GitHub Releases fallback)
- Reads min_supported / revoked from packaging/release-policy.json
- Enforces strict semver, channel, URL, size (<= 256 MiB), and manifest size (<= 32 KiB) constraints
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import re
import sys
from pathlib import Path

SCHEMA_VERSION = 1
ALLOWED_CHANNELS = ("beta", "stable")
MAX_ASSET_BYTES = 256 * 1024 * 1024
MAX_MANIFEST_BYTES = 32 * 1024
MAX_NOTES_BYTES = 2048

SEMVER_RE = re.compile(r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$")
TAG_RE = re.compile(r"^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$")
REPO_RE = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def validate_safe_filename(name: str) -> None:
    if not name or "/" in name or "\\" in name or ".." in name:
        raise ValueError(f"unsafe asset filename: {name!r}")


def load_policy(policy_path: Path, current_version: str) -> tuple[str | None, list[str]]:
    if not policy_path.is_file():
        raise ValueError(f"release policy file not found: {policy_path}")
    data = json.loads(policy_path.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise ValueError("release policy must be a JSON object")

    min_supported = data.get("min_supported")
    if min_supported is not None:
        if not isinstance(min_supported, str) or not SEMVER_RE.match(min_supported):
            raise ValueError(
                f"policy min_supported must be pure 3-part semver or null, got: {min_supported!r}"
            )

    revoked_raw = data.get("revoked", [])
    if not isinstance(revoked_raw, list):
        raise ValueError("policy revoked must be a JSON array")
    revoked: list[str] = []
    seen: set[str] = set()
    for item in revoked_raw:
        if not isinstance(item, str) or not SEMVER_RE.match(item):
            raise ValueError(
                f"policy revoked entry must be pure 3-part semver, got: {item!r}"
            )
        if item == current_version:
            raise ValueError(
                f"current release version {current_version} cannot be listed in policy revoked"
            )
        if item not in seen:
            seen.add(item)
            revoked.append(item)

    return min_supported, revoked


def sanitize_release_notes(raw: str, tag: str) -> str:
    """Normalize optional tag release notes, dropping trivial default 'Release vX.Y.Z' lines."""
    normalized = raw.replace("\r\n", "\n").replace("\r", "\n").strip()
    if not normalized:
        return ""
    if normalized.lower() in {f"release {tag}".lower(), tag.lower()}:
        return ""
    encoded = normalized.encode("utf-8")
    if len(encoded) <= MAX_NOTES_BYTES:
        return normalized
    # Truncate cleanly on a UTF-8 character boundary with an ellipsis marker.
    ellipsis = "\n…"
    budget = MAX_NOTES_BYTES - len(ellipsis.encode("utf-8"))
    cut = encoded[:budget].decode("utf-8", errors="ignore").rstrip()
    return cut + ellipsis


def build_manifest(
    *,
    tag: str,
    channel: str,
    release_dir: Path,
    base_url: str,
    github_repo: str,
    notes_url: str,
    policy_path: Path,
    published_at: str | None = None,
    notes_file: Path | None = None,
) -> dict:
    m = TAG_RE.match(tag)
    if not m:
        raise ValueError(
            f"tag must be pure 3-part semver prefixed with 'v' (e.g. v0.2.0), got: {tag!r}"
        )
    version = tag[1:]

    if channel not in ALLOWED_CHANNELS:
        raise ValueError(f"channel must be one of {ALLOWED_CHANNELS}, got: {channel!r}")

    clean_base = base_url.strip().rstrip("/")
    if not clean_base.startswith("https://"):
        raise ValueError(f"base_url must use https://, got: {base_url!r}")

    clean_repo = github_repo.strip()
    if not REPO_RE.match(clean_repo):
        raise ValueError(f"github_repo must be '<owner>/<repo>', got: {github_repo!r}")

    clean_notes = notes_url.strip()
    if not clean_notes.startswith("https://"):
        raise ValueError(f"notes_url must use https://, got: {notes_url!r}")

    if published_at is None:
        published_at = (
            dt.datetime.now(dt.timezone.utc)
            .replace(microsecond=0)
            .isoformat()
            .replace("+00:00", "Z")
        )

    min_supported, revoked = load_policy(policy_path, version)

    expected_assets = [
        ("tarball", f"sharlayan-{tag}-x86_64-linux.tar.gz"),
        ("appimage", f"Sharlayan-{tag}-x86_64.AppImage"),
    ]

    assets: list[dict] = []
    for kind, filename in expected_assets:
        validate_safe_filename(filename)
        asset_path = release_dir / filename
        if not asset_path.is_file():
            raise FileNotFoundError(f"expected release asset missing: {asset_path}")

        size = asset_path.stat().st_size
        if size <= 0 or size > MAX_ASSET_BYTES:
            raise ValueError(
                f"asset {filename} size {size} out of allowed bounds (1..={MAX_ASSET_BYTES})"
            )

        digest = sha256_file(asset_path)
        assets.append(
            {
                "kind": kind,
                "name": filename,
                "size": size,
                "sha256": digest,
                "urls": [
                    f"{clean_base}/releases/{tag}/{filename}",
                    f"https://github.com/{clean_repo}/releases/download/{tag}/{filename}",
                ],
            }
        )

    manifest: dict = {
        "schema": SCHEMA_VERSION,
        "channel": channel,
        "version": version,
        "tag": tag,
        "published_at": published_at,
        "notes_url": clean_notes,
        "min_supported": min_supported,
        "revoked": revoked,
        "assets": assets,
    }
    if notes_file is not None and notes_file.is_file():
        clean_notes_text = sanitize_release_notes(
            notes_file.read_text(encoding="utf-8", errors="replace"),
            tag,
        )
        if clean_notes_text:
            manifest["notes"] = clean_notes_text
    return manifest


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Generate Sharlayan signed-manifest payload (latest.json)."
    )
    parser.add_argument("--tag", required=True, help="Release git tag (e.g. v0.2.0)")
    parser.add_argument(
        "--channel",
        default="beta",
        choices=ALLOWED_CHANNELS,
        help="Update channel (default: beta)",
    )
    parser.add_argument(
        "--release-dir",
        default="release-out",
        type=Path,
        help="Directory containing packaged tar.gz and AppImage (default: release-out)",
    )
    parser.add_argument(
        "--base-url",
        default="https://sharlayan.astrianzheng.cn",
        help="Primary CDN base URL (default: https://sharlayan.astrianzheng.cn)",
    )
    parser.add_argument(
        "--github-repo",
        default="Astrian/sharlayan",
        help="GitHub repository slug '<owner>/<repo>' (default: Astrian/sharlayan)",
    )
    parser.add_argument(
        "--notes-url",
        required=True,
        help="HTTPS URL to the GitHub Release notes page",
    )
    parser.add_argument(
        "--policy",
        default=Path("packaging/release-policy.json"),
        type=Path,
        help="Path to release-policy.json (default: packaging/release-policy.json)",
    )
    parser.add_argument(
        "--notes-file",
        default=None,
        type=Path,
        help="Optional UTF-8 Markdown/text release notes file (e.g. extracted from annotated git tag)",
    )
    parser.add_argument(
        "--published-at",
        default=None,
        help="Optional RFC3339 UTC timestamp override (for deterministic tests)",
    )
    parser.add_argument(
        "--out",
        required=True,
        type=Path,
        help="Output path for latest.json",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    manifest = build_manifest(
        tag=args.tag,
        channel=args.channel,
        release_dir=args.release_dir,
        base_url=args.base_url,
        github_repo=args.github_repo,
        notes_url=args.notes_url,
        policy_path=args.policy,
        published_at=args.published_at,
        notes_file=args.notes_file,
    )
    encoded = (json.dumps(manifest, indent=2, ensure_ascii=False) + "\n").encode("utf-8")
    if len(encoded) > MAX_MANIFEST_BYTES:
        raise ValueError(
            f"generated manifest is {len(encoded)} bytes, exceeding {MAX_MANIFEST_BYTES}-byte limit"
        )

    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_bytes(encoded)
    print(
        f"✓ Generated update manifest {args.out} "
        f"(schema={manifest['schema']}, channel={manifest['channel']}, "
        f"version={manifest['version']}, {len(encoded)} bytes)"
    )
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        raise SystemExit(1)
