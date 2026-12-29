#!/usr/bin/env python3
"""Validate the Admin UI client against the Rust-generated OpenAPI surface.

The checker intentionally reads the source-of-truth annotations and the single
frontend API client. It does not duplicate DTO schemas; Rust's ``utoipa`` tests
remain responsible for schema generation while this check prevents the UI from
calling an unregistered method/path pair.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HANDLERS = ROOT / "gateway" / "src" / "admin"
ADMIN_MODULE = HANDLERS / "mod.rs"
API_CLIENT = ROOT / "web" / "admin" / "src" / "hooks" / "useAdminApi.ts"

METHODS = "get|post|patch|delete|put|head|options"
OPENAPI_RE = re.compile(
    rf"#\[utoipa::path\((?P<body>.*?)\)\]", re.DOTALL
)
METHOD_RE = re.compile(rf"^\s*({METHODS})\s*,", re.MULTILINE)
PATH_RE = re.compile(r'path\s*=\s*"([^"]+)"')
CLIENT_RE = re.compile(
    rf"this\.client\.({METHODS})(?:<[^;()]+>)?\(\s*([`\"])(.*?)\2",
    re.DOTALL,
)


def normalize_path(path: str) -> str:
    """Normalize UI template parameters to OpenAPI ``{param}`` placeholders."""
    normalized = re.sub(r"\$\{[^}]+\}", "{param}", path)
    normalized = re.sub(r"\{[^}]+\}", "{param}", normalized)
    return normalized


def registered_handlers() -> set[str]:
    """Read the handlers explicitly included in ``AdminApiDoc.paths(...)``."""
    text = ADMIN_MODULE.read_text(encoding="utf-8")
    match = re.search(r"paths\((?P<body>.*?)\)\s*,\s*components", text, re.DOTALL)
    if not match:
        raise ValueError("AdminApiDoc paths(...) registration block not found")
    return set(re.findall(r"\b([A-Za-z_][A-Za-z0-9_]*)\b", match.group("body")))


def openapi_operations() -> tuple[set[tuple[str, str]], list[str]]:
    """Return annotated operations that are also registered in ``AdminApiDoc``."""
    registered = registered_handlers()
    operations: set[tuple[str, str]] = set()
    problems: list[str] = []
    for source in HANDLERS.glob("handlers_*.rs"):
        text = source.read_text(encoding="utf-8")
        for match in OPENAPI_RE.finditer(text):
            function_match = re.search(
                r"pub(?:\(super\))?\s+async\s+fn\s+([A-Za-z_][A-Za-z0-9_]*)",
                text[match.end() : match.end() + 1200],
            )
            if not function_match:
                continue
            function_name = function_match.group(1)
            if function_name == "openapi_handler":
                continue  # The document endpoint returns the spec and is intentionally not self-listed.
            if function_name not in registered:
                problems.append(
                    f"utoipa handler {function_name} is not registered in AdminApiDoc.paths(...)"
                )
                continue
            body = match.group("body")
            method = METHOD_RE.search(body)
            path = PATH_RE.search(body)
            if method and path:
                operations.add((method.group(1).lower(), normalize_path(path.group(1))))
    return operations, problems


def client_operations() -> set[tuple[str, str]]:
    text = API_CLIENT.read_text(encoding="utf-8")
    operations: set[tuple[str, str]] = set()
    for match in CLIENT_RE.finditer(text):
        method, path = match.group(1).lower(), match.group(3)
        operations.add((method, normalize_path(f"/api/v1{path}")))
    return operations


def validate() -> list[str]:
    backend, registration_problems = openapi_operations()
    frontend = client_operations()
    missing = sorted(frontend - backend)
    return registration_problems + [
        f"UI operation is absent from OpenAPI: {method.upper()} {path}"
        for method, path in missing
    ]


def run_self_test() -> int:
    original = API_CLIENT.read_text(encoding="utf-8")
    try:
        mutated = original.replace('this.client.get<NodeView[]>("/nodes"', 'this.client.get<NodeView[]>("/missing"', 1)
        if mutated == original:
            print("[check-admin-openapi] FAIL: self-test mutation target missing", file=sys.stderr)
            return 1
        parsed = {
            (m.group(1).lower(), normalize_path(f"/api/v1{m.group(3)}"))
            for m in CLIENT_RE.finditer(mutated)
        }
        backend, registration_problems = openapi_operations()
        missing = sorted(parsed - backend) + registration_problems
        if not missing:
            print("[check-admin-openapi] FAIL: self-test mutation stayed green", file=sys.stderr)
            return 1
        print("[check-admin-openapi] self-test OK: missing UI operation correctly fails")
        return 0
    finally:
        pass


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        return run_self_test()
    problems = validate()
    if problems:
        print("[check-admin-openapi] FAIL:", file=sys.stderr)
        for problem in problems:
            print(f"  - {problem}", file=sys.stderr)
        return 1
    backend, _ = openapi_operations()
    print(f"[check-admin-openapi] OK: {len(client_operations())} UI operations match OpenAPI ({len(backend)} registered operations)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
