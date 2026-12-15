"use strict";

exports.plainFunction = function () {
	return "plain";
};

exports.arrowFunction = () => "arrow";

exports.usesThis = function () {
	return this;
};

exports.nestedFunctionThis = function () {
	return function () {
		return this;
	};
};

exports.nestedArrowThis = function () {
	return () => this;
};

function localFunction() {
	return "local";
}
exports.localFunction = localFunction;

var localVar = function () {
	return "local var";
};
exports.localVar = localVar;

function localThis() {
	return this;
}
exports.localThis = localThis;

var reassignedLocal = function () {
	return "first";
};
reassignedLocal = function () {
	return this;
};
exports.reassignedLocal = reassignedLocal;

module.exports.moduleExportsFunction = function () {
	return "module.exports";
};

exports.typeScriptHeader = void 0;
const typeScriptHeader = () => "typescript";
exports.typeScriptHeader = typeScriptHeader;

exports.assignedTwice = function () {
	return "first";
};
exports.assignedTwice = function () {
	return this;
};

exports.assignedTwiceThisFree = function () {
	return "first";
};
exports.assignedTwiceThisFree = () => "second";

exports.definedAgain = function () {
	return "first";
};
Object.defineProperty(exports, "definedAgain", {
	value: function () {
		return this;
	}
});
