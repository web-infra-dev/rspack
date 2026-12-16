"use strict";

exports.ns = require("./nested-ns-prop-leaf");
exports.ns.nestedNsProp = function () {
	return this;
};
