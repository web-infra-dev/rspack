import fs from "node:fs";
import path from "node:path";

export default {
	afterExecute(options) {
		const file = options.resolve.alias["temporary-asset"];
		fs.rmSync(path.dirname(file), { recursive: true });
	}
};
