"""Linux integration test: run after cargo build with /dev/fuse available."""

import base64
import json
import os
import socket
import subprocess
import tempfile
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Backend(BaseHTTPRequestHandler):
    def do_GET(self):
        path = self.path.split('?')[0]
        if path == '/files/sync':
            self.server.syncs += 1
        responses = {
            '/folders/sync': {'folders': [], 'nextCursor': None},
            '/files/sync': {'files': [], 'nextCursor': None},
            '/workspaces': {'availableWorkspaces': []},
        }
        self.send_response(200 if path in responses else 404)
        self.send_header('Content-Type', 'application/json')
        self.end_headers()
        self.wfile.write(json.dumps(responses.get(path, {})).encode())


def wait_until(check, timeout=8):
    deadline = time.monotonic() + timeout
    while not check():
        if time.monotonic() > deadline:
            raise TimeoutError('Adapter did not become ready')
        time.sleep(0.1)


def run(root, backend):
    binary = Path('target/debug/internxt-drive-headless').resolve()
    data = root / 'internxt-drive-headless'
    data.mkdir()
    (data / 'config.toml').write_text('sync_interval_secs = 10\n')
    claims = json.dumps({'exp': int(time.time()) + 86400}).encode()
    user = dict(email='test@example.org', user_id='A', uuid='a', bridge_user='test',
                bucket='a'*24, root_folder_id='root')
    session = dict(user=user, mnemonic='abandon ' * 11 + 'about',
                   new_token='eyJhbGciOiJIUzI1NiJ9.' + base64.urlsafe_b64encode(claims).decode().rstrip('=') + '.test')
    store = data / 'credentials.json'
    store.write_text(json.dumps(session))
    store.chmod(0o600)
    url = f'http://127.0.0.1:{backend.server_port}'
    env = dict(PATH=os.environ['PATH'], XDG_CONFIG_HOME=root, XDG_CACHE_HOME=root / 'cache',
               XDG_DATA_HOME=root, NEW_DRIVE_URL=url, BRIDGE_URL=url, RUST_LOG='info')
    mount = root / 'mount'
    mount.mkdir()
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        addr = '127.0.0.1:' + str(sock.getsockname()[1])
    dav = [binary, 'webdav', '--bind', addr]

    def ready():
        try:
            with urllib.request.urlopen(urllib.request.Request('http://' + addr, method='PROPFIND',
                                                              headers={'Depth': '0'}), timeout=2) as r:
                return r.status == 207
        except OSError:
            return False

    def mounted():
        return os.path.ismount(mount) and isinstance(os.listdir(mount), list)

    with subprocess.Popen([binary, 'mount', '--no-backups', mount], env=env) as fuse:
        try:
            wait_until(mounted)
            for attempt in range(2):
                with subprocess.Popen(dav, env=env) as web:
                    try:
                        wait_until(ready)
                        assert mounted()
                        if attempt:
                            subprocess.run(['fusermount3', '-u', mount], check=True)
                            fuse.wait(timeout=8)
                            count = backend.syncs
                            wait_until(lambda: backend.syncs > count, 15)
                            assert ready()
                    finally:
                        web.terminate()
                if not attempt:
                    assert mounted()
        finally:
            if os.path.ismount(mount):
                subprocess.run(['fusermount3', '-u', mount], check=True)
            if fuse.poll() is None:
                fuse.terminate()
    user['user_id'] = 'B'
    store.write_text(json.dumps(session))
    rejected = subprocess.run(dav, env=env, capture_output=True, timeout=5)
    assert rejected.returncode and b'different account' in rejected.stderr, rejected.stderr


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(('127.0.0.1', 0), Backend) as server:
        server.syncs = 0
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            run(Path(tmp), server)
        finally:
            server.shutdown()
