"use strict";

module.exports = function () {
	Object.assign(this, {
		viaDescriptorAccessor() {
			return this;
		},
		viaDescriptorProto() {
			return this;
		}
	});
	return true;
};
