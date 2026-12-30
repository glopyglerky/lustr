"""Check materialization without installing an SDK."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("installer", Path(__file__).with_name("install-native-metadata-sdk.py"))
installer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(installer)


class CacheTests(unittest.TestCase):
    def test_missing_present_and_corrupt(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            data = b"pinned"
            source = root / "metadata"
            source.write_bytes(data)
            row = dict(path=source.name, size=len(data), sha256=installer.digest(data))
            cached = root / row["sha256"]
            self.assertEqual(installer.artifact_data(source, row, root), data)
            cached.write_bytes(data)
            source.unlink()
            self.assertEqual(installer.artifact_data(source, row, root), data)
            cached.write_bytes(b"mutate")
            with self.assertRaises(ValueError):
                installer.artifact_data(source, row, root)
            source.write_bytes(data)
            cached.unlink()
            cached.symlink_to(source)
            with self.assertRaises(ValueError):
                installer.artifact_data(source, row, root)


if __name__ == "__main__":
    unittest.main()
