"""Use preserved trials to exercise capture and replay without launching a compiler."""

import gzip
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location("runner", Path(__file__).with_name("run-direct-workers.py"))
runner = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(runner)
REV = "920333f506b0bd852b5a0f17b2046d2a3d1b71db"


class DirectTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.work = self.root / "w"
        self.work.mkdir()
        self.out = self.root / "out"
        self.env = {k: str(self.root) for k in ("LUSTR_KIT", "PRISTINE", "SDK")}
        self.env["WORK"] = str(self.root / "must-not-exist")
        (self.root / "lib").mkdir()
        (self.root / "lib/lustr-build.json").write_text(json.dumps({"source_commit": REV}))

    def replayed(self, args, *, cwd, env, check, stdout):
        phase, count = args[-2:]
        self.assertTrue(check)
        self.assertEqual(Path(args[-3]), runner.DRIVER)
        self.assertTrue(cwd.parent.samefile(self.work))
        for key in ("WORK", "TMPDIR", "TMP", "TEMP"):
            self.assertEqual(Path(env[key]), cwd)
        d = cwd / ("subset-" + phase)
        d.mkdir()
        # Sparse sentinel must never enter the exported result.
        with (d / "compiler-cache").open("xb") as f:
            f.truncate(512 << 20)
        prefix = f"direct-{phase}-{REV[:8]}"
        report = (runner.EVIDENCE / (prefix + ".json")).read_bytes()
        self.assertEqual(int(count), json.loads(report)["pairs"])
        (d / "summary.json").write_bytes(report)
        stdout.write(gzip.decompress((runner.EVIDENCE / (prefix + ".jsonl.gz")).read_bytes()))

    def execute(self):
        runner.run(self.work, self.out, REV, self.env)

    def test_real_pair_replayed_before_publication(self):
        with patch.object(subprocess, "run", side_effect=self.replayed) as child:
            self.execute()
        self.assertEqual([x.args[0][-2:] for x in child.call_args_list],
                         [["cold", "60"], ["warm", "144"]])
        self.assertEqual(list(self.work.iterdir()), [])
        self.assertFalse(Path(self.env["WORK"]).exists())
        record = json.loads((self.out / "manifest.json").read_bytes())
        self.assertEqual(record["source_commit"], REV)
        self.assertIs(record["performance_qualified"], False)
        self.assertEqual(len(record["files"]), 4)
        self.assertEqual(set(record["files"]) | {"manifest.json"}, set(os.listdir(self.out)))
        for name, checksum in record["files"].items():
            self.assertEqual(hashlib.sha256((self.out / name).read_bytes()).hexdigest(), checksum)
        print("retained bytes", sum(f.stat().st_size for f in self.out.iterdir()))

    def test_no_retry_on_child_failure(self):
        def fail(*a, **kw):
            self.replayed(*a, **kw)
            raise subprocess.CalledProcessError(37, a[0])

        with patch.object(subprocess, "run", side_effect=fail) as child:
            with self.assertRaises(subprocess.CalledProcessError) as error:
                self.execute()
        self.assertEqual(error.exception.returncode, 37)
        self.assertEqual(child.call_count, 1)
        self.assertEqual(os.listdir(self.work), [])
        self.assertEqual(os.listdir(self.out), [])

    def test_corrupt_history_fails_replay(self):
        def corrupt(*a, **kw):
            self.replayed(*a, **kw)
            if a[0][-2] == "cold":
                kw["stdout"].write(b'{"extra": true}\n')

        with patch.object(subprocess, "run", side_effect=corrupt):
            with self.assertRaises(ValueError):
                self.execute()
        self.assertEqual(os.listdir(self.work), [])
        self.assertEqual(os.listdir(self.out), [])

    def test_existing_output_and_wrong_candidate_refused_before_start(self):
        with patch.object(subprocess, "run") as child:
            with self.assertRaises(ValueError):
                runner.run(self.work, self.out, REV[:8] + "a" * 32, self.env)
            with self.assertRaises(ValueError):
                runner.run(self.work, self.work / "nested", REV, self.env)
            self.out.symlink_to(self.work)
            with self.assertRaises(FileExistsError):
                self.execute()
            child.assert_not_called()

    def test_linked_or_oversized_input_is_not_exported(self):
        target = self.root / "target"
        target.write_bytes(b"oversize")
        with self.assertRaises(ValueError):
            runner.read_file(target, 3)
        link = self.root / "link"
        link.symlink_to(target)
        with self.assertRaises(OSError):
            runner.read_file(link, 100)
        os.link(target, self.root / "alias")
        with self.assertRaises(ValueError):
            runner.read_file(target, 100)

    def test_no_fallback_from_long_socket_path(self):
        long = self.work / ("n" * 92)
        long.mkdir()
        with patch.object(subprocess, "run") as child:
            with self.assertRaisesRegex(ValueError, "socket"):
                runner.run(long, self.out, REV, self.env)
            child.assert_not_called()
        self.assertEqual(os.listdir(long), [])


if __name__ == "__main__":
    unittest.main()
