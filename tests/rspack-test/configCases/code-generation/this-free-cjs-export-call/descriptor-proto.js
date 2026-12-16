"use strict";

const { descriptorGetter } = require("./targets");
exports.viaDescriptorProto = () => "first";
Object.defineProperty(exports, "triggerProto", {
	__proto__: { get: descriptorGetter },
	enumerable: true
});
