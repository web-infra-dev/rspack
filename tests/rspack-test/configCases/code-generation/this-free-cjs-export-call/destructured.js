"use strict";

exports.destructured = () => "first";
exports.destructuredNeighbor = () => "neighbor";
[exports.destructured] = [
	function () {
		return this;
	}
];
