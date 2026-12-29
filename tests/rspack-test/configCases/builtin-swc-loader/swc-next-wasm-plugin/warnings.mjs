export default [/index\.ts/, /value\.ts/].flatMap((moduleName) => [
	{ moduleName, message: /first SWC Next Wasm plugin/ },
	{ moduleName, message: /second SWC Next Wasm plugin/ },
]);
