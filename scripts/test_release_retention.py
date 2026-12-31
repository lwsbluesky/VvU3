"""Synthetic manifests and tiny in-memory ZIP members only; no builds or real dist access."""

import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import package_release as publisher
from release_retention import FLAG, MANIFEST, SENTINEL, SUMS, checked, releases, retain, sha, verify


def put(path, data=b'keep'):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return path


def old(path):
    os.utime(path, (1000, 1000))
    return path


class RotationTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix='vvu3-test-')
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name) / 'project'
        self.dist = self.root / 'dist'
        self.ui = self.dist / 'UI-20261230'
        capture = contextlib.redirect_stdout(io.StringIO())
        capture.__enter__()
        self.addCleanup(capture.__exit__, None, None, None)

    def fixture(self, folder, hour, ui=False, version=publisher.VERSION):
        stem = 'VvU3-V' + version + ('-UI' if ui else '')
        portable = folder / ('VvU3-Portable' if ui else stem + '-Portable')
        marker = str(hour).encode()
        setup = put(folder / (stem + '-Setup.exe'), b'MZ' + marker)
        archive = folder / (stem + '-Portable.zip')
        with zipfile.ZipFile(archive, 'w') as z:
            for name in ('VvU3.exe', 'vvu3-ai-engine.exe', 'libmpv-2.dll', 'portable.flag', 'README.md'):
                payload = FLAG.encode() + b'\r\n' if name == 'portable.flag' else marker
                z.writestr(name, payload)
                put(portable / name, payload)
        items = [dict(file=p.name, bytes=p.stat().st_size, sha256=sha(p)) for p in (setup, archive)]
        put(folder / SUMS, ''.join(f"{i['sha256']}  {i['file']}\r\n" for i in items).encode())
        stamp = f'2026-12-30T{hour:02}:00:00.1234567+08:00'
        put(folder / MANIFEST, json.dumps(dict(built_at=stamp, artifacts=items)).encode('utf-8-sig'))
        return verify(self.root, folder)

    def test_same_version_and_path_rotate_by_verified_build_time(self):
        first = self.fixture(self.dist, 1)
        second = self.fixture(self.ui, 2, ui=True)
        old(self.ui / MANIFEST)  # Neither directory nor manifest mtime is build order.
        keep = [put(p.portable / 'data/settings.json') for p in (first, second)]
        keep += [put(second.portable / 'licenses/personal.txt'), put(self.ui / '更新说明.txt')]
        preview = put(second.portable / 'VvU3-Preview-2cf24dba5fb0a30e.exe', b'hello')
        keep.append(put(second.portable / 'VvU3-Preview-aaaaaaaaaaaaaaaa.exe'))
        third = publisher.install(self.root, self.fixture(self.root / 'third', 3), self.dist)
        retain(self.root, third)
        self.assertEqual(releases(self.root), [third, second])
        self.assertTrue(preview.exists())
        fourth = publisher.install(self.root, self.fixture(self.root / 'fourth', 4), self.dist)
        retain(self.root, fourth)
        newest, previous = releases(self.root)
        self.assertEqual(newest, fourth)
        self.assertEqual(previous.built_at, third.built_at)
        self.assertEqual(previous.folder.parent, self.dist / 'history')
        self.assertEqual(previous.files[0].read_bytes(), b'MZ3')
        self.assertTrue(all(not path.exists() for path in second.files))
        self.assertFalse((second.portable / 'VvU3.exe').exists())
        self.assertFalse(preview.exists())
        self.assertTrue(all(path.read_bytes() == b'keep' for path in keep))

    def test_ui_rebuild_archives_pair_but_never_moves_portable_data(self):
        before = self.fixture(self.ui, 1, ui=True)
        data = put(before.portable / 'data/account.txt')
        ui = publisher.install(self.root, self.fixture(self.root / 'stage', 2, ui=True), self.ui)
        retain(self.root, ui)
        newest, previous = releases(self.root)
        self.assertEqual(newest, ui)
        self.assertEqual(previous.members, before.members)
        self.assertTrue(data.is_file())
        self.assertFalse((previous.portable / 'data').exists())
        with zipfile.ZipFile(newest.files[1]) as z:
            self.assertNotIn('data/account.txt', z.namelist())

    def test_corrupt_history_does_not_displace_usable_rollback(self):
        before = self.fixture(self.ui, 1, ui=True, version='9.9.9')
        corrupt = self.fixture(self.dist / 'UI-20261231', 2, ui=True)
        put(corrupt.files[0], b'MZx')
        newest = self.fixture(self.dist, 3)
        with contextlib.redirect_stderr(io.StringIO()):
            retain(self.root, newest)
            self.assertEqual(releases(self.root), [newest, before])
        self.assertTrue(all(p.is_file() for p in corrupt.files))

    def test_final_verification_failure_restores_previous_and_skips_cleanup(self):
        previous = self.fixture(self.dist, 1)
        debug = old(put(self.root / 'target/debug/vvu3.pdb'))

        def bad_stage(root, build, skip_tests):
            staged = self.fixture(build.folder, 2)
            put(staged.files[1], b'corrupt')
            return staged

        with patch.object(publisher, 'stage', bad_stage), patch.object(publisher, 'retain') as cleanup:
            with self.assertRaises(ValueError):
                publisher.publish(self.root)
            cleanup.assert_not_called()
        self.assertEqual(releases(self.root), [previous])
        self.assertEqual((previous.portable / 'VvU3.exe').read_bytes(), b'1')
        self.assertTrue(debug.exists())
        self.assertFalse((self.dist / '.publish.lock').exists())

    def test_missing_inputs_fail_before_publishing_or_pruning(self):
        previous = self.fixture(self.dist, 1)
        with patch.object(publisher, 'retain') as cleanup:
            with self.assertRaisesRegex(ValueError, 'Missing or empty release input'):
                publisher.publish(self.root)
            cleanup.assert_not_called()
        self.assertEqual(releases(self.root), [previous])
        self.assertFalse(any(p.name.startswith('.incoming-') for p in self.dist.iterdir()))

    def test_ui_publisher_runs_cleanup_only_after_installation(self):
        self.fixture(self.dist / 'UI-20261229', 0, ui=True)
        previous = self.fixture(self.dist, 1)
        generated = old(put(self.root / 'target/debug/vvu3.pdb'))

        def synthetic_stage(root, build, skip_tests):
            self.assertTrue(generated.exists())
            return self.fixture(build.folder, 2, ui=True)

        with patch.object(publisher, 'stage', synthetic_stage):
            ui = publisher.publish(self.root, ui=True, skip_tests=True, note='test')
        self.assertEqual(ui.folder, self.ui)
        self.assertEqual(releases(self.root), [ui, previous])
        self.assertFalse(generated.exists())
        self.assertTrue((self.ui / '更新说明.txt').exists())

    def test_full_publish_checks_inputs_and_refuses_stale_installer(self):
        for name in publisher.MEMBERS:
            put(self.root / 'runtime' / name)
        for name in ('README.md', 'THIRD_PARTY_NOTICES.md', 'runtime/dependency.json',
                     'target/release/vvu3.exe', 'target/release/vvu3-ai-engine.exe'):
            put(self.root / name)
        installer = old(put(self.root / f'target/release/bundle/nsis/VvU3_{publisher.VERSION}_x64-setup.exe', b'MZtest'))
        before = self.fixture(self.dist, 1)
        with self.assertRaisesRegex(ValueError, 'Stale NSIS'):
            publisher.publish(self.root)
        self.assertEqual(releases(self.root), [before])
        installer.touch()
        published = publisher.publish(self.root)
        self.assertEqual(set(published.members), publisher.MEMBERS)
        self.assertEqual(len(releases(self.root)), 2)

    def test_customised_file_blocks_replacement_without_losing_prior_package(self):
        previous = self.fixture(self.dist, 1)
        custom = put(previous.portable / 'README.md')
        with self.assertRaises(FileExistsError):
            publisher.install(self.root, self.fixture(self.root / 'stage', 2), self.dist)
        self.assertEqual(custom.read_bytes(), b'keep')
        self.assertEqual(releases(self.root), [previous])

    def test_only_known_stale_outputs_and_exact_smoke_residue_are_removed(self):
        expired = self.fixture(self.dist / 'UI-20261229', 0, ui=True)
        self.fixture(self.dist, 1)
        published = self.fixture(self.ui, 2, ui=True)
        tools = self.root / '.tools'
        stage = tools / ('package-' + 'a' * 32)
        residue = tools / ('安装测试 ' + 'b' * 32)
        debug = self.root / 'target/debug'
        session = debug / 'incremental' / ('vvu3-' + 'a' * 13) / ('s-1234567890-1234567-' + 'a' * 25)
        remove = [put(stage / 'portable.flag', FLAG.encode() + b'\r\n'), put(stage / 'VvU3.exe'),
                  put(residue / 'user-test-sentinel.txt', SENTINEL.encode() + b'\r\n'),
                  old(put(debug / 'vvu3.exe')), old(put(debug / 'deps/vvu3-0123456789abcdef.pdb')),
                  old(put(session / 'dep-graph.bin'))]
        keep = [put(stage / 'personal.txt'), put(stage / 'data/library.json'),
                put(tools / ('安装测试 ' + 'c' * 32) / 'user-test-sentinel.txt'),
                put(tools / 'before-ui-restore-x/VvU3.exe'), put(tools / 'cargo/registry/cache'),
                put(tools / 'package-user/VvU3.exe'), old(put(debug / 'data/vvu3.pdb')),
                old(put(debug / 'deps/serde-0123456789abcdef.rlib')), old(put(session / 'mine.o')),
                put(self.root / 'docs/notes.md'), put(debug / 'vvu3.pdb')]
        old(session)
        os.utime(keep[-1], (1900000000, 1900000000))
        previous_debug = put(debug / 'deps/vvu3-aaaabbbbccccdddd.exe')
        timestamp = expired.built_at.timestamp() + 10
        os.utime(previous_debug, (timestamp, timestamp))
        app = self.root / 'reports/fixtures/final-release-ui'
        old(put(app / 'portable.flag', FLAG.encode()))
        remove += [old(put(app / 'VvU3.exe')), old(put(app / 'libmpv-2.dll')),
                   old(put(self.root / 'target/release/examples/playback-smoke.exe'))]
        keep += [previous_debug, old(put(app / 'data/VvU3.exe')), old(put(app / 'my.dll')),
                 old(put(self.root / 'target/release/vvu3.exe'))]
        retain(self.root)
        self.assertTrue(all(path.is_file() for path in remove + keep))
        retain(self.root, published)
        self.assertTrue(all(not p.exists() for p in remove))
        self.assertTrue(all(path.read_bytes() == b'keep' for path in keep))
        self.assertFalse(residue.exists())

    def test_rejects_manifest_paths_and_parent_traversal(self):
        release = self.fixture(self.dist, 1)
        manifest = release.files[-1]
        meta = json.loads(manifest.read_text(encoding='utf-8-sig'))
        for name in ('../outside.exe', 'C:/outside.exe', f'VvU3-V{publisher.VERSION}-Setup.exe:stream'):
            meta['artifacts'][0]['file'] = name
            put(manifest, json.dumps(meta).encode())
            with self.assertRaises(ValueError):
                verify(self.root, self.dist)
        with self.assertRaises(ValueError):
            checked(self.root, self.root / '../outside.exe')

    def test_debug_junction_or_symlink_is_not_followed(self):
        self.fixture(self.dist / 'UI-20261229', 0, ui=True)
        self.fixture(self.dist, 1)
        published = self.fixture(self.ui, 2, ui=True)
        link = self.root / 'target/debug'
        link.parent.mkdir()
        outside = old(put(self.root.parent / 'outside/vvu3.exe'))
        if os.name == 'nt':
            subprocess.run(['cmd', '/c', 'mklink', '/J', str(link), str(outside.parent)],
                           check=True, stdout=subprocess.DEVNULL)
        else:
            link.symlink_to(outside.parent, target_is_directory=True)
        with self.assertRaises(OSError):
            retain(self.root, published)
        self.assertEqual(outside.read_bytes(), b'keep')


if __name__ == '__main__':
    unittest.main()
