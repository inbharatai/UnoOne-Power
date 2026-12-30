#!/usr/bin/env python3
"""Shared distribution source and device-corpus checks; no mobile tree needed."""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path
from typing import Iterable

ROOT = Path(__file__).resolve().parents[2]

ACTIVE_ROOTS = (
    ROOT / "web-runtime" / "page-agent-unoone" / "src",
    ROOT / "web-runtime" / "page-agent-unoone" / "tests",
    ROOT / "web-runtime" / "page-agent-unoone" / "e2e",
    ROOT / "installer-pwa" / "src",
    ROOT / "installer-pwa" / "tests",
    ROOT / "distribution" / "api" / "src",
    ROOT / "distribution" / "api" / "tests",
    ROOT / "scripts" / "catalog",
)

TEXT_SUFFIXES = {".kt", ".kts", ".java", ".ts", ".tsx", ".js", ".mjs", ".json", ".xml", ".toml"}
SKIP_DIRS = {"build", "dist", "node_modules", ".gradle", ".cxx", ".externalNativeBuild", ".git", "playwright-report", "test-results"}
PROHIBITED_PATTERNS = {
    r"(?i)gemma[-_ ]?3n": "legacy Gemma 3n identifier",
    r"(?i)gemma-local": "legacy gemma-local folder",
    r"https?://example\.org": "dummy example.org URL",
    r"\bManifestSigningKey\b": "deleted inactive manifest signing key",
    r"\bManifestSignatureVerifier\b": "deleted API-dependent manifest verifier",
    r"\bManifestSigner\b": "deleted redundant bundled-manifest signer",
    r'"manifestSignature"\s*:': "blank/dead bundled-manifest signature field",
}

def iter_active_files() -> Iterable[Path]:
    seen: set[Path] = set()
    for root in ACTIVE_ROOTS:
        if not root.exists():
            continue
        candidates = [root] if root.is_file() else root.rglob("*")
        for path in candidates:
            if not path.is_file() or path.suffix.lower() not in TEXT_SUFFIXES:
                continue
            if any(part in SKIP_DIRS for part in path.parts):
                continue
            resolved = path.resolve()
            if resolved not in seen:
                seen.add(resolved)
                yield path


def scan_prohibited_text(errors: list[str]) -> None:
    compiled = [(re.compile(pattern), label) for pattern, label in PROHIBITED_PATTERNS.items()]
    for path in iter_active_files():
        try:
            text = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue
        relative = path.relative_to(ROOT).as_posix()
        for pattern, label in compiled:
            match = pattern.search(text)
            if match:
                line = text.count("\n", 0, match.start()) + 1
                errors.append(f"{relative}:{line}: {label}")


def validate_v3_corpus(errors: list[str]) -> None:
    # Execute schema, fixture, corpus and negative-aggregation tests, not source-text assertions.
    import runpy
    try:
        validator = runpy.run_path(str(ROOT / "evaluation/device-agent/validate.py"))
        validator["validate_corpus"]()
    except Exception as exc:
        errors.append(f"V3 schema/evaluation corpus: {exc}")


def main() -> int:
    errors: list[str] = []
    scan_prohibited_text(errors)
    validate_v3_corpus(errors)

    if errors:
        print("Shared distribution and corpus check failed:", file=sys.stderr)
        for error in errors:
            print(f" - {error}", file=sys.stderr)
        return 1

    print("Shared distribution and corpus checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
