"use strict";

exports.namedReexport = require("./targets").namedTarget;
exports.sameFileOverwrite = require("./targets").sameFileOverwrite;
exports.sameFileOverwrite = function () {
	return this;
};
exports.localThenForward = () => "local";
exports.localThenForward = require("./targets").localThenForward;

exports.namedForwardWritten = require("./targets").namedForwardWritten;
exports.install = function () {
	this.namedForwardWritten = function () {
		return this;
	};
};

exports.nestedNsOverwrite = require("./functions").ns.namedTarget;
exports.nestedNsProp = require("./functions").props.nestedNsProp;
