"use strict";

module.exports = require("./targets");
Object.assign(module.exports, {
	objectAssignOverwrite() {
		return this;
	}
});
