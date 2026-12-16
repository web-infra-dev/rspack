"use strict";

exports.escapedFunction = () => "escaped";

function register(target) {
	target.conditionalForward = function () {
		return this;
	};
}
register(exports);
