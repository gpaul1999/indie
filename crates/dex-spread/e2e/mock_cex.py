"""Mock exchanges for 006 on one port: Binance, OKX, Bybit, KuCoin and Gate paths. Only KuCoin lists UNI (on
Ethereum and Base); the others answer empty. The file `cex_mode` in the control dir picks KuCoin's prices:
route (between the DEX prices), dexcex_a (above them: buy on the DEX), dexcex_b (below: buy on KuCoin), or empty
(KuCoin lists nothing). Binance's signed call is answered only with the X-MBX-APIKEY header.
argv: port, log file, control dir."""
import json, os, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse
PORT, OUT, CTL = int(sys.argv[1]), sys.argv[2], sys.argv[3]
UNI = {"eth": "0x1f9840a85d5aF5bf1D1762F925BDADdC4201F984", "base": "0xc3De830EA07524a0761646a6a4e4be0e114a3C83"}
PRICES = {"route": ("6.05", "6.07"), "dexcex_a": ("6.30", "6.32"), "dexcex_b": ("5.50", "5.52")}
def mode():
    p = os.path.join(CTL, "cex_mode")
    return open(p).read().strip() if os.path.exists(p) else ""

class H(BaseHTTPRequestHandler):
    def do_GET(self):
        u = urlparse(self.path)
        with open(OUT, "a") as f:
            f.write(json.dumps({"path": self.path, "headers": {k: v for k, v in self.headers.items()
                                                               if k.lower().startswith(("x-", "ok-", "kc-", "key", "sign"))}}) + "\n")
        m, status = mode(), 200
        p = u.path
        if p == "/api/v3/ticker/24hr":
            body = []
        elif p == "/sapi/v1/capital/config/getall":
            body = [] if self.headers.get("X-MBX-APIKEY") else {"code": -2015, "msg": "missing key"}
            status = 200 if self.headers.get("X-MBX-APIKEY") else 401
        elif p == "/api/v5/market/tickers":
            body = {"code": "0", "data": []}
        elif p == "/v5/market/tickers":
            body = {"retCode": 0, "result": {"list": []}}
        elif p in ("/api/v4/spot/tickers", "/api/v4/spot/currencies"):
            body = []
        elif p == "/api/v3/currencies":
            chains = [{"chainId": "eth", "contractAddress": UNI["eth"], "isDepositEnabled": True, "isWithdrawEnabled": True,
                       "withdrawalMinFee": "0.5", "withdrawFeeRate": "0", "confirms": 12},
                      {"chainId": "base", "contractAddress": UNI["base"], "isDepositEnabled": True, "isWithdrawEnabled": True,
                       "withdrawalMinFee": "0.2", "withdrawFeeRate": "0", "confirms": 10},
                      {"chainId": "linea", "contractAddress": "0x0000000000000000000000000000000000000001",
                       "isDepositEnabled": True, "isWithdrawEnabled": True, "withdrawalMinFee": "1", "confirms": 5}]
            body = {"code": "200000", "data": [{"currency": "UNI", "chains": chains}] if m else []}
        elif p == "/api/v1/market/allTickers":
            t = []
            if m in PRICES:
                bid, ask = PRICES[m]
                t = [{"symbol": "UNI-USDT", "buy": bid, "sell": ask, "volValue": "2500000"}]
            body = {"code": "200000", "data": {"time": 1, "ticker": t}}
        elif p == "/api/v1/market/orderbook/level2_100":
            bid, ask = PRICES.get(m, ("1", "1"))
            body = {"code": "200000", "data": {"bids": [[bid, "500"], ["5.00", "5000"]], "asks": [[ask, "500"], ["7.00", "5000"]]}}
        else:
            body, status = {"msg": "not found"}, 404
        reply = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(reply)))
        self.end_headers()
        self.wfile.write(reply)
    def log_message(self, *a):
        pass

ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
