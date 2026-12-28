const message =
	'Wasm loading type "fetch" is not enabled. EnableWasmLoadingPlugin need to be used to enable this type of wasm loading. This usually happens through the "output.enabledWasmLoadingTypes" option. If you are using a function as entry which sets "wasmLoading", you need to add all potential wasm loading types to "output.enabledWasmLoadingTypes". These types are enabled: async-node';

/** @type {import('@rspack/test-tools').TErrorCaseConfig[]} */
export default [
	{
		description: "should throw when an entry wasmLoading type is not enabled",
		options() {
			return {
				target: "node",
				entry: { main: { import: "./file", wasmLoading: "fetch" } },
				output: { enabledWasmLoadingTypes: ["async-node"] }
			};
		},
		async check({ errors }) {
			expect(errors).toHaveLength(1);
			expect(errors[0].message).toContain(message);
		}
	},
	{
		description:
			"should report when a function entry sets a wasmLoading type that is not enabled",
		options() {
			return {
				target: "node",
				entry: () => ({ main: { import: "./file", wasmLoading: "fetch" } })
			};
		},
		async check({ errors }) {
			expect(errors).toHaveLength(1);
			expect(errors[0].message).toContain(message);
		}
	}
];
