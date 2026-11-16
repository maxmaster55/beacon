#!/usr/bin/env python3
"""Exercise file-based setup and confirmation in demo mode; no real network changes."""
import argparse
import json
import os
from pathlib import Path
import signal
import socket
import sqlite3
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]

def wait_for(test, seconds=8):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if test():
            return
        time.sleep(0.05)
    raise AssertionError('Timed out waiting for headless configuration state')

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--beacond', default=str(ROOT/'target/debug/beacond'))
    args = parser.parse_args()
    binary = str(Path(args.beacond).resolve())
    with tempfile.TemporaryDirectory(prefix='beacon-headless-') as temp:
        folder = Path(temp)
        data = folder/'state'
        config = folder/'config.json'
        common = [binary, '--demo', '--data', str(data)]
        subprocess.run(common+['--export-config', str(config)], check=True)
        assert config.stat().st_mode & 0o777 == 0o600
        baseline = json.loads(config.read_text())
        bad = folder/'bad.json'
        invalid = json.loads(config.read_text())
        invalid['dhcp']['start'] = '203.0.113.5'
        bad.write_text(json.dumps(invalid))
        result = subprocess.run([binary, '--check-config', str(bad)], capture_output=True)
        assert result.returncode != 0
        print('ok   invalid file settings are rejected without starting the daemon')

        def kept():
            with sqlite3.connect(data/'demo/beacon.db') as db:
                return json.loads(db.execute("SELECT value FROM meta WHERE key='applied'").fetchone()[0])

        def start(log):
            with socket.socket() as sock:
                sock.bind(('127.0.0.1', 0))
                port = sock.getsockname()[1]
            handle = log.open('w')
            env = dict(os.environ, BEACON_CONFIRM_SECS='3')
            proc = subprocess.Popen(common+['--config', str(config), '--web', str(ROOT/'web'),
                '--bind', f'127.0.0.1:{port}'], env=env, stdout=handle, stderr=handle)
            wait_for(lambda: 'File settings applied temporarily' in log.read_text())
            return proc, handle

        def stop(proc, handle):
            proc.terminate()
            proc.wait(timeout=8)
            handle.close()

        changed = json.loads(json.dumps(baseline))
        changed['dhcp']['lease_hours'] = 6
        config.write_text(json.dumps(changed))
        proc, handle = start(folder/'confirm.log')
        try:
            os.kill(proc.pid, signal.SIGUSR1)
            wait_for(lambda: kept()['dhcp']['lease_hours'] == 6)
            assert proc.poll() is None
            assert json.loads(config.read_text())['dhcp']['lease_hours'] == 6
            assert config.stat().st_mode & 0o777 == 0o600
            print('ok   SIGUSR1 confirms file settings and keeps the private file synchronized')
        finally:
            stop(proc, handle)

        changed['dhcp']['lease_hours'] = 8
        config.write_text(json.dumps(changed))
        proc, handle = start(folder/'rollback.log')
        try:
            wait_for(lambda: json.loads(config.read_text())['dhcp']['lease_hours'] == 6)
            assert kept()['dhcp']['lease_hours'] == 6
            assert proc.poll() is None
            print('ok   unconfirmed file settings roll back on disk and in the running daemon')
        finally:
            stop(proc, handle)

if __name__ == '__main__':
    main()
