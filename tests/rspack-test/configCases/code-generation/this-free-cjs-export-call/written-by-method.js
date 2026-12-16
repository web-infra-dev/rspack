"use strict";

exports.writtenByMethod = function () {
	return "first";
};
exports.untouchedByMethod = function () {
	return "untouched";
};
exports.install = function () {
	this.writtenByMethod = function () {
		return this;
	};
};
