"""Negative controls against in-memory mutations, without changing the checkout."""
import unittest
from unittest.mock import patch
import check_windows_repo as guard


class WindowsGuardTest(unittest.TestCase):
    def mutated(self, function, suffix, old, new, reason):
        original = guard.read

        def changed(path):
            data = original(path)
            if path.as_posix().endswith(suffix):
                self.assertIn(old, data)
                return data.replace(old, new)
            return data

        with patch.object(guard, 'read', changed), self.assertRaisesRegex(ValueError, reason):
            function(guard.ROOT)

    def test_reject_mobile_job(self):
        self.mutated(guard.check_boundary, 'desktop-ci.yml', 'jobs:',
                     'jobs:\n  android:\n    run: ./gradlew test', 'mobile prerequisite')

    def test_reject_missing_windows_starter(self):
        self.mutated(guard.check_boundary, '/Cargo.toml', 'apps/starter/windows',
                     'other', 'missing workspace member')

    def test_reject_unregistered_peer_command(self):
        self.mutated(guard.check_desktop, '/main.rs', 'peer_sync::peer_sync_command',
                     'omitted', 'missing IPC')

    def test_reject_unembedded_frontend(self):
        self.mutated(guard.check_desktop, 'tauri.conf.json', '../src/dist',
                     'http://localhost:5173', 'frontendDist')

    def test_reject_duplicate_tool(self):
        rows = guard.load(guard.ROOT / 'packages/tool-contracts/tools.v1.json')['tools']
        with self.assertRaisesRegex(ValueError, 'duplicate'):
            guard.check_tools(rows + rows[:1])

    def test_reject_conflicting_alias(self):
        with self.assertRaisesRegex(ValueError, 'conflicting'):
            guard.check_speech({'hi': 'hi-IN', 'HI': 'en-US'})
