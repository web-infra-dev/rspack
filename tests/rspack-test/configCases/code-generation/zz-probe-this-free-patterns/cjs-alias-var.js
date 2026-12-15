exports.foo = function () {
	return "orig";
};
exports.init = function () {
	var self = this;
	self.foo = function () {
		"use strict";
		return this;
	};
};
exports.init();
