"""Exercise the actually bundled worker and independent health challenge on Linux."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tests/system'))

from gate_a_guest import health, workload
from gate_a_guest_bundle import bundle


@unittest.skipUnless(sys.platform == 'linux', 'Linux process namespace receipt')
class GateAGuestAssetsTests(unittest.TestCase):
    def test_bundled_worker_answers_the_exact_health_challenge(self):
        with TemporaryDirectory() as path:
            root = Path(path)
            payload = root / 'bundle'
            with patch('builtins.print'):
                manifest = bundle(payload)
            for row in manifest['files']:
                data = (payload / row['file']).read_bytes()
                self.assertEqual((len(data), hashlib.sha256(data).hexdigest()), (row['bytes'], row['sha256']))
            static = json.loads((payload / 'workspace-static.json').read_bytes())
            self.assertNotIn('targets', static)
            self.assertNotIn('runtime_id', static)
            work = root / 'work'
            work.mkdir()
            nested = work / health.ROOT
            with patch.multiple(workload, UID=os.getuid(), GID=os.getgid()):
                workload.initialize(nested)
                with self.assertRaises(FileExistsError):
                    workload.initialize(nested)
            child = subprocess.Popen([sys.executable, str(payload / 'worker.py'), str(nested), '0'],
                                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                     stderr=subprocess.DEVNULL)
            try:
                def wait(path):
                    end = time.monotonic() + 2
                    while time.monotonic() < end and not path.exists() and child.poll() is None:
                        time.sleep(.02)
                    return json.loads(path.read_bytes())

                ready = wait(nested / 'ready')
                token = 'c' * 32
                temporary = nested / 'pending'
                temporary.write_text(json.dumps([token, 0]))
                temporary.replace(nested / 'request')
                original = wait(nested / 'reply')
                self.assertEqual(original['token'], token)

                real = Path('/proc') / str(child.pid)
                proc = root / 'proc' / str(child.pid)
                (proc / 'root').mkdir(parents=True)
                (proc / 'root/work').symlink_to(work, target_is_directory=True)
                for name in ('stat', 'status', 'ns'):
                    (proc / name).symlink_to(real / name)
                namespace = (real / 'ns/pid').stat().st_ino
                with self.assertRaises(ValueError):
                    health.verify(child.pid, ready['start_ticks'] + 1, namespace,
                                  proc_root=proc.parent, workspace=work)
                health.verify(child.pid, ready['start_ticks'], namespace,
                              proc_root=proc.parent, workspace=work)
                after = wait(nested / 'reply')
                self.assertNotEqual(after['token'], token)
                self.assertEqual(after, dict(original, token=after['token']))
                self.assertEqual((nested / 'marker').read_bytes(), b'twelve')
            finally:
                child.terminate()
                child.wait(timeout=5)
