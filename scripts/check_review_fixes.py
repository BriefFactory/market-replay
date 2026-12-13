"""Offline regressions for backup verification and benchmark child cleanup."""
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
from unittest.mock import Mock, patch

from benchmark import measure


def main():
    script = Path(__file__).with_name('verify_backup_file.py').resolve()
    with tempfile.TemporaryDirectory(prefix='backup-guard-') as directory:
        root = Path(directory)
        trusted, downloaded = root / 'trusted', root / 'downloaded'
        trusted.write_bytes(b'trusted')
        downloaded.write_bytes(b'changed')
        for optimized in ([], ['-O']):
            output = root / ('optimized' if optimized else 'normal')
            result = subprocess.run(
                [sys.executable, *optimized, '-B', str(script), str(trusted),
                 str(downloaded), str(output), '--sha256',
                 hashlib.sha256(trusted.read_bytes()).hexdigest(),
                 '--binary', str(root / 'must-not-execute')],
                cwd=root, capture_output=True, timeout=10)
            if result.returncode == 0 or b'KEEPER_OR_DOWNLOADED_HASH_MISMATCH' not in result.stderr or output.exists():
                raise AssertionError('Bad backup reached the restore path')
    child = Mock()
    child.communicate.side_effect = [subprocess.TimeoutExpired('test', 120), (b'', b'')]
    with patch('benchmark.subprocess.Popen', return_value=child):
        try:
            measure(['unused-test-command'])
        except subprocess.TimeoutExpired:
            pass
        else:
            raise AssertionError('Timeout was hidden')
    child.kill.assert_called_once_with()
    if child.communicate.call_count != 2:
        raise AssertionError('Timed-out child was not reaped')
    print('PASS: backup hash guard with and without -O; timed-out benchmark child reaped')


if __name__ == '__main__':
    main()
