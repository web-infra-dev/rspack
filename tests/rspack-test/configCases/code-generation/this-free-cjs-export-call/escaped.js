"use strict";

exports.escapedFunction = function () {
	return "escaped";
};

function register(target) {
	target.registered = true;
}
register(exports);
