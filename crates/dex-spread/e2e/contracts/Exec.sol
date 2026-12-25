// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

interface IERC20x {
    function balanceOf(address) external view returns (uint256);
    function transfer(address, uint256) external returns (bool);
    function transferFrom(address, address, uint256) external returns (bool);
}
interface IFactory5 { function getPool(address, address, uint24) external view returns (address); }
interface IPool5 {
    function sqrtP() external view returns (uint160);
    function setPrice(uint160) external;
    function pay(address token, address to, uint256 amount) external;
}

/// ERC-20 with allowances; balanceOf stays in slot 0 (same layout as the 004 MockERC20). Optional transfer
/// tax (burnt) and honeypot mode (only pools may send). `deposit` makes it usable as WETH.
contract Token005 {
    mapping(address => uint256) public balanceOf;
    mapping(address => mapping(address => uint256)) public allowance;
    uint256 public taxBps;
    bool public honeypot;
    mapping(address => bool) public isPool;

    function setBalance(address who, uint256 amount) external { balanceOf[who] = amount; }
    function setTax(uint256 bps) external { taxBps = bps; }
    function setHoneypot(bool h) external { honeypot = h; }
    function setPool(address p, bool v) external { isPool[p] = v; }
    function approve(address s, uint256 a) external returns (bool) { allowance[msg.sender][s] = a; return true; }
    function transfer(address to, uint256 a) external returns (bool) { _move(msg.sender, to, a); return true; }
    function transferFrom(address from, address to, uint256 a) external returns (bool) {
        uint256 al = allowance[from][msg.sender];
        require(al >= a, "allowance");
        allowance[from][msg.sender] = al - a;
        _move(from, to, a);
        return true;
    }
    function deposit() external payable { balanceOf[msg.sender] += msg.value; }
    function _move(address from, address to, uint256 a) internal {
        require(!honeypot || isPool[from], "honeypot");
        require(balanceOf[from] >= a, "balance");
        balanceOf[from] -= a;
        balanceOf[to] += a - a * taxBps / 10000;
    }
}

/// v3 pool stand-in with sqrtP in slot 0 (same layout as the 004 mocks), token0/token1, flash and a
/// `pay` hook the mock router uses to send the output.
abstract contract Pool005 {
    uint160 public sqrtP;
    address public token0;
    address public token1;
    function setPrice(uint160 p) external { sqrtP = p; }
    function init(address a, address b) external { (token0, token1) = a < b ? (a, b) : (b, a); }
    function pay(address token, address to, uint256 amount) external { require(IERC20x(token).transfer(to, amount), "pay"); }
    function flash(address r, uint256 a0, uint256 a1, bytes calldata data) external {
        uint256 b0 = IERC20x(token0).balanceOf(address(this));
        uint256 b1 = IERC20x(token1).balanceOf(address(this));
        if (a0 > 0) require(IERC20x(token0).transfer(r, a0), "t0");
        if (a1 > 0) require(IERC20x(token1).transfer(r, a1), "t1");
        _callback(r, data);
        require(IERC20x(token0).balanceOf(address(this)) >= b0, "F0");
        require(IERC20x(token1).balanceOf(address(this)) >= b1, "F1");
    }
    function _callback(address r, bytes calldata data) internal virtual;
}

interface IUniFlashCb { function uniswapV3FlashCallback(uint256, uint256, bytes calldata) external; }
interface ICakeFlashCb { function pancakeV3FlashCallback(uint256, uint256, bytes calldata) external; }

contract UniPool005 is Pool005 {
    function slot0() external view returns (uint160, int24, uint16, uint16, uint16, uint8, bool) {
        return (sqrtP, 0, 0, 1, 1, 0, true);
    }
    function _callback(address r, bytes calldata data) internal override { IUniFlashCb(r).uniswapV3FlashCallback(0, 0, data); }
}

contract CakePool005 is Pool005 {
    function slot0() external view returns (uint160, int24, uint16, uint16, uint16, uint32, bool) {
        return (sqrtP, 0, 0, 1, 1, 0, true);
    }
    function _callback(address r, bytes calldata data) internal override { ICakeFlashCb(r).pancakeV3FlashCallback(0, 0, data); }
}

/// IV3SwapRouter stand-in with the MockQuoter's constant-product math; moves the pool price after each
/// swap. `setTrap` moves another pool's price right after the next swap (a market move between legs).
contract Router005 {
    address public factory;
    address public trapPool;
    uint160 public trapPrice;
    function setFactory(address f) external { factory = f; }
    function setTrap(address p, uint160 price) external { trapPool = p; trapPrice = price; }

    struct ExactInputSingleParams {
        address tokenIn;
        address tokenOut;
        uint24 fee;
        address recipient;
        uint256 amountIn;
        uint256 amountOutMinimum;
        uint160 sqrtPriceLimitX96;
    }

    function multicall(uint256 deadline, bytes[] calldata data) external payable returns (bytes[] memory results) {
        require(block.timestamp <= deadline, "Transaction too old");
        results = new bytes[](data.length);
        for (uint256 i = 0; i < data.length; i++) {
            (bool ok, bytes memory r) = address(this).delegatecall(data[i]);
            if (!ok) assembly { revert(add(r, 32), mload(r)) }
            results[i] = r;
        }
    }

    function exactInputSingle(ExactInputSingleParams calldata p) external payable returns (uint256 amountOut) {
        address pool = IFactory5(factory).getPool(p.tokenIn, p.tokenOut, p.fee);
        require(pool != address(0), "no pool");
        uint256 s = IPool5(pool).sqrtP();
        bool zeroForOne = p.tokenIn < p.tokenOut;
        address token1 = zeroForOne ? p.tokenOut : p.tokenIn;
        uint256 r1 = IERC20x(token1).balanceOf(pool);
        uint256 r0 = r1 * 2**96 / s * 2**96 / s;
        (uint256 rIn, uint256 rOut) = zeroForOne ? (r0, r1) : (r1, r0);
        uint256 aif = p.amountIn * (1e6 - p.fee) / 1e6;
        amountOut = rOut * aif / (rIn + aif);
        require(amountOut >= p.amountOutMinimum, "Too little received");
        require(IERC20x(p.tokenIn).transferFrom(msg.sender, pool, p.amountIn), "STF");
        IPool5(pool).pay(p.tokenOut, p.recipient, amountOut);
        uint256 n0 = zeroForOne ? r0 + p.amountIn : r0 - amountOut;
        uint256 n1 = IERC20x(token1).balanceOf(pool);
        IPool5(pool).setPrice(uint160(_sqrt(n1 * 2**96 / n0) * 2**48));
        if (trapPool != address(0)) {
            IPool5(trapPool).setPrice(trapPrice);
            trapPool = address(0);
        }
    }

    function _sqrt(uint256 x) internal pure returns (uint256 y) {
        if (x == 0) return 0;
        uint256 z = (x + 1) / 2;
        y = x;
        while (z < y) { y = z; z = (x / z + z) / 2; }
    }
}

/// LI.FI Diamond stand-in on the source chain: takes the tokens; the mock LI.FI API mints on the other chain.
contract Bridge005 {
    event Bridged(address token, uint256 amount, address to, uint256 toChain);
    function bridge(address token, uint256 amount, address to, uint256 toChain) external payable {
        require(IERC20x(token).transferFrom(msg.sender, address(this), amount), "STF");
        emit Bridged(token, amount, to, toChain);
    }
}
