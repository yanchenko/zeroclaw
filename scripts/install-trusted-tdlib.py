#!/usr/bin/python3
"""Root-admin installation of an independently verified Linux TDLib artifact."""
import argparse
from collections import deque
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import stat
import struct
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


def protected_resolution(raw):
    require(raw.is_absolute(), f"Relative loader path: {raw}")
    queue = deque(raw.parts)
    path = Path("/")
    links = 0
    while queue:
        part = queue.popleft()
        if part == "/":
            path = Path("/")
            continue
        if part == "..":
            path = path.parent
            continue
        entry = path / part
        info = entry.lstat()
        require(info.st_uid == 0 and (stat.S_ISLNK(info.st_mode) or not info.st_mode & 0o022),
                f"Unprotected raw loader path: {entry}")
        if stat.S_ISLNK(info.st_mode):
            links += 1
            require(links <= 40, "Loader symlink loop")
            queue.extendleft(reversed(Path(os.readlink(entry)).parts))
        else:
            require(not queue or stat.S_ISDIR(info.st_mode), f"Invalid loader ancestor: {entry}")
            path = entry
    protected(path)
    require(raw.resolve(strict=True) == path, "Loader resolution changed")
    return path


def static_elf(path):
    with path.open("rb") as file:
        header = file.read(64)
        require(len(header) == 64 and header[:6] == bytes([127, 69, 76, 70, 2, 1]),
                "Unsupported bootstrap ELF")
        offset, = struct.unpack_from("<Q", header, 32)
        size, count = struct.unpack_from("<HH", header, 54)
        require(size == 56 and 0 < count <= 128, "Unsupported bootstrap program headers")
        file.seek(offset)
        for _ in range(count):
            ph = file.read(size)
            require(len(ph) == size and struct.unpack_from("<I", ph)[0] != 3,
                    "Bootstrap helper has PT_INTERP")


def tool(path, *args, bootstrap=False, timeout=5):
    executable = protected_resolution(Path(path))
    if bootstrap:
        static_elf(executable)
    # Trusted system tool only; the static bootstrap runs without a dynamic
    # timeout wrapper. A subprocess deadline also applies to pipe reads.
    result = subprocess.run([str(executable), *args], env=ENV,
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                            timeout=timeout, check=True)
    require(len(result.stdout) <= 2 * 1024 * 1024, "Static inspection output exceeds bound")
    return result.stdout.decode()

def read_regular(path, maximum):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
        info = os.fstat(source.fileno())
        require(stat.S_ISREG(info.st_mode) and info.st_size <= maximum,
                f"Not a bounded regular artifact: {path}")
        data = source.read(maximum + 1)
        require(len(data) <= maximum, f"Artifact exceeds bound: {path}")
        return data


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


def standard(path):
    return any(path.is_relative_to(root) for root in ("/usr/lib", "/usr/lib64", "/lib", "/lib64"))


def system_dependencies(artifact, executable, bundled):
    helper = "/usr/sbin/ldconfig.real" if Path("/usr/sbin/ldconfig.real").exists() else "/usr/sbin/ldconfig"
    cache = tool(helper, "-p", bootstrap=True)
    paths = {}
    for line in cache.splitlines():
        if " => " not in line:
            continue
        left, right = line.split(" => ", 1)
        fields = left.split()
        require(fields and right.strip(), "Malformed loader cache entry")
        raw = Path(right.strip())
        require(standard(raw) or raw.is_relative_to("/usr/local/lib/zeroclaw"),
                f"Untrusted cache entry: {raw}")
        candidate = protected_resolution(raw)
        require(standard(candidate) or candidate in bundled,
                f"Unpinned cache entry: {candidate}")
        paths.setdefault(fields[0], []).append(raw)
    identity = elf_identity(artifact)
    seen = set()
    queue = [artifact, executable, *bundled]
    while queue:
        path = queue.pop()
        if path in seen:
            continue
        seen.add(path)
        require(len(seen) <= 128 and elf_identity(path) == identity,
                f"Dependency architecture or bound mismatch: {path}")
        for name in needed(path):
            matches = set()
            for raw in paths.get(name, []):
                require(standard(raw) or raw.is_relative_to("/usr/local/lib/zeroclaw"),
                        f"Untrusted raw cache path: {raw}")
                candidate = protected_resolution(raw)
                require(standard(candidate) or candidate in bundled,
                        f"Unpinned bundled dependency: {candidate}")
                if elf_identity(candidate) == identity:
                    matches.add(candidate)
            require(matches, f"No protected compatible dependency: {name}")
            queue.extend(matches)
    return seen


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
    fragment = Path(service_property(unit, "FragmentPath"))
    protected_resolution(fragment)
    for dropin in shlex.split(service_property(unit, "DropInPaths")):
        protected_resolution(Path(dropin))
    require(service_property(unit, "KillMode") in ("control-group", "mixed"),
            "Service must stop its entire process group")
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
    parser.add_argument("--bundled-library", action="append", default=[],
                        help="Independently verified existing protected nonstandard DSO PATH=SHA256")
    args = parser.parse_args()
    require(os.geteuid() == 0, "Run as the local OS administrator")
    require(not any(os.environ.get(key) for key in OVERRIDES), "Run with a clean loader environment")
    for value in (args.expected_manifest_sha256, args.expected_binary_sha256):
        require(re.fullmatch(r"[0-9a-f]{64}", value), "Expected SHA-256 must be independently verified lowercase hex")

    manifest_path = args.artifact_dir / "manifest.json"
    binary_path = args.artifact_dir / "libtdjson.so"
    manifest_bytes = read_regular(manifest_path, 65536)
    binary_bytes = read_regular(binary_path, 512 * 1024 * 1024)
    require(sha(manifest_bytes) == args.expected_manifest_sha256
            and sha(binary_bytes) == args.expected_binary_sha256, "Independent artifact digest mismatch")
    manifest = json.loads(manifest_bytes)
    require(manifest["binary_sha256"] == args.expected_binary_sha256
            and manifest["binary_size"] == len(binary_bytes), "Release manifest binary mismatch")
    require(re.fullmatch(r"[0-9a-f]{40}", args.expected_tdlib_commit)
            and manifest["tdlib_pin"]["version"] == args.expected_tdlib_version
            and manifest["tdlib_pin"]["commit"] == args.expected_tdlib_commit,
            "TDLib version/commit does not match the deployed wrapper pin")
    preload = Path("/etc/ld.so.preload")
    if preload.exists():
        protected(preload)
        require(not preload.read_text().strip(), "System-wide native preloads are unsupported")
    protected(CACHE)
    bundled = {}
    for entry in args.bundled_library:
        path_text, digest = entry.rsplit("=", 1)
        path = Path(path_text)
        require(path.is_relative_to("/usr/local/lib/zeroclaw") and path not in bundled
                and re.fullmatch(r"[0-9a-f]{64}", digest), "Invalid bundled pin")
        protected(path)
        require(sha(read_regular(path, 512 * 1024 * 1024)) == digest, "Bundled digest mismatch")
        bundled[path] = digest
    protected_directory(LIBRARY.parent)
    protected_directory(PIN.parent)
    # Readelf examines the exact independently verified staged bytes and never
    # runs the library or ldd. No artifact-provided path is installed.
    protected(args.service_executable)
    with tempfile.NamedTemporaryFile(dir=LIBRARY.parent) as staged:
        staged.write(binary_bytes)
        staged.flush()
        system_dependencies(Path(staged.name), args.service_executable, bundled)
    verify_service(args.service_unit, args.service_executable)

    pin = {
        "schema_version": 1,
        "library": str(LIBRARY),
        "sha256": args.expected_binary_sha256,
        "tdlib_version": manifest["tdlib_pin"]["version"],
        "tdlib_commit": manifest["tdlib_pin"]["commit"],
        "service_executable": str(args.service_executable),
        "dependency_policy": "linux-root-protected-system-v1",
        "bundled_dependencies": [{"path": str(path), "sha256": digest}
                                 for path, digest in sorted(bundled.items())],
    }
    # Do not overwrite a library while a service may execute it. Leave the
    # service stopped for explicit account path configuration and restart.
    tool("/usr/bin/systemctl", "stop", "--", args.service_unit, timeout=120)
    require(service_property(args.service_unit, "ActiveState") == "inactive"
            and service_property(args.service_unit, "MainPID") == "0"
            and service_property(args.service_unit, "ControlPID") == "0",
            "Service has not fully stopped")
    write_atomic(LIBRARY, binary_bytes, 0o644)
    write_atomic(PIN, (json.dumps(pin, indent=2) + "\n").encode(), 0o644)
    protected(LIBRARY)
    protected(PIN)
    print("Installed trusted TDLib library and pin; service remains stopped.")


if __name__ == "__main__":
    main()
