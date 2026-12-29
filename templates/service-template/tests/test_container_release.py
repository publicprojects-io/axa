"""Exercise container policy failures without a registry or a live release."""

from contextlib import redirect_stderr, redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[1]
DIGEST = "sha256:" + "a" * 64


class Release(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.bin = self.root / "bin"
        shutil.copytree(ROOT / "bin", self.bin)
        (self.bin / "python3").symlink_to(sys.executable)
        (self.root / "src").mkdir()
        (self.root / "deploy/base").mkdir(parents=True)
        (self.root / ".containerignore").touch()
        (self.root / "Containerfile").write_text('ENTRYPOINT ["/usr/bin/service-template"]\n')
        (self.root / "Cargo.toml").write_text('[package]\nname = "orders"\nversion = "1.0.0"\n')
        (self.root / "Cargo.lock").write_text('[[package]]\nname = "orders"\nversion = "1.0.0"\n')
        self.env = dict(PATH=f"{self.bin}:{os.defpath}")

    def stub(self, name, script):
        path = self.bin / name
        path.write_text("#!/bin/sh\nset -eu\n" + script)
        path.chmod(0o755)

    def test_each_script_is_parsed(self):
        self.stub("a-first", "exit 0")
        self.stub("b-second", "if then")
        result = subprocess.run([self.bin / "check-scripts"], capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"b-second", result.stderr)

    def test_digest_comparisons_must_complete(self):
        main = runpy.run_path(str(self.bin / "container-update-digests"))["main"]
        with mock.patch.object(sys, "argv", ["digests", "--check"]), \
             redirect_stderr(io.StringIO()), redirect_stdout(io.StringIO()):
            self.assertEqual(main(), 1)
            (self.root / "deploy/zot").mkdir()
            for path in ("Containerfile", "podman-compose.yml", "deploy/zot/podman-compose.yml"):
                (self.root / path).write_text("")
            self.assertEqual(main(), 1)
            (self.root / "Containerfile").write_text(f"FROM example.org/app:1@{DIGEST}\n")
            for digest in (None, "bad", "sha256:" + "b"*64, TimeoutError(), DIGEST):
                with self.subTest(digest=digest):
                    fetch = mock.Mock(side_effect=[digest])
                    with mock.patch.dict(main.__globals__, fetch_digest=fetch):
                        self.assertEqual(main(), 0 if digest == DIGEST else 1)
                    fetch.assert_called_once()

    def test_a_valid_pin_cannot_hide_a_missing_or_malformed_one(self):
        main = runpy.run_path(str(self.bin / "container-update-digests"))["main"]
        (self.root / "deploy/zot").mkdir()
        (self.root / "deploy/zot/podman-compose.yml").write_text("")
        compose = self.root / "podman-compose.yml"
        (self.root / "Containerfile").write_text(
            f"ARG BUILDER_IMAGE=example.org/app:1@{DIGEST}\n"
            "FROM ${BUILDER_IMAGE} AS builder\nFROM scratch\n"
        )
        with mock.patch.object(sys, "argv", ["digests", "--check"]), \
             mock.patch.dict(main.__globals__, fetch_digest=lambda *_: DIGEST), \
             redirect_stderr(io.StringIO()), redirect_stdout(io.StringIO()):
            for suffix in ("", "@sha256:abc", f"@{DIGEST}0"):
                with self.subTest(suffix=suffix):
                    compose.write_text(f"    image: example.org/db:2{suffix}\n")
                    self.assertEqual(main(), 1)
            compose.write_text(f'    image: "example.org/db:2@{DIGEST}" # active\n'
                               '    # image: example.org/unused:2\n')
            self.assertEqual(main(), 0)
            (self.root / "Containerfile").write_text("FROM example.org/app:1\n")
            self.assertEqual(main(), 1)

    def test_runtime_checks_reject_false_positives(self):
        self.stub("podman", r"""
case "$*" in
  "image inspect "*) echo '65532:65532 ["/usr/bin/orders"]' ;;
  *--version) echo 'orders 1.0.0' ;;
  *CORS_ALLOWED_ORIGINS*)
    [ "$FAULT" != engine ] || exit 125
    echo 'CORS_ALLOWED_ORIGINS must list origins in production'
    exit 1 ;;
  *SERVICE_API_KEY=direct*) echo 'SERVICE_API_KEY and SERVICE_API_KEY_FILE are both set'; exit 1 ;;
  "port "*) echo 127.0.0.1:43210 ;;
  "logs "*) [ "$FAULT" != logs ] ;;
  *Config.User*) echo 65532:65532 ;;
  *ReadonlyRootfs*) echo true ;;
  *ExitCode*) echo 0 ;;
  "top "*) echo CAPEFF; echo none ;;
  "cp "*crt*) echo 'BEGIN CERTIFICATE' >"$3" ;;
  "cp "*London*) echo TZif >"$3" ;;
  "cp "*marker) cp "$2" marker ;;
  "cp "*recovered) [ "$FAULT" != volume ] || echo lost >marker; cp marker "$3" ;;
esac
""")
        self.stub("curl", r"""
case "$*" in
  */api/v1/status)
    printf 'x-request-id: id\nx-content-type-options: nosniff\nx-frame-options: DENY\nstrict-transport-security: true\n' >"$3"
    echo '{"version":"1.0.0"}' >"$5"
    if [ "$FAULT" = route ]; then echo 404; else echo 200; fi ;;
  */does-not-exist)
    echo 'Content-Type: application/problem+json' >"$3"
    echo '{"status":404,"title":"Not Found","type":"about:blank"}' >"$5"
    if [ "$FAULT" = body ]; then echo 'plain' >"$5"; fi
    echo 404 ;;
esac
""")
        for fault in ["", "engine", "route", "body", "logs", "volume"]:
            with self.subTest(fault=fault):
                result = subprocess.run(
                    [self.bin / "container-test"], cwd=self.root, env=dict(self.env, FAULT=fault),
                    capture_output=True, text=True, timeout=60,
                )
                self.assertEqual(result.returncode == 0, not fault, result.stderr)

    def build(self):
        return subprocess.run(
            [self.bin / "container-build", "--builder-image", "localhost/custom:1"],
            cwd=self.root, env=self.env, text=True, capture_output=True, timeout=30,
        )

    def test_renamed_build_provenance_and_release_rescan(self):
        data = b'{"schemaVersion":2}'
        digest = hashlib.sha256(data).hexdigest()
        index = json.dumps({"manifests": [{"digest": "sha256:" + digest}]}).encode()
        with tarfile.open(self.root / "source.tar", "w") as archive:
            for name, contents in [("index.json", index), ("blobs/sha256/" + digest, data)]:
                entry = tarfile.TarInfo(name)
                entry.size = len(contents)
                archive.addfile(entry, io.BytesIO(contents))
        self.stub("date", 'if [ -f built ]; then echo after; else echo before; fi')
        self.stub("podman", """
case "$1" in
    build) for last do :; done; grep -q /usr/bin/orders "$last/Containerfile"; touch built ;;
    image) test "$3" = localhost/custom:1; echo """ + DIGEST + """ ;;
    tag) test "${3%:*}" = localhost/orders ;;
    save) cp source.tar "$5" ;;
    *) exit 1 ;;
esac
""")
        self.stub("shasum", "exit 1")
        self.stub("sha256sum", """python3 - "$@" <<'PY'
import hashlib, pathlib, sys
for name in sys.argv[1:]:
    print(hashlib.sha256(pathlib.Path(name).read_bytes()).hexdigest(), name)
PY
""")
        built = self.build()
        self.assertEqual(built.returncode, 0, built.stderr)
        bundle = self.root / "target/containers"
        release = json.loads((bundle / "RELEASE-MANIFEST.json").read_text())
        self.assertEqual(release["name"], "orders")
        image = release["images"][0]
        self.assertTrue(image["archive"].startswith("orders-"))
        predicate = json.loads((bundle / image["provenance"]).read_text())["predicate"]
        self.assertEqual(predicate["runDetails"]["metadata"], {"startedOn": "before", "finishedOn": "after"})
        lock, builder = predicate["buildDefinition"]["resolvedDependencies"]
        self.assertEqual(builder["uri"], "oci:localhost/custom:1")
        self.assertEqual(builder["digest"]["sha256"], DIGEST[7:])
        self.assertEqual(lock["digest"]["sha256"], hashlib.sha256((self.root / "Cargo.lock").read_bytes()).hexdigest())
        self.stub("container-scan", 'echo "$1" > "$(dirname "$1")/scanned"')
        rescan = runpy.run_path(str(self.bin / "container-rescan"))["rescan"]
        (self.root / "Cargo.toml").write_text('[package]\nname = "orders"\nversion = "2.0.0"\n')
        rescan(bundle)
        self.assertEqual((bundle / "scanned").read_text().strip(), str(bundle / image["archive"]))
        (bundle / image["archive"]).write_bytes(b"changed")
        with self.assertRaises(SystemExit):
            rescan(bundle)
        self.stub("sha256sum", "exit 0")
        self.assertIn("invalid archive checksum", self.build().stderr)

if __name__ == "__main__":
    unittest.main()
