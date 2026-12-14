exports.cjsCall = function () {
	return "cjs";
};

exports.cjsThis = require("./cjs-auto").cjsThis;
exports.cjsThis.version = 1;

function definedCall() {
	return "defined";
}

Object.defineProperty(exports, "definedCall", {
	enumerable: true,
	get: function () {
		return definedCall;
	}
});
