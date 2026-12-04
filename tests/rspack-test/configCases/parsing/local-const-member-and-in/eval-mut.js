const MutNs = require("./mut-ns");

function readViaDirectEval() {
	const key = "a";
	function inner() {
		eval('var key = "b"');
		return MutNs[key];
	}
	return inner();
}

module.exports = { readViaDirectEval };
