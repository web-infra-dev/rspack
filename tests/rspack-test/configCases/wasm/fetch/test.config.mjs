import fs from "node:fs";
import url from "node:url";
import path from "node:path";

export default {
	findBundle: function (i, options) {
		switch (i) {
			case 0:
				return ["bundle0.mjs"];
			case 1:
				return [
					...fs.readdirSync(path.join(options.output.path, "chunks"))
						.filter(file => file.endsWith(".async.js"))
						.map(file => `chunks/${file}`),
					"bundle1.js"
				];
		}
	},
	moduleScope(scope, _, options) {
		scope.fetch = resource =>
			new Promise((resolve, reject) => {
				const file = /^file:/i.test(resource)
					? url.fileURLToPath(resource)
					: path.join(options.output.path, path.basename(resource));

				fs.readFile(file, (err, data) => {
					if (err) {
						reject(err);
						return;
					}

					return resolve(
						// eslint-disable-next-line n/no-unsupported-features/node-builtins
						new Response(data, {
							headers: { "Content-Type": "application/wasm" }
						})
					);
				});
			});
	}
};
