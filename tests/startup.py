"""macOS/Linux PTY smoke test. Run after cargo build; no SSH or live tsh required."""
import fcntl
import os
from pathlib import Path
import pty
import select
import struct
import subprocess
import tempfile
import termios
import time


def wait_for(fd, marker, start):
    output = bytearray()
    while time.monotonic() - start < 10:
        if select.select([fd], [], [], 0.1)[0]:
            output.extend(os.read(fd, 65536))
            if marker in output:
                return
    raise AssertionError(f"missing {marker!r}; terminal tail: {output[-400:]!r}")


def smoke(root):
    ssh = root / 'ssh'
    ssh.write_text('Host localweb\n  HostName 192.0.2.1\n')
    tsh = root / 'tsh'
    tsh.write_text('''#!/bin/sh
echo "$1" >> "$HOME/calls"
case "$1" in
  status)
    while [ ! -f "$HOME/release" ]; do sleep 0.05; done
    echo '{"active":{"traits":{"logins":["test"]}}}';;
  ls) echo '[{"spec":{"hostname":"anotherweb","addr":"192.0.2.2:22"}}]';;
  *) exit 1;;
esac
''')
    tsh.chmod(0o700)
    config = root / 'config.toml'
    config.write_text(f'[[inventory]]\ntype="ssh_config"\npath="{ssh}"\n'
                      f'[teleport]\nenabled=true\ntsh_binary="{tsh}"\n')
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 140, 0, 0))
    start = time.monotonic()
    proc = subprocess.Popen(['target/debug/sojourn', '-c', config], stdin=slave,
                            stdout=slave, stderr=slave, env={**os.environ, 'HOME': str(root)})
    try:
        wait_for(master, b'localweb', start)
        print(f'Local inventory visible after {time.monotonic()-start:.3f}s')
        os.write(master, b'\x06')  # Ctrl+F still works while status is blocked.
        wait_for(master, '★'.encode(), start)
        (root / 'release').touch()
        wait_for(master, b'anotherweb', start)
        assert (root / 'calls').read_text().splitlines() == ['status', 'ls']
        assert (root / '.config/sojourn/favorites.json').exists()
        os.write(master, b'\x03')
        assert proc.wait(timeout=3) == 0
    finally:
        (root / 'release').touch()
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        os.close(slave)
        os.close(master)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as directory:
        smoke(Path(directory))
