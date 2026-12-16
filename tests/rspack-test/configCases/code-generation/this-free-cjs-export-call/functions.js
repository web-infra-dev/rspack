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
reassignedLocal = localThis;
exports.reassignedLocal = reassignedLocal;

module.exports.moduleExportsFunction = function () {
	return "module.exports";
};
exports.typeScriptHeader = void 0;
const typeScriptHeader = () => "typescript";
exports.typeScriptHeader = typeScriptHeader;

exports.assignedTwice = () => "first";
exports.assignedTwice = localThis;
exports.assignedTwiceThisFree = () => "first";
exports.assignedTwiceThisFree = () => "second";
exports.definedAgain = () => "first";
Object.defineProperty(exports, "definedAgain", { value: localThis });

exports.writtenByMethod = () => "first";
exports.untouchedByMethod = () => "untouched";
exports.install = function () {
	this.writtenByMethod = localThis;
};

exports.ns = require("./targets");
exports.ns = { namedTarget: localThis };
exports.props = require("./targets");
exports.props.nestedNsProp = localThis;
