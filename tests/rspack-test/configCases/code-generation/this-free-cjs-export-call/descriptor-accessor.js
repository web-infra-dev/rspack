"use strict";

const { descriptorGetter } = require("./targets");
exports.viaDescriptorAccessor = () => "first";
Object.defineProperty(exports, "triggerAccessor", {
	enumerable: true,
	get get() {
		return descriptorGetter;
	}
});
