"""Mock LI.FI: /quote (toAmount = fromAmount*998/1000; with transactionRequest calling Bridge005 at the
Diamond) and /status (first call after a successful bridge tx mints the tokens on the destination chain).
argv: port, log file, cast path."""
import json, subprocess, sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs
PORT, OUT, CAST = int(sys.argv[1]), sys.argv[2], sys.argv[3]
CTL = sys.argv[4] if len(sys.argv) > 4 else ""
import os
def mode():
    p = os.path.join(CTL, "lifi_mode")
    return open(p).read().strip() if CTL and os.path.exists(p) else ""
RPC = {"1": "http://127.0.0.1:8545", "8453": "http://127.0.0.1:8546"}
DIAMOND = "0x1231DEB6f5749EF6cE6943a275A1D3E7486F4EaE"
SENDER = "0x000000000000000000000000000000000000dEaD"
LOCK = threading.Lock()
QUOTES = []     # (fromChain, toChain, toToken, toAmount, wallet) of quotes with a wallet
DONE = {}       # txHash -> status body
def cast(*a):
    r = subprocess.run([CAST, *a], capture_output=True, text=True)
    if r.returncode: raise RuntimeError(r.stderr)
    return r.stdout.strip()

class H(BaseHTTPRequestHandler):
    def do_GET(self):
        u = urlparse(self.path)
        q = {k: v[0] for k, v in parse_qs(u.query).items()}
        with open(OUT, "a") as f:
            f.write(json.dumps({"path": u.path, "query": q}) + "\n")
        if u.path.endswith("/quote") and mode() == "deny":
            body = {"message": f"Token {q['fromChain']}-{q['fromToken'].lower()} is invalid or in deny list."}
            reply = json.dumps(body).encode()
            self.send_response(400)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(reply)))
            self.end_headers()
            self.wfile.write(reply)
            return
        if u.path.endswith("/quote"):
            to_amount = int(q["fromAmount"]) * 998 // 1000
            body = {"estimate": {"toAmount": str(to_amount), "gasCosts": [{"amountUSD": "0.50"}],
                                 "feeCosts": [{"amountUSD": "0.20", "included": True}, {"amountUSD": "0.10", "included": False}],
                                 "executionDuration": 64, "approvalAddress": DIAMOND},
                    "toolDetails": {"name": "MockBridge"}}
            if q.get("toAddress"):
                data = cast("calldata", "bridge(address,uint256,address,uint256)", q["fromToken"], q["fromAmount"],
                            q["toAddress"], q["toChain"])
                body["transactionRequest"] = {"to": DIAMOND, "data": data, "value": "0x0", "chainId": int(q["fromChain"])}
                if mode() == "stall":
                    # Nothing mined on the source chain from now on: the next transaction gets no receipt.
                    cast("rpc", "evm_setAutomine", "false", "--rpc-url", RPC[q["fromChain"]])
                with LOCK:
                    QUOTES.append((q["fromChain"], q["toChain"], q["toToken"], to_amount, q["toAddress"]))
        elif u.path.endswith("/status"):
            h = q["txHash"]
            with LOCK:
                if h not in DONE:
                    rc = json.loads(cast("receipt", h, "--json", "--rpc-url", RPC[q["fromChain"]]))
                    if mode() == "fail_norefund":
                        DONE[h] = {"status": "FAILED", "substatusMessage": "relayer failed"}
                    elif rc["status"] not in ("0x1", "1", 1):
                        DONE[h] = {"status": "FAILED", "substatusMessage": "source tx reverted"}
                    else:
                        _, to_chain, token, amount, wallet = QUOTES[-1]
                        rpc = RPC[to_chain]
                        bal = int(cast("call", token, "balanceOf(address)(uint256)", wallet, "--rpc-url", rpc).split()[0])
                        cast("send", "--unlocked", "--from", SENDER, token, "setBalance(address,uint256)", wallet,
                             str(bal + amount), "--rpc-url", rpc)
                        DONE[h] = {"status": "DONE", "substatus": "COMPLETED",
                                   "receiving": {"amount": str(amount), "token": {"address": token}}}
                body = DONE[h]
        else:
            body = {"message": "not found"}
        reply = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(reply)))
        self.end_headers()
        self.wfile.write(reply)
    def log_message(self, *a):
        pass

ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
