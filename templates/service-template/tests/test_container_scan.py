"""Run container-scan with local CISA and Trivy fixtures, without network access."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest


CATALOG = {"dateReleased": "2026-12-21T12:00:00Z", "count": 1,
           "vulnerabilities": [{"cveID": "CVE-2026-12345"}]}
EXCEPTION = {"id": "CVE-2026-12345", "owner": "operations", "reason": "pending fix",
             "mitigation": "disabled feature", "expiry": "2999-01-01"}


class Scan(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.bin = self.root / "bin"
        shutil.copytree(Path(__file__).resolve().parents[1] / "bin", self.bin)
        (self.bin / "python3").symlink_to(sys.executable)
        with tarfile.open(self.root / "image.tar", "w"):
            pass
        self.exceptions = self.root / "container-vuln-exceptions.json"
        self.exceptions.write_text('{"exceptions":[]}')
        self.feed = self.root / "feed.json"
        self.feed.write_text(json.dumps(CATALOG))
        self.stub("curl", 'touch fetched; cat feed.json')
        self.stub("trivy", """
while [ "$1" != --output ]; do shift; done
cp report.json "$2"
""")
        self.report("CVE-2026-12345")

    def report(self, identifier):
        result = {"Type": "rustbinary", "Packages": [{"Name": "fixture"}],
                  "Vulnerabilities": [{"VulnerabilityID": identifier, "Severity": "MEDIUM"}]}
        (self.root / "report.json").write_text(json.dumps({"Results": [result]}))

    def stub(self, name, body):
        script = self.bin / name
        script.write_text("#!/bin/sh\nset -eu\n" + body)
        script.chmod(0o755)

    def scan(self, *args, **env):
        return subprocess.run(
            [self.bin / "container-scan", *args, "image.tar"], cwd=self.root,
            env=dict(PATH=f"{self.bin}:{os.defpath}", **env),
            capture_output=True, text=True, timeout=10,
        )

    def test_online_and_offline_block_listed_medium(self):
        result = self.scan()
        self.assertIn("KEV CVE-2026-12345 (MEDIUM)", result.stderr)
        self.assertNotEqual(result.returncode, 0)
        (self.root / "fetched").unlink()
        result = self.scan("--offline")
        self.assertIn("KEV CVE-2026-12345 (MEDIUM)", result.stderr)
        self.assertNotEqual(result.returncode, 0)
        self.report("CVE-2026-54321")
        self.assertEqual(self.scan("--offline").returncode, 0)
        self.assertFalse((self.root / "fetched").exists())

    def test_missing_or_invalid_catalog_fails_closed(self):
        self.assertNotEqual(self.scan("--offline").returncode, 0)
        self.feed.unlink()
        for data in (None, "", "{}", json.dumps(dict(CATALOG, count=0, vulnerabilities=[])),
                     json.dumps(dict(CATALOG, count=2)), json.dumps(dict(CATALOG, dateReleased="bad")),
                     json.dumps(dict(CATALOG, vulnerabilities=[{}]))):
            with self.subTest(data=data):
                if data is not None:
                    self.feed.write_text(data)
                result = self.scan("--offline", SCAN_KEV_FILE=str(self.feed))
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("KEV", result.stderr)
        self.assertFalse((self.root / "fetched").exists())

    def test_only_complete_current_exceptions_apply(self):
        for change in [{}, {"expiry": "2000-01-01"}, *({key: " "} for key in EXCEPTION)]:
            with self.subTest(change=change):
                self.exceptions.write_text(json.dumps({"exceptions": [{**EXCEPTION, **change}]}))
                result = self.scan("--offline", SCAN_KEV_FILE=str(self.feed))
                if change:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("exception", result.stderr)
                else:
                    self.assertEqual(result.returncode, 0, result.stderr)


if __name__ == "__main__":
    unittest.main()
