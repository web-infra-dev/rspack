const outer = 1;
var result = {};

with ({ undefined: "with" }) {
	if (undefined === "with") result.undefinedValue = "with";
	else result.undefinedValue = "global";
	if (typeof undefined === "string") result.undefinedType = "with";
	else result.undefinedType = "global";
	result.closure = (function () {
		if (undefined === "with") return "with";
		return "global";
	})();
	switch (undefined) {
		case "with":
			result.switchCase = "with";
			break;
		default:
			result.switchCase = "global";
	}
}

with ({ exports: 1 }) {
	if (typeof exports === "number") result.exportsType = "with";
	else result.exportsType = "global";
}

with ({ outer: 2 }) {
	if (outer === 1) result.outer = "outer";
	else result.outer = "with";
}

with ({ inner: 2 }) {
	const inner = 1;
	if (inner === 1) result.inner = "inner";
	else result.inner = "with";
}

with ({
	Number: function () {
		return 2;
	},
	RegExp: function () {
		return function () {};
	}
}) {
	if (Number("1") === 1) result.numberCall = "global";
	else result.numberCall = "with";
	if (typeof new RegExp("a") === "object") result.regExp = "global";
	else result.regExp = "with";
}

with ({}) {
	if (typeof require !== "function") require("./missing");
	if (typeof require.resolve !== "function") require("./missing-resolve");
	result.required = require("./dep");
}

if (undefined === "with") require("./fail");
else result.after = "after";

module.exports = result;
