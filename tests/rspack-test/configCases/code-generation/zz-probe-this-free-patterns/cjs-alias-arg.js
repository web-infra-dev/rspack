exports.bar = function () {
	return "orig";
};
function setBar(target) {
	target.bar = function () {
		"use strict";
		return this;
	};
}
exports.init = function () {
	setBar(this);
};
exports.init();
