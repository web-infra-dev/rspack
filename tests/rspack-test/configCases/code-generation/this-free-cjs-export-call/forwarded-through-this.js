"use strict";

module.exports = require("./forwarded-through-this-target");
module.exports.install = function () {
	this.forwardedThroughThis = function () {
		return this;
	};
};
