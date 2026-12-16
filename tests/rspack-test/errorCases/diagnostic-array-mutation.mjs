/** @type {import('@rspack/test-tools').TErrorCaseConfig} */
export default {
	description: "Keeps diagnostic indices live while some() is running",
	options() {
		return {
			entry: "data:text/javascript,",
			plugins: [
				compiler => {
					compiler.hooks.make.tap("mutate diagnostics", ({ errors, warnings }) => {
						warnings.push(new Error("first"));
						errors.push(new Error("interleaved"));
						warnings.push(new Error("last"));
						expect(warnings[1].message).toContain("last");

						errors.pop();
						expect(warnings[1].message).toContain("last");

						const found = warnings.some((warning, index) => {
							if (index === 0) {
								warnings[1] = new Error("replaced");
							}
							return warning.message.includes("replaced");
						});
						expect(found).toBe(true);
						warnings.splice(0);
					});
				}
			]
		};
	},
	async check({ errors, warnings }) {
		expect(errors).toEqual([]);
		expect(warnings).toEqual([]);
	}
};
