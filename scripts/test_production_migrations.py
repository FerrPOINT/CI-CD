"""Freeze the SQL bytes already applied in PDLC production."""
import hashlib
import json
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]


class ProductionMigrationTests(unittest.TestCase):
    def test_published_prefix_keeps_exact_versions_and_raw_checksums(self):
        expected = json.loads(
            (ROOT / "backend/tests/fixtures/production-migrations.json").read_text()
        )
        observed = {}
        for path in (ROOT / "backend/migrations").glob("*.sql"):
            version = str(int(path.name.split("_", 1)[0]))
            self.assertNotIn(version, observed)
            observed[version] = hashlib.sha384(path.read_bytes()).hexdigest()
        self.assertEqual(
            {version: digest for version, digest in observed.items() if int(version) <= 118},
            expected,
        )
        self.assertTrue(all(int(version) > 118 for version in observed.keys() - expected.keys()))


if __name__ == "__main__":
    unittest.main()
