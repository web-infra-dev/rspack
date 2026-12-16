"use strict";

const evil = require("./descriptor-evil-getter");

exports.viaDescriptorAccessor = function () {
	return "first";
};
Object.defineProperty(exports, "triggerAccessor", {
	enumerable: true,
	get get() {
		return evil;
	}
});
