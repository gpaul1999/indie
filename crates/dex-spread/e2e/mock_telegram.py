"""Mock Telegram Bot API for 005: sendMessage (logged, increasing ids), getUpdates (long poll), answerCallbackQuery.
A message with buttons is answered per the file `press` in argv[3] (sell / hold / none); lines in `cmd` (same dir)
are delivered as chat commands. Updates from chat 7 (not the configured 42) are mixed in and must be ignored.
argv: port, log file, control dir."""
import json, os, re, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
PORT, OUT, CTL = int(sys.argv[1]), sys.argv[2], sys.argv[3]
LOCK = threading.Lock()
N = [0]
UPDATES = []
def push(u):
    UPDATES.append(dict(u, update_id=len(UPDATES) + 1))
def ctl(name):
    p = os.path.join(CTL, name)
    return open(p).read().strip() if os.path.exists(p) else ""

class H(BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])) or b"{}")
        method = self.path.rsplit("/", 1)[-1]
        with open(OUT, "a") as f:
            f.write(json.dumps({"path": re.sub(r"/bot[^/]+/", "/bot<token>/", self.path), "body": body}, ensure_ascii=False) + "\n")
        if method == "sendMessage":
            with LOCK:
                N[0] += 1
                result = {"message_id": N[0]}
                kb = body.get("reply_markup", {}).get("inline_keyboard", [])
                press = ctl("press")
                for b in (kb[0] if kb else []):
                    if press and b["callback_data"].startswith(press + ":"):
                        # A stranger presses first; then the operator.
                        push({"callback_query": {"id": "x", "data": b["callback_data"], "message": {"chat": {"id": 7}}}})
                        push({"callback_query": {"id": f"cb{N[0]}", "data": b["callback_data"], "message": {"chat": {"id": 42}}}})
        elif method == "getUpdates":
            off, timeout = body.get("offset", 0), body.get("timeout", 0)
            deadline = time.time() + min(timeout, 2)
            while True:
                with LOCK:
                    cmd = os.path.join(CTL, "cmd")
                    if os.path.exists(cmd):
                        for line in open(cmd).read().split():
                            push({"message": {"chat": {"id": 7}, "text": "/pause"}})
                            push({"message": {"chat": {"id": 42}, "text": line}})
                        os.remove(cmd)
                    if off == -1:
                        result = UPDATES[-1:]
                    else:
                        result = [u for u in UPDATES if u["update_id"] >= off]
                if result or time.time() >= deadline:
                    break
                time.sleep(0.2)
        else:
            result = True
        reply = json.dumps({"ok": True, "result": result}).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(reply)))
        self.end_headers()
        self.wfile.write(reply)
    def log_message(self, *a):
        pass

ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
