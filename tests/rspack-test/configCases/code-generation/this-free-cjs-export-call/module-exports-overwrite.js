"use strict";

module.exports = require("./targets");
module.exports.moduleExportsOverwrite = function () {
	return this;
};
