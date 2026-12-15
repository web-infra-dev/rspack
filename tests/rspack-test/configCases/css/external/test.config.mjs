import fs from "node:fs";

export default {
	findBundle: function (i, options) {
		const chunks = fs.readdirSync(options.output.path)
			.filter(file => file.endsWith(".bundle0.js"));
		return [...chunks, "bundle0.js"];
	}
};
