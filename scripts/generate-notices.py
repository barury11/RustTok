#!/usr/bin/env python3
"""Generate reproducible dependency notices from the locked offline Cargo graph.

Run after cargo fetch --locked and installation of rust-docs for the pinned
toolchain. Outputs are CI artifacts, not checked-in application source.
Requires Python 3.11 or newer; only the standard library is used.
"""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
TARGETS = ("x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc")
NOTICE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")
OUTPUT_NAME = "THIRD_PARTY_NOTICES.txt"
RUST_OUTPUT_NAME = "RUST-STANDARD-LIBRARY-NOTICES.html"
MANIFEST_NAME = "docs/dependency-notices.json"


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def run(*arguments: str) -> str:
    result = subprocess.run(
        arguments,
        cwd=ROOT,
        check=True,
        stdout=subprocess.PIPE,
        encoding="utf-8",
        errors="strict",
        timeout=180,
    )
    return result.stdout


def atomic_write(path: Path, data: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="wb", prefix=f".{path.name}.", dir=path.parent, delete=False
        ) as handle:
            temporary = Path(handle.name)
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temporary, path)
        temporary = None
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def license_files(package: dict) -> list[Path]:
    package_root = Path(package["manifest_path"]).resolve().parent
    found = {
        entry
        for entry in package_root.iterdir()
        if entry.is_file() and entry.name.upper().startswith(NOTICE_PREFIXES)
    }
    declared = package.get("license_file")
    if declared:
        path = (package_root / declared).resolve()
        if not path.is_relative_to(package_root) or not path.is_file():
            raise RuntimeError(
                f"Invalid declared license file: {package['name']} {package['version']}"
            )
        found.add(path)
    if not found:
        raise RuntimeError(
            f"No upstream license/notice file: {package['name']} {package['version']}"
        )
    for path in found:
        if not path.resolve().is_relative_to(package_root):
            raise RuntimeError(f"License file escapes crate directory: {path.name}")
    return sorted(found, key=lambda path: path.relative_to(package_root).as_posix())


def main() -> None:
    configuration = tomllib.loads((ROOT / "rust-toolchain.toml").read_text("utf-8"))
    toolchain = configuration["toolchain"]["channel"]
    if not isinstance(toolchain, str) or re.fullmatch(r"\d+\.\d+\.\d+", toolchain) is None:
        raise RuntimeError("A pinned stable Rust release is required.")
    rust_version = run("rustup", "run", toolchain, "rustc", "--version", "--verbose")
    release_lines = [
        line.removeprefix("release: ")
        for line in rust_version.splitlines()
        if line.startswith("release: ")
    ]
    if release_lines != [toolchain]:
        raise RuntimeError("The active compiler does not match the pinned Rust release.")

    lock_bytes = (ROOT / "Cargo.lock").read_bytes()
    selected: dict[str, dict] = {}
    for target in TARGETS:
        metadata = json.loads(
            run(
                "cargo",
                f"+{toolchain}",
                "metadata",
                "--format-version",
                "1",
                "--locked",
                "--offline",
                "--filter-platform",
                target,
            )
        )
        resolve = metadata.get("resolve")
        if not isinstance(resolve, dict) or not resolve.get("nodes"):
            raise RuntimeError(f"Cargo returned no resolved graph for {target}.")
        included = {node["id"] for node in resolve["nodes"]}
        workspace = set(metadata["workspace_members"])
        packages = {package["id"]: package for package in metadata["packages"]}
        for identifier in sorted(included - workspace):
            package = packages[identifier]
            if not (package.get("source") or "").startswith("registry+"):
                raise RuntimeError(
                    f"Unsupported dependency source: {package['name']} {package['version']}"
                )
            existing = selected.get(identifier)
            if existing is not None and existing != package:
                raise RuntimeError(f"Inconsistent target metadata for {identifier}.")
            selected[identifier] = package
    if not selected:
        raise RuntimeError("Cargo returned no registry dependencies.")
    if (ROOT / "Cargo.lock").read_bytes() != lock_bytes:
        raise RuntimeError("Cargo.lock changed while generating notices.")

    # Group identical bytes once, while retaining every crate/file attribution.
    groups: dict[str, dict] = {}
    package_manifest = []
    for package in sorted(
        selected.values(),
        key=lambda item: (item["name"], item["version"], item["source"]),
    ):
        package_root = Path(package["manifest_path"]).resolve().parent
        records = []
        for path in license_files(package):
            content = path.read_bytes()
            if not content:
                raise RuntimeError(f"Empty upstream notice: {package['name']} / {path.name}")
            digest = sha256(content)
            name = path.relative_to(package_root).as_posix()
            records.append({"name": name, "sha256": digest})
            group = groups.setdefault(digest, {"content": content, "owners": []})
            if group["content"] != content:
                raise RuntimeError("SHA-256 collision in upstream notice files.")
            group["owners"].append(f"{package['name']} {package['version']} / {name}")
        package_manifest.append(
            {
                "name": package["name"],
                "version": package["version"],
                "license_expression": package.get("license"),
                "files": records,
            }
        )

    notice = bytearray(
        b"RustTok - third-party dependency notices\n"
        b"Generated from the locked Windows x64 and ARM64 Cargo dependency graphs.\n"
        b"All matching upstream license and notice files are included verbatim.\n"
        b"Identical file bytes are grouped with every originating crate and filename.\n"
        b"Rust standard-library notices are supplied in the separate HTML file.\n\n"
        b"Dependencies:\n"
    )
    for package in package_manifest:
        expression = package["license_expression"] or "(see upstream license file)"
        notice.extend(
            f"- {package['name']} {package['version']}: {expression}\n".encode("utf-8")
        )
    for digest, group in sorted(groups.items()):
        header = (
            "\n" + "=" * 78 + "\n"
            + f"Upstream file SHA-256: {digest}\n"
            + "Applies to:\n"
            + "".join(f"  {owner}\n" for owner in group["owners"])
            + "-" * 78 + "\n"
        )
        notice.extend(header.encode("utf-8"))
        notice.extend(group["content"])
        notice.extend(b"\n")

    sysroot = Path(
        run("rustup", "run", toolchain, "rustc", "--print", "sysroot").strip()
    )
    rust_copyright = sysroot / "share/doc/rust/COPYRIGHT-library.html"
    if not rust_copyright.is_file():
        raise RuntimeError(
            "Missing pinned Rust library notices; install rust-docs for this toolchain."
        )
    rust_notice = rust_copyright.read_bytes()
    if not rust_notice:
        raise RuntimeError("The pinned Rust library notice file is empty.")

    outputs = {OUTPUT_NAME: bytes(notice), RUST_OUTPUT_NAME: rust_notice}
    manifest = {
        "schema_version": 1,
        "cargo_lock_sha256": sha256(lock_bytes),
        "rust_release": toolchain,
        "packages": package_manifest,
        "output_sha256": {
            name: sha256(content) for name, content in outputs.items()
        },
    }
    # Finish every read/validation before replacing generated files.
    for name, content in outputs.items():
        atomic_write(ROOT / name, content)
    atomic_write(
        ROOT / MANIFEST_NAME,
        (json.dumps(manifest, ensure_ascii=False, indent=2) + "\n").encode("utf-8"),
    )
    print(f"Generated notices for {len(package_manifest)} registry dependencies.")
    for name, content in outputs.items():
        print(f"{name}: {len(content)} bytes; SHA-256 {sha256(content)}")


if __name__ == "__main__":
    main()
