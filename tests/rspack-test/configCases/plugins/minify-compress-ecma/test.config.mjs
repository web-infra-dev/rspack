/** @type {import("../../../..").TConfigCaseConfig} */
export default {
	findBundle(i) {
		if (i === 5) return ["runner.js"];
		return [];
	}
};
