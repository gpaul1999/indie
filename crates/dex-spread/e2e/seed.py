"""Seed the two local anvil chains (ethereum = 1 on :8545, base = 8453 on :8546) for the 005 e2e.
argv: contract output dir (build.sh), scenario (none | trap | tax | honeypot | preheld). Env CAST: cast binary.

1. Mock v3 pools, tokens, factories and Multicall3 (the 002 scan setup). Expected scan (min TVL 50k):
   UNI eth Uniswap (6.00) vs eth PancakeSwap (6.12) same-chain 2.0000 %; UNI base Uniswap (5.94) vs eth.
2. Mock QuoterV2 at the real quoter addresses and the OP-stack GasPriceOracle on base (004).
3. 005 mocks with the same storage: Token005 (tax / honeypot switches), pools with flash, Router005 at
   the real router addresses, Bridge005 at the LI.FI Diamond; then the scenario.
"""
import os, subprocess, sys
from fractions import Fraction
from math import isqrt

OUT = sys.argv[1]
SCENARIO = sys.argv[2] if len(sys.argv) > 2 else "none"
CAST = os.environ.get("CAST", "cast")
SENDER = "0x000000000000000000000000000000000000dEaD"
MC3 = "0xcA11bde05977b3631167028862bE2a173976CA11"


def code(name):
    return "0x" + open(f"{OUT}/{name}.bin-runtime").read().strip()


def cast(rpc, *args):
    out = subprocess.run([CAST, *args, "--rpc-url", rpc], capture_output=True, text=True)
    if out.returncode != 0:
        raise SystemExit(f"cast {args}: {out.stderr}")
    return out.stdout.strip()


def set_code(rpc, addr, name):
    cast(rpc, "rpc", "anvil_setCode", addr, code(name))


def send(rpc, to, sig, *args):
    cast(rpc, "send", "--unlocked", "--from", SENDER, to, sig, *map(str, args))


# --- 1. scan setup
def sqrt_x96(price, asset, da, quote, dq):
    """price = quote per asset (human)."""
    p = Fraction(price)
    if int(asset, 16) < int(quote, 16):  # asset is token0: raw = token1/token0
        raw = p * 10**dq / 10**da
    else:
        raw = 1 / (p * 10**dq / 10**da)
    return isqrt(int(raw * 2**192))


def pool(rpc, factory, kind, addr, asset, da, quote, dq, fee, price, bal_a, bal_q):
    set_code(rpc, addr, kind)
    send(rpc, factory, "set(address,address,uint24,address)", asset, quote, fee, addr)
    send(rpc, addr, "setPrice(uint160)", sqrt_x96(price, asset, da, quote, dq))
    send(rpc, asset, "setBalance(address,uint256)", addr, int(Fraction(bal_a) * 10**da))
    send(rpc, quote, "setBalance(address,uint256)", addr, int(Fraction(bal_q) * 10**dq))


UNI_FACTORY_ETH = "0x1F98431c8aD98523631AE4a59f267346ea31F984"
UNI_FACTORY_BASE = "0x33128a8fC17869897dcE68Ed026d694621f6FDfD"
CAKE_FACTORY = "0x0BFbCF9fa4f9C56B0F40a671Ad40E0805A091865"

ETH = "http://127.0.0.1:8545"
eth = dict(weth="0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2", usdc="0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48",
           usdt="0xdAC17F958D2ee523a2206206994597C13D831ec7", uni="0x1f9840a85d5aF5bf1D1762F925BDADdC4201F984")
BASE = "http://127.0.0.1:8546"
base = dict(weth="0x4200000000000000000000000000000000000006", usdc="0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
            usdt="0xfde4C96c8593536E31F229EA8f37b2ADa2699bb2", uni="0xc3De830EA07524a0761646a6a4e4be0e114a3C83")

for rpc, t, uni_factory in [(ETH, eth, UNI_FACTORY_ETH), (BASE, base, UNI_FACTORY_BASE)]:
    cast(rpc, "rpc", "anvil_setBalance", SENDER, hex(10**21))
    set_code(rpc, MC3, "Multicall3")
    for f in (uni_factory, CAKE_FACTORY):
        set_code(rpc, f, "MockFactory")
    for a in t.values():
        set_code(rpc, a, "MockERC20")

# Ethereum
pool(ETH, UNI_FACTORY_ETH, "MockUniPool", "0x0000000000000000000000000000000000001001",
     eth["weth"], 18, eth["usdc"], 6, 500, 3000, 1000, 3_000_000)
pool(ETH, UNI_FACTORY_ETH, "MockUniPool", "0x0000000000000000000000000000000000001002",
     eth["uni"], 18, eth["weth"], 18, 3000, Fraction(2, 1000), 100_000, 200)
pool(ETH, CAKE_FACTORY, "MockPancakePool", "0x0000000000000000000000000000000000001003",
     eth["uni"], 18, eth["usdc"], 6, 2500, Fraction(612, 100), 50_000, 306_000)
# factory knows a pool address that has no code → slot0 decode fails → dropped "call failed"
send(ETH, UNI_FACTORY_ETH, "set(address,address,uint24,address)", eth["uni"], eth["usdt"], 100,
     "0x0000000000000000000000000000000000001004")
# Base
pool(BASE, UNI_FACTORY_BASE, "MockUniPool", "0x0000000000000000000000000000000000002001",
     base["weth"], 18, base["usdc"], 6, 500, 3000, 500, 1_500_000)
pool(BASE, UNI_FACTORY_BASE, "MockUniPool", "0x0000000000000000000000000000000000002002",
     base["uni"], 18, base["weth"], 18, 3000, Fraction(198, 100_000), 20_000, 40)

# --- 2. quoters and gas oracle (004)
ETH, BASE = "http://127.0.0.1:8545", "http://127.0.0.1:8546"
CAKE_Q, CAKE_F = "0xB048Bbc1Ee6b733FFfCFb9e9CeF7375518e25997", "0x0BFbCF9fa4f9C56B0F40a671Ad40E0805A091865"
for rpc, uq, uf in [(ETH, "0x61fFE014bA17989E743c5F6cB21bF9697530B21e", "0x1F98431c8aD98523631AE4a59f267346ea31F984"),
                    (BASE, "0x3d4e44Eb1374240CE5F1B871ab261CD16335B76a", "0x33128a8fC17869897dcE68Ed026d694621f6FDfD")]:
    for q, f in [(uq, uf), (CAKE_Q, CAKE_F)]:
        cast(rpc, "rpc", "anvil_setCode", q, code("MockQuoter"))
        send(rpc, q, "setFactory(address)", f)
cast(BASE, "rpc", "anvil_setCode", "0x420000000000000000000000000000000000000F", code("MockGasPriceOracle"))

# --- 3. 005 mocks and scenario
eth = dict(weth="0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2", usdc="0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48",
           usdt="0xdAC17F958D2ee523a2206206994597C13D831ec7", uni="0x1f9840a85d5aF5bf1D1762F925BDADdC4201F984")
base = dict(weth="0x4200000000000000000000000000000000000006", usdc="0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
            usdt="0xfde4C96c8593536E31F229EA8f37b2ADa2699bb2", uni="0xc3De830EA07524a0761646a6a4e4be0e114a3C83")
pools = [
    (ETH, "UniPool005", "0x0000000000000000000000000000000000001001", eth["weth"], eth["usdc"]),
    (ETH, "UniPool005", "0x0000000000000000000000000000000000001002", eth["uni"], eth["weth"]),
    (ETH, "CakePool005", "0x0000000000000000000000000000000000001003", eth["uni"], eth["usdc"]),
    (BASE, "UniPool005", "0x0000000000000000000000000000000000002001", base["weth"], base["usdc"]),
    (BASE, "UniPool005", "0x0000000000000000000000000000000000002002", base["uni"], base["weth"]),
]
for rpc, t in [(ETH, eth), (BASE, base)]:
    for a in t.values():
        set_code(rpc, a, "Token005")
for rpc, kind, addr, a, b in pools:
    set_code(rpc, addr, kind)
    send(rpc, addr, "init(address,address)", a, b)
    for tok in (a, b):
        send(rpc, tok, "setPool(address,bool)", addr, "true")
UNI_F_ETH, UNI_F_BASE = "0x1F98431c8aD98523631AE4a59f267346ea31F984", "0x33128a8fC17869897dcE68Ed026d694621f6FDfD"
CAKE_F = "0x0BFbCF9fa4f9C56B0F40a671Ad40E0805A091865"
routers = [(ETH, "0x68b3465833fb72A70ecDF485E0e4C7bD8665Fc45", UNI_F_ETH),
           (ETH, "0x13f4EA83D0bd40E75C8222255bc855a974568Dd4", CAKE_F),
           (BASE, "0x2626664c2603336E57B271c5C0b26F421741e481", UNI_F_BASE),
           (BASE, "0x678Aa4bF4E210cf2166753e054d5b7c31cc7fa86", CAKE_F)]
for rpc, r, f in routers:
    set_code(rpc, r, "Router005")
    send(rpc, r, "setFactory(address)", f)
for rpc in (ETH, BASE):
    set_code(rpc, "0x1231DEB6f5749EF6cE6943a275A1D3E7486F4EaE", "Bridge005")

if SCENARIO == "trap":
    # Right after the buy on eth Uniswap, PancakeSwap UNI/USDC drops from 6.12 to 5.90: the sell cannot pay.
    send(ETH, routers[0][1], "setTrap(address,uint160)", "0x0000000000000000000000000000000000001003",
         sqrt_x96(Fraction(590, 100), eth["uni"], 18, eth["usdc"], 6))
elif SCENARIO == "tax":
    send(ETH, eth["uni"], "setTax(uint256)", 100)
elif SCENARIO == "honeypot":
    send(ETH, eth["uni"], "setHoneypot(bool)", "true")
elif SCENARIO == "preheld":
    # The wallet already holds 50 UNI on Base before any trade.
    send(BASE, base["uni"], "setBalance(address,uint256)", "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266", 50 * 10**18)
print("seeded", SCENARIO)
