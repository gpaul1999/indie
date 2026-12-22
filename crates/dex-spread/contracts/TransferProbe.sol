// SPDX-License-Identifier: MIT
// specs/005-trade-execution research R3. Never deployed: `probe.rs` runs it through `eth_call` with this
// contract's runtime code placed at a throw-away address (state override), so nothing is ever sent.
//
// It flash-borrows `amount` of `token` from a Uniswap/PancakeSwap v3 `pool`, records what actually
// arrived (a transfer tax or block shows here), sends it all back to the pool and records what the pool
// actually received, then reverts with the three numbers. A taxed or honeypot token gives
// received < borrowed or returned < received (or a revert), while QuoterV2 quotes it normally.
//
// Rebuild: solc 0.8.28 --optimize --bin-runtime TransferProbe.sol → TransferProbe.bin-runtime
pragma solidity ^0.8.20;

interface IFlashPool {
    function token0() external view returns (address);
    function flash(address recipient, uint256 amount0, uint256 amount1, bytes calldata data) external;
}

interface IBalance {
    function balanceOf(address) external view returns (uint256);
}

contract TransferProbe {
    /// Prefix of the revert that carries the result, so it cannot be confused with a pool or token revert.
    bytes4 private constant RESULT = 0x7e570001;

    function probe(address pool, address token, uint256 amount)
        external
        returns (uint256 borrowed, uint256 received, uint256 returned)
    {
        bool isToken0 = IFlashPool(pool).token0() == token;
        try IFlashPool(pool).flash(
            address(this), isToken0 ? amount : 0, isToken0 ? 0 : amount, abi.encode(pool, token, amount)
        ) {
            revert("flash returned");
        } catch (bytes memory reason) {
            if (reason.length != 100 || bytes4(reason) != RESULT) {
                assembly {
                    revert(add(reason, 32), mload(reason))
                }
            }
            assembly {
                borrowed := mload(add(reason, 36))
                received := mload(add(reason, 68))
                returned := mload(add(reason, 100))
            }
        }
    }

    function uniswapV3FlashCallback(uint256, uint256, bytes calldata data) external {
        _measure(data);
    }

    function pancakeV3FlashCallback(uint256, uint256, bytes calldata data) external {
        _measure(data);
    }

    function _measure(bytes calldata data) private {
        (address pool, address token, uint256 amount) = abi.decode(data, (address, address, uint256));
        require(msg.sender == pool, "not the pool");
        uint256 got = IBalance(token).balanceOf(address(this));
        uint256 before = IBalance(token).balanceOf(pool);
        // Low-level call: some tokens return nothing from transfer, and a blocked transfer must not revert here.
        (bool ok,) = token.call(abi.encodeWithSelector(0xa9059cbb, pool, got));
        uint256 back = ok ? IBalance(token).balanceOf(pool) - before : 0;
        bytes memory out = abi.encodeWithSelector(RESULT, amount, got, back);
        assembly {
            revert(add(out, 32), mload(out))
        }
    }
}
