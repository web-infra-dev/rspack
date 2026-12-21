/** @type {import('@rspack/test-tools').TErrorCaseConfig} */
export default {
	description: "Reports existing indices in errors and warnings",
	options() {
		return {
			entry: "data:text/javascript,",
			plugins: [
				compiler => {
					compiler.hooks.make.tap("test diagnostic indices", ({ errors, warnings }) => {
						const isBoom = error => error.message.includes("boom");
						for (const diagnostics of [errors, warnings]) {
							expect(0 in diagnostics).toBe(false);

							diagnostics.push(new Error("boom"));

							expect(diagnostics.some(isBoom)).toBe(true);
							expect(0 in diagnostics).toBe(true);
							expect(1 in diagnostics).toBe(false);
							expect(-1 in diagnostics).toBe(false);
							expect("00" in diagnostics).toBe(false);
							expect("length" in diagnostics).toBe(true);

							diagnostics.pop();
							expect(0 in diagnostics).toBe(false);
						}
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
