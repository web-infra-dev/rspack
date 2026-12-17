"use strict";

exports.writtenInternally = () => "first";
exports.init = function () {
	this.writtenInternally = function () {
		return this;
	};
};
exports.init();
