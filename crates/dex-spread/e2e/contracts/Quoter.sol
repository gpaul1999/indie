// SPDX-License-Identifier: MIT
pragma solidity ^0.8.12;

interface IFactory { function getPool(address, address, uint24) external view returns (address); }
interface IPool { function sqrtP() external view returns (uint160); }
interface IERC20 { function balanceOf(address) external view returns (uint256); }

/// QuoterV2 stand-in: one constant-product range whose token1 reserve is the pool's token1 balance and
/// whose token0 reserve matches the pool's sqrtPrice. Input above the input-side reserve "runs out of
/// liquidity": sqrtPriceX96After is then the TickMath limit, like the real quoter.
contract MockQuoter {
    address public factory;
    function setFactory(address f) external { factory = f; }

    struct QuoteExactInputSingleParams {
        address tokenIn;
        address tokenOut;
        uint256 amountIn;
        uint24 fee;
        uint160 sqrtPriceLimitX96;
    }

    function quoteExactInputSingle(QuoteExactInputSingleParams memory p)
        external view returns (uint256 amountOut, uint160 sqrtPriceX96After, uint32 initializedTicksCrossed, uint256 gasEstimate)
    {
        address pool = IFactory(factory).getPool(p.tokenIn, p.tokenOut, p.fee);
        require(pool != address(0), "no pool");
        uint256 s = IPool(pool).sqrtP();
        bool zeroForOne = p.tokenIn < p.tokenOut;
        address token1 = zeroForOne ? p.tokenOut : p.tokenIn;
        uint256 r1 = IERC20(token1).balanceOf(pool);
        uint256 r0 = r1 * 2**96 / s * 2**96 / s;
        (uint256 rIn, uint256 rOut) = zeroForOne ? (r0, r1) : (r1, r0);
        uint256 aif = p.amountIn * (1e6 - p.fee) / 1e6;
        amountOut = rOut * aif / (rIn + aif);
        sqrtPriceX96After = uint160(s);
        if (aif > rIn) {
            sqrtPriceX96After = zeroForOne ? 4295128740 : 1461446703485210103287273052203988822378723970341;
        }
        initializedTicksCrossed = 1;
        gasEstimate = 90000;
    }
}

/// OP-stack GasPriceOracle stand-in: a fixed L1 fee for any realistic signed-tx payload.
contract MockGasPriceOracle {
    function getL1Fee(bytes memory data) external pure returns (uint256) {
        require(data.length > 200, "payload too short");
        return 5e12;
    }
}
