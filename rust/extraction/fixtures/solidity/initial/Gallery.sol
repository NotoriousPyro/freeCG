// SPDX-License-Identifier: MIT
pragma solidity ^0.8.0;
import "./Canvas.sol";
contract Gallery is Canvas {
    event Painted(uint256 color);
    enum Shade { Light, Dark }
    struct Tile { uint256 color; }
    modifier visible() { _; }
    constructor() {}
    function paint(uint256 color) public visible {
        emit Painted(blend(color));
    }
    function blend(uint256 color) internal pure returns (uint256) {
        return color;
    }
}
