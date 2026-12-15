"use strict";

exports.writtenInternally = function () {
	return "first";
};
exports.init = function () {
	this.writtenInternally = function () {
		return this;
	};
};
exports.init();
