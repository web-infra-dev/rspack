"use strict";

if (globalThis.__rspack_never_true__) {
	module.exports = require("./conditional-sub-forward-safe");
} else {
	module.exports = require("./sub-forward-target").sub;
}
