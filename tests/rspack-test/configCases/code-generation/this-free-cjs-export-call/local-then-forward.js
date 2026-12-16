"use strict";

exports.localThenForward = function () {
	return "local";
};
exports.localThenForward = require("./local-then-forward-target").localThenForward;
