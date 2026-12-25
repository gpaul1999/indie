// SPDX-License-Identifier: MIT
pragma solidity ^0.8.12;

contract MockFactory {
    mapping(bytes32 => address) public pools;
    function set(address a, address b, uint24 fee, address pool) external {
        pools[keccak256(abi.encode(a, b, fee))] = pool;
        pools[keccak256(abi.encode(b, a, fee))] = pool;
    }
    function getPool(address a, address b, uint24 fee) external view returns (address) {
        return pools[keccak256(abi.encode(a, b, fee))];
    }
}

contract MockUniPool {
    uint160 public sqrtP;
    function setPrice(uint160 p) external { sqrtP = p; }
    function slot0() external view returns (uint160, int24, uint16, uint16, uint16, uint8, bool) {
        return (sqrtP, 0, 0, 1, 1, 0, true);
    }
}

contract MockPancakePool {
    uint160 public sqrtP;
    function setPrice(uint160 p) external { sqrtP = p; }
    function slot0() external view returns (uint160, int24, uint16, uint16, uint16, uint32, bool) {
        return (sqrtP, 0, 0, 1, 1, 0, true);
    }
}

contract MockERC20 {
    mapping(address => uint256) public balanceOf;
    function setBalance(address who, uint256 amount) external { balanceOf[who] = amount; }
}
