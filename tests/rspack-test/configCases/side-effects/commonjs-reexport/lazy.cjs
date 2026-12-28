exports.lazy = () => require("./payload.cjs").baz();
exports.unusedPlain = () => require("./payload.cjs");
module.exports.load = function () {
	return require("./live.cjs").answer();
};
