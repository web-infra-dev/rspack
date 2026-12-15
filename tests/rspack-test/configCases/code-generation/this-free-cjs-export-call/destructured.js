"use strict";

exports.destructured = function () {
	return "first";
};
exports.destructuredNeighbor = function () {
	return "neighbor";
};
[exports.destructured] = [
	function () {
		return this;
	}
];
