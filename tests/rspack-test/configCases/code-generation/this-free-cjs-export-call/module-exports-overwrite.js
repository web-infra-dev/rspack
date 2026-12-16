"use strict";

module.exports = require("./module-exports-target");
module.exports.moduleExportsOverwrite = function () {
	return this;
};
