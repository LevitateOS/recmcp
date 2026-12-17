#!/usr/bin/env python3
"""A bridge from MCP over HTTP to recmcp on standard input and output.

For the official conformance tests (github.com/modelcontextprotocol/conformance),
which only speak HTTP. It is never part of the product: nothing of recmcp
listens, and this listens on 127.0.0.1 only, for as long as the tests run.

    bridge.py RECMCP [PORT]        (PORT 0 picks one; the port is printed)

recmcp runs with a throwaway HOME and a clean environment, never with this
computer's own settings: with `--dev`, as an ordinary account, and nothing
that reaches the person's files.
  - A request with a version before 2026-07-28 begins with `initialize`; it
    gets a recmcp of its own and a session id, as the transport says.
  - Everything else goes to one shared recmcp.
A reply is JSON; when recmcp said anything else on the way (progress, a
question to the client), the reply is a stream of events that ends with it.
"""
import json
import os
import queue
import subprocess
import sys
import tempfile
import threading
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOCAL = {"localhost", "127.0.0.1", "[::1]"}


class Quiet(ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        # A client that goes away in the middle of a request is no news.
        pass


class Conn:
    def __init__(self, binary, home):
        env = {"PATH": "/usr/bin:/bin", "HOME": home, "XDG_RUNTIME_DIR": home}
        self.process = subprocess.Popen(
            [binary, "--dev"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, env=env, text=True, bufsize=1,
        )
        self.waiting = {}  # request id -> queue
        self.streams = []  # queues of the requests under way, the newest last
        self.lock = threading.Lock()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.process.stdout:
            try:
                message = json.loads(line)
            except ValueError:
                continue
            with self.lock:
                answer = "method" not in message and message.get("id") in self.waiting
                target = self.waiting[message["id"]] if answer else (self.streams[-1] if self.streams else None)
            if target is not None:
                target.put(message)

    def send(self, message):
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def ask(self, message):
        """The messages on the way to the answer, and the answer last."""
        mine = queue.Queue()
        with self.lock:
            self.waiting[message["id"]] = mine
            self.streams.append(mine)
        try:
            self.send(message)
            seen = []
            while True:
                try:
                    one = mine.get(timeout=120)
                except queue.Empty:
                    return seen
                seen.append(one)
                if "method" not in one and one.get("id") == message["id"]:
                    return seen
        finally:
            with self.lock:
                self.waiting.pop(message["id"], None)
                self.streams.remove(mine)

    def close(self):
        self.process.terminate()


def make_handler(binary, home):
    shared = Conn(binary, home)
    sessions = {}

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def refuse(self, code, text):
            body = json.dumps({"jsonrpc": "2.0", "id": None, "error": {"code": -32000, "message": text}}).encode()
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def local(self):
            host = (self.headers.get("Host") or "").rsplit(":", 1)[0] if not (self.headers.get("Host") or "").endswith("]") else self.headers["Host"]
            origin = self.headers.get("Origin")
            if host not in LOCAL:
                return False
            if origin:
                name = origin.split("://", 1)[-1].rsplit(":", 1)[0] if not origin.endswith("]") else origin.split("://", 1)[-1]
                return name in LOCAL
            return True

        def do_GET(self):
            self.send_response(405)
            self.send_header("Allow", "POST, DELETE")
            self.send_header("Content-Length", "0")
            self.end_headers()

        def do_DELETE(self):
            conn = sessions.pop(self.headers.get("Mcp-Session-Id"), None)
            if conn:
                conn.close()
            self.send_response(200 if conn else 404)
            self.send_header("Content-Length", "0")
            self.end_headers()

        def do_POST(self):
            size = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(size)
            if not self.local():
                return self.refuse(403, "Only this computer may ask.")
            try:
                message = json.loads(raw)
            except ValueError:
                return self.refuse(400, "That is not JSON.")
            if not isinstance(message, dict):
                return self.refuse(400, "One message at a time.")
            sid = self.headers.get("Mcp-Session-Id")
            new = None
            if message.get("method") == "initialize":
                new = str(uuid.uuid4())
                conn = sessions[new] = Conn(binary, home)
            elif sid:
                conn = sessions.get(sid)
                if conn is None:
                    return self.refuse(404, "No such session.")
            else:
                conn = shared
            if "id" not in message or "method" not in message:
                # A notification, or the client's answer to a question.
                conn.send(message)
                self.send_response(202)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            params = message.get("params") if isinstance(message.get("params"), dict) else {}
            meta = params.get("_meta") if isinstance(params.get("_meta"), dict) else {}
            version = meta.get("io.modelcontextprotocol/protocolVersion")
            said = self.headers.get("MCP-Protocol-Version")
            if version and said and said != version:
                # The transport's own rule: the header and the request agree.
                error = {"code": -32020, "message": "The header and the request name different versions."}
                return self.reply([{"jsonrpc": "2.0", "id": message["id"], "error": error}], {}, 400)
            named = {"tools/call": "name", "prompts/get": "name", "resources/read": "uri"}.get(message["method"])
            for header, value in (("Mcp-Method", message["method"]), ("Mcp-Name", params.get(named) if named else None)):
                sent = self.headers.get(header)
                if sent is not None and value is not None and sent != value:
                    error = {"code": -32020, "message": f"The header {header} and the request disagree."}
                    return self.reply([{"jsonrpc": "2.0", "id": message["id"], "error": error}], {}, 400)
            messages = conn.ask(message)
            status = 200
            error = messages[-1].get("error") if messages else None
            if error:
                # The transport's rules for what a refusal is called.
                code = error.get("code")
                if code in (-32022, -32021) or (code == -32602 and "_meta" in error.get("message", "")):
                    status = 400
                elif code == -32601 and version:
                    status = 404
            self.reply(messages, {"Mcp-Session-Id": new} if new else {}, status)

        def reply(self, messages, headers, status):
            if len(messages) == 1:
                body = json.dumps(messages[0]).encode()
                kind = "application/json"
            else:
                body = b"".join(b"event: message\ndata: " + json.dumps(m).encode() + b"\n\n" for m in messages)
                kind = "text/event-stream"
            self.send_response(status)
            self.send_header("Content-Type", kind)
            for key, value in headers.items():
                self.send_header(key, value)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    return Handler


def main():
    binary = os.path.abspath(sys.argv[1])
    port = int(sys.argv[2]) if len(sys.argv) > 2 else 0
    home = tempfile.mkdtemp(prefix="recmcp-conformance-")
    server = Quiet(("127.0.0.1", port), make_handler(binary, home))
    print(f"http://127.0.0.1:{server.server_address[1]}/mcp", flush=True)
    server.serve_forever()


main()
