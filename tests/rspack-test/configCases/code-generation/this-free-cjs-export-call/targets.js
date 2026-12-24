"use strict";

exports.namedTarget = () => "named";
exports.namedForwardWritten = () => "target";
exports.sameFileOverwrite = () => "target";
exports.moduleExportsOverwrite = () => "target";
exports.objectAssignOverwrite = () => "target";
exports.nestedNsProp = () => "leaf";
exports.conditionalForward = () => "safe";
exports.conditionalSubForward = () => "safe";
exports.toString = () => "safe";

function readThis() {
	return this;
}
exports.localThenForward = readThis;
exports.replacedByForward = readThis;
exports.sub = {
	subForwardOverwrite: readThis,
	conditionalSubForward: readThis
};

exports.descriptorGetter = function () {
	this.viaDescriptorAccessor = readThis;
	this.viaDescriptorProto = readThis;
	return true;
};
