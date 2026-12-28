"""Exercise the production publisher without credentials or network access."""
from datetime import datetime, timezone
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives import serialization

import release as r


class Publisher(unittest.TestCase):
    repo = 'owner/app-Modules'
    sha = 'a' * 40
    now = 1800000000

    def setUp(self):
        self.keys = {name: r.Ed25519PrivateKey.generate() for name in r.NAMES}
        self.pins = dict(repository=self.repo, keys={k: v.public_key().public_bytes(
            serialization.Encoding.Raw, serialization.PublicFormat.Raw).hex()
            for k, v in self.keys.items()}, modules=[
                dict(id='host.input', contract='map/1', targets=['any'])])
        self.releases = {}
        self.assets = {}
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)
        self.payload = self.directory / 'host.input--any.bin'
        self.payload.write_bytes(b'[123]')
        mock = patch.object(r, 'gh', self.upload)
        mock.start()
        self.addCleanup(mock.stop)

    def api(self, path, method='GET', **obj):
        if method == 'PATCH':
            return
        self.assertEqual((path, method), ('releases', 'POST'))
        self.assertEqual(obj['target_commitish'], 'main')
        tag = obj['tag_name']
        self.assets[tag] = {}
        self.releases[tag] = dict(id=tag, draft=False, **obj)
        return self.releases[tag]

    def pages(self, path):
        if path == 'releases':
            return self.releases.values()
        return self.assets[path.split('/')[1]].values()

    def read(self, asset):
        return asset['data']

    def upload(self, command, operation, tag, file, *args):
        self.assertEqual((command, operation), ('release', 'upload'))
        data = Path(file).read_bytes()
        name = Path(file).name
        self.assertEqual(name in self.assets[tag], '--clobber' in args)
        timestamp = datetime.fromtimestamp(self.now + 60, timezone.utc).isoformat()
        self.assets[tag][name] = dict(data=data, size=len(data), name=name,
                                      state='uploaded', created_at=timestamp)

    def run_job(self, action, offset=0, requested=''):
        channel = 'stable' if action == 'bootstrap' else action
        r.publish(self, self.pins, action, self.sha, self.keys[channel],
                  self.directory, self.now + offset, requested)
        data = self.assets['modules-' + channel]['latest.json']['data']
        return r.catalog(self.pins, channel, data)

    def test_manual_promotion_requires_the_exact_signed_preview(self):
        self.assertEqual(self.run_job('bootstrap')[1], {})
        original, modules = self.run_job('pre-release')
        self.payload.unlink()
        for bad in ['', '1']:
            with self.assertRaises(ValueError):
                self.run_job('stable', requested=bad)
        index, promoted = self.run_job('stable', requested=str(self.now))
        self.assertEqual(index['source'], original['source'])
        self.assertEqual(modules, promoted)
        self.assertEqual(self.assets['modules-stable'][r.digest(b'[123]')]['data'], b'[123]')
        self.assertEqual(self.run_job('bootstrap'), (index, promoted))

    def test_identical_rebuild_and_new_commit_do_not_publish(self):
        original = self.run_job('pre-release')
        with patch.object(self, 'upload', side_effect=AssertionError):
            self.assertEqual(self.run_job('pre-release', 5), original)
            self.sha = 'b' * 40
            self.assertEqual(self.run_job('pre-release', 100), original)
        self.assertEqual(len(self.assets['modules-pre-release']), 2)

    def test_only_changed_module_advances(self):
        self.pins['modules'].append(dict(id='host.ui', contract='web/1', targets=['any']))
        (self.directory / 'host.ui--any.bin').write_bytes(b'WEB01\nhello')
        before = self.run_job('pre-release')[1]
        self.run_job('stable', requested=str(self.now))
        self.payload.write_bytes(b'[456]')
        with self.assertRaises(ValueError):
            self.run_job('pre-release', 10)
        self.sha = 'b' * 40
        after = self.run_job('pre-release', 10)[1]
        self.assertEqual(before['host.ui--any'], after['host.ui--any'])
        self.assertNotEqual(before['host.input--any']['version'], after['host.input--any']['version'])
        self.assertEqual(self.run_job('stable', requested=str(self.now + 10))[1], after)
        self.assertEqual(len(self.assets['modules-pre-release']), 4)
        self.sha = 'c' * 40
        self.payload.write_bytes(b'[789]')
        self.run_job('pre-release', 20)
        self.sha = 'd' * 40
        self.payload.write_bytes(b'[456]')
        self.run_job('pre-release', 30)
        self.assertEqual(self.run_job('stable', requested=str(self.now + 30))[1], after)

    def test_missing_artifact(self):
        self.payload.unlink()
        with self.assertRaises(ValueError):
            self.run_job('pre-release')
        self.assertFalse(self.releases)

    def test_corrupt_payload(self):
        self.run_job('pre-release')
        self.assets['modules-pre-release'][r.digest(b'[123]')]['data'] = b'[456]'
        with self.assertRaises(ValueError):
            self.run_job('stable', requested=str(self.now))
        self.assertNotIn('modules-stable', self.releases)

    def test_wrong_key(self):
        self.keys['pre-release'] = self.keys['stable']
        with self.assertRaises(InvalidSignature):
            self.run_job('pre-release')
        self.assertFalse(self.releases)


if __name__ == '__main__':
    unittest.main()
