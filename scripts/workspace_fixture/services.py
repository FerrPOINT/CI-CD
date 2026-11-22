"""Synthetic Tracker and retained application, only for disposable bridge QA."""
import http.server
import json
import signal
import sys
import time
from pathlib import Path

mode = sys.argv[1]
data = json.loads(Path('/fixture-input/identities.json').read_text())
if mode == 'application':
    Path('/data/marker').write_text(data['marker']) if not Path('/data/marker').exists() else None

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if mode == 'application':
            self.reply({'marker': Path('/data/marker').read_text()})
        else:
            self.send_error(404)

    def do_POST(self):
        if mode != 'tracker' or self.path != '/api/v2/project-contexts/readback':
            self.send_error(404)
            return
        assert self.headers.get('Authorization') == 'Bearer synthetic-tracker-reader'
        query = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        space = {'registry_instance_id': data['registry'], 'space_id': data['namespace']}
        task = {'tracker_instance_id': data['tracker'], 'task_id': data['task']}
        key = data.get('task_key', 'FIXTURE-7')
        project = {'tracker_instance_id': data['tracker'], 'project_id': data['tracker_project']}
        assert query['space'] == space
        if query['selector'] == {'kind': 'project', 'project': project}:
            task, key = None, None
        elif query['selector'] not in (
            {'kind': 'task', 'task': task},
            {'kind': 'task_key', 'tracker_instance_id': data['tracker'], 'task_key': key},
        ):
            self.send_error(404)
            return
        now = int(time.time())
        self.reply({'space': space, 'task': task, 'task_key': key,
                    'project': project,
                    'links_revision': 1, 'lifecycle_revision': 1, 'archived': False,
                    'validity': {'observed_at': now, 'valid_until': now + 30}})

    def reply(self, result):
        payload = json.dumps(result).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *args):
        pass

# Explicit native normal-exit path for this disposable application's stop.
signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
http.server.HTTPServer(('0.0.0.0', 8080), Handler).serve_forever()
