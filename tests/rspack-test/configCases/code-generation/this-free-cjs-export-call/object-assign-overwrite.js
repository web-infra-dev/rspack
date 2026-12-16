"use strict";

module.exports = require("./object-assign-target");
Object.assign(module.exports, {
	objectAssignOverwrite: function () {
		return this;
	}
});
