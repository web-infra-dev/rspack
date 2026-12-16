"use strict";

if (globalThis.__rspack_never_true__) {
	module.exports = require("./conditional-forward-safe");
} else {
	module.exports = require("./conditional-forward-inherited-target");
}
