import fs from "node:fs";
import path from "node:path";

const calls = [];

export default {
	findBundle: function () {
		return ["a.js", "b.js"];
	},
	moduleScope(scope, _, options) {
		scope.fetch = Object.assign(
			resource =>
				new Promise((resolve, reject) => {
					calls.push(resource);
					fs.readFile(
						path.join(options.output.path, path.basename(resource)),
						(err, data) => {
							if (err) {
								reject(err);
								return;
							}
							resolve(
								// eslint-disable-next-line n/no-unsupported-features/node-builtins
								new Response(data, {
									headers: { "Content-Type": "application/wasm" }
								})
							);
						}
					);
				}),
			{ calls }
		);
	}
};
