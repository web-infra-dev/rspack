const REUSED = "reused the previous build of `greeter`";

module.exports = {
	checkStats(step, _json, string) {
		return string.includes(REUSED) === (step === "2");
	}
};
