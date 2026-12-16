"use strict";

exports.namedForwardWritten =
	require("./named-forward-written-target").namedForwardWritten;
exports.install = function () {
	this.namedForwardWritten = function () {
		return this;
	};
};
