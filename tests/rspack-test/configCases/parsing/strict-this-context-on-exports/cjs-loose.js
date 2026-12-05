exports.cjsCall = function () {
	return "cjs";
};

function definedCall() {
	return "defined";
}

Object.defineProperty(exports, "definedCall", {
	enumerable: true,
	get: function () {
		return definedCall;
	}
});
