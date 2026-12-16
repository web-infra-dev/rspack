"use strict";

const evil = require("./descriptor-evil-getter");

exports.viaDescriptorProto = function () {
	return "first";
};
Object.defineProperty(exports, "triggerProto", {
	__proto__: { get: evil },
	enumerable: true
});
