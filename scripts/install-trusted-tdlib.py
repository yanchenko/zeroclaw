#!/usr/bin/env python3
"""Root-admin installation of an independently verified Linux TDLib artifact."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import stat
import subprocess
import tempfile

LIBRARY = Path("/usr/local/lib/zeroclaw/tdlib/libtdjson.so")
PIN = Path("/etc/zeroclaw/tdlib-native-trust.json")
CACHE = Path("/etc/ld.so.cache")
ENV = {"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "LC_ALL": "C"}
OVERRIDES = {"LD_PRELOAD", "LD_LIBRARY_PATH", "LD_AUDIT", "LD_ORIGIN_PATH"}


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def file_sha(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def protected(path, *, directory=False):
    require(path.is_absolute() and path.resolve(strict=True) == path,
            f"Path is not canonical: {path}")
    for index, part in enumerate((path, *path.parents)):
        info = part.lstat()
        require(info.st_uid == 0 and not info.st_mode & 0o022
                and not stat.S_ISLNK(info.st_mode),
                f"Path is not root-protected: {part}")
        expected_dir = directory or index > 0
        require(stat.S_ISDIR(info.st_mode) if expected_dir else stat.S_ISREG(info.st_mode),
                f"Unexpected file type: {part}")


def protected_directory(path):
    if not path.exists():
        protected_directory(path.parent)
        path.mkdir(mode=0o755)
    protected(path, directory=True)


def tool(path, *args):
    executable = Path(path).resolve(strict=True)
    protected(executable)
    return subprocess.check_output([str(executable), *args], env=ENV, text=True)


def elf_identity(path):
    header = tool("/usr/bin/readelf", "-h", str(path))
    return tuple(re.search(rf"^\s*{field}:\s*(.+)$", header, re.M).group(1).strip()
                 for field in ("Class", "Data", "Machine"))


def needed(path):
    dynamic = tool("/usr/bin/readelf", "-dW", str(path))
    require(not re.search(r"\((?:RPATH|RUNPATH|AUDIT|DEPAUDIT|FILTER|AUXILIARY)\)", dynamic),
            f"Unsupported non-system loader directives: {path}")
    names = re.findall(r"\(NEEDED\)\s+Shared library: \[([^]]+)\]", dynamic)
    require(all(re.fullmatch(r"[A-Za-z0-9_.+-]+", name) for name in names),
            f"Unexpected dependency name: {path}")
    return names


def system_dependencies(artifact):
    identity = elf_identity(artifact)
    cache = tool("/sbin/ldconfig", "-p")
    paths = {}
    for line in cache.splitlines():
        match = re.fullmatch(r"\s*(\S+)\s+\([^)]*\)\s+=>\s+(\S+)", line)
        if match:
            paths.setdefault(match.group(1), []).append(Path(match.group(2)))
    resolved = {}
    queue = needed(artifact)
    require(queue, "TDLib artifact has no dynamic dependencies")
    while queue:
        name = queue.pop()
        if name in resolved:
            continue
        matches = set()
        for raw in paths.get(name, []):
            path = raw.resolve(strict=True)
            require(any(path.is_relative_to(root) for root in ("/usr/lib", "/lib", "/lib64")),
                    f"Dependency is outside system library directories: {path}")
            protected(path)
            if elf_identity(path) == identity:
                matches.add(path)
        require(len(matches) == 1, f"Cannot uniquely resolve system dependency {name}")
        path = matches.pop()
        require(any(path.is_relative_to(root) for root in ("/usr/lib", "/lib", "/lib64")),
                f"Dependency is outside the system library directories: {path}")
        protected(path)
        resolved[name] = path
        queue.extend(needed(path))
        require(len(resolved) <= 128, "Dependency closure exceeds supported bound")
    return [{"path": str(path), "sha256": file_sha(path)}
            for path in sorted(set(resolved.values()))]


def service_property(unit, property_name):
    return tool("/usr/bin/systemctl", "show", f"--property={property_name}", "--value", "--", unit).strip()


def verify_service(unit, executable):
    require(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.@-]*\.service", unit), "Invalid service unit")
    require(service_property(unit, "LoadState") == "loaded", "Service is not loaded")
    require(service_property(unit, "User") not in ("", "root", "0"), "Service must run as non-root")
    require(service_property(unit, "NoNewPrivileges") == "yes", "Service needs NoNewPrivileges=yes")
    require(not service_property(unit, "CapabilityBoundingSet")
            and not service_property(unit, "AmbientCapabilities"), "Service must have no capabilities")
    require(OVERRIDES <= set(shlex.split(service_property(unit, "UnsetEnvironment"))),
            "Service must unset all native loader overrides before process launch")
    protected(executable)
    needed(executable)
    start_path = re.search(r"\bpath=([^ ;]+)", service_property(unit, "ExecStart"))
    require(start_path and Path(start_path.group(1)) == executable,
            "Service ExecStart does not match the reviewed root-protected executable")


def write_atomic(path, data, mode):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as output:
        staged = Path(output.name)
        try:
            output.write(data)
            output.flush()
            os.fchmod(output.fileno(), mode)
            os.fsync(output.fileno())
            os.replace(staged, path)
            directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
        finally:
            staged.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifact-dir", type=Path, required=True)
    parser.add_argument("--expected-manifest-sha256", required=True,
                        help="independently verified manifest hash, not a hash from this directory")
    parser.add_argument("--expected-binary-sha256", required=True,
                        help="independently verified artifact hash; do not copy an unverified manifest")
    parser.add_argument("--expected-tdlib-version", required=True,
                        help="TDLib version pinned by the deployed Rust wrapper")
    parser.add_argument("--expected-tdlib-commit", required=True,
                        help="TDLib commit pinned by the deployed Rust wrapper")
    parser.add_argument("--service-unit", required=True)
    parser.add_argument("--service-executable", type=Path, required=True)
    args = parser.parse_args()
    require(os.geteuid() == 0, "Run as the local OS administrator")
    require(not any(os.environ.get(key) for key in OVERRIDES), "Run with a clean loader environment")
    for value in (args.expected_manifest_sha256, args.expected_binary_sha256):
        require(re.fullmatch(r"[0-9a-f]{64}", value), "Expected SHA-256 must be independently verified lowercase hex")

    manifest_path = args.artifact_dir / "manifest.json"
    binary_path = args.artifact_dir / "libtdjson.so"
    require(manifest_path.stat().st_size <= 65536 and binary_path.stat().st_size <= 512 * 1024 * 1024,
            "Artifact exceeds supported size")
    manifest_bytes = manifest_path.read_bytes()
    binary_bytes = binary_path.read_bytes()
    require(sha(manifest_bytes) == args.expected_manifest_sha256
            and sha(binary_bytes) == args.expected_binary_sha256, "Independent artifact digest mismatch")
    manifest = json.loads(manifest_bytes)
    require(manifest["binary_sha256"] == args.expected_binary_sha256
            and manifest["binary_size"] == len(binary_bytes), "Release manifest binary mismatch")
    require(re.fullmatch(r"[0-9a-f]{40}", args.expected_tdlib_commit)
            and manifest["tdlib_pin"]["version"] == args.expected_tdlib_version
            and manifest["tdlib_pin"]["commit"] == args.expected_tdlib_commit,
            "TDLib version/commit does not match the deployed wrapper pin")
    verify_service(args.service_unit, args.service_executable)
    preload = Path("/etc/ld.so.preload")
    if preload.exists():
        protected(preload)
        require(not preload.read_text().strip(), "System-wide native preloads are unsupported")
    protected(CACHE)
    cache_hash = file_sha(CACHE)
    protected_directory(LIBRARY.parent)
    protected_directory(PIN.parent)
    # Readelf examines the exact independently verified staged bytes and never
    # runs the library or ldd. No artifact-provided path is installed.
    with tempfile.NamedTemporaryFile(dir=LIBRARY.parent) as staged:
        staged.write(binary_bytes)
        staged.flush()
        dependencies = system_dependencies(Path(staged.name))
    require(file_sha(CACHE) == cache_hash, "System loader cache changed during verification")

    pin = {
        "schema_version": 1,
        "library": str(LIBRARY),
        "sha256": args.expected_binary_sha256,
        "tdlib_version": manifest["tdlib_pin"]["version"],
        "tdlib_commit": manifest["tdlib_pin"]["commit"],
        "dependency_policy": "linux-root-protected-system-no-rpath-v1",
        "loader_cache_sha256": cache_hash,
        "dependencies": dependencies,
    }
    # Do not overwrite a library while a service may execute it. Leave the
    # service stopped for explicit account path configuration and restart.
    tool("/usr/bin/systemctl", "stop", "--", args.service_unit)
    require(service_property(args.service_unit, "ActiveState") != "active", "Service has not stopped")
    write_atomic(LIBRARY, binary_bytes, 0o644)
    write_atomic(PIN, (json.dumps(pin, indent=2) + "\n").encode(), 0o644)
    protected(LIBRARY)
    protected(PIN)
    print("Installed trusted TDLib library and pin; service remains stopped.")


if __name__ == "__main__":
    main()
