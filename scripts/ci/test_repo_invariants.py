"""Mutation tests exercise the shared source scan without editing repository assets."""
import unittest
import tempfile
from pathlib import Path
from unittest.mock import patch
import check_repo_invariants as gate

class SourceScanTest(unittest.TestCase):
    def test_v3_schema_corpus_and_negative_cases(self):
        errors=[];gate.validate_v3_corpus(errors);self.assertEqual([],errors)

    def test_generated_metadata_skipped_but_native_app_sources_scanned(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);active=root/'android-app/UnoOneAgent'
            source=active/'localbrain/src/main/java/App.kt'
            generated=active/'localbrain/.cxx/Debug/targets.json'
            for path in (source,generated):
                path.parent.mkdir(parents=True,exist_ok=True)
                path.write_text('gemma3n')
            with patch.object(gate,'ROOT',root),patch.object(gate,'ACTIVE_ROOTS',(active,)):
                self.assertEqual([source],list(gate.iter_active_files()))
                errors=[];gate.scan_prohibited_text(errors)
                self.assertEqual(1,len(errors));self.assertIn('src/main/java/App.kt',errors[0])
                source.write_text('safe app source')
                errors=[];gate.scan_prohibited_text(errors);self.assertEqual([],errors)

if __name__ == '__main__': unittest.main()
