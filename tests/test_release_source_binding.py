"""A schema-only change must invalidate an offline application build."""
import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

ROOT=Path(__file__).resolve().parents[1]
SPEC=importlib.util.spec_from_file_location("offline_source_binding",ROOT/"scripts/offline_release.py")
MODULE=importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class ReleaseSourceBindingTests(unittest.TestCase):
    def test_sql_schema_and_migration_inputs_invalidate_build_records(self):
        with tempfile.TemporaryDirectory() as temporary:
            root=Path(temporary)
            for name in ["Cargo.toml","Cargo.lock","deploy/offline/parent-toolchain.json","deploy/offline/metadata-schema.json","scripts/offline_release.py","crates/jobs/src/lib.rs","crates/jobs/src/schema.sql"]:
                path=root/name
                path.parent.mkdir(parents=True,exist_ok=True)
                path.write_text("initial")
            with patch.object(MODULE,"ROOT",root),patch.object(MODULE,"BASELINE",root/"deploy/offline/parent-toolchain.json"):
                before=MODULE.source_revision()
                (root/"crates/jobs/src/schema.sql").write_text("new database contract")
                after=MODULE.source_revision()
                self.assertNotEqual(before,after)
                (root/"crates/jobs/src/migration.sql").write_text("new migration")
                self.assertNotEqual(after,MODULE.source_revision())
                before_policy = MODULE.source_revision()
                (root/"deploy/offline/metadata-schema.json").write_text("new pinned metadata schema")
                self.assertNotEqual(before_policy, MODULE.source_revision())

    def test_independently_reviewed_database_profile_changes_invalidate_build_records(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for name in ["Cargo.toml", "Cargo.lock", "deploy/offline/parent-toolchain.json", "deploy/offline/metadata-schema.json",
                         "scripts/offline_release.py", "crates/jobs/sql/profiles/postgresql-v10.json"]:
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("initial")
            with patch.object(MODULE, "ROOT", root), patch.object(MODULE, "BASELINE", root / "deploy/offline/parent-toolchain.json"):
                original = MODULE.source_revision()
                profile = root / "crates/jobs/sql/profiles/postgresql-v10.json"
                profile.write_text("changed independent structure profile")
                changed = MODULE.source_revision()
                self.assertNotEqual(original, changed)
                profile.unlink()
                self.assertNotEqual(changed, MODULE.source_revision())


if __name__=="__main__":
    unittest.main()
