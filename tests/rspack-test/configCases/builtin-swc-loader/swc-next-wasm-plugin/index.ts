type Value = number;
const __swcNextPluginMarker: Value = 42;

it('runs the TypeScript transform after the Wasm plugin chain', () => {
	expect(__swcNextPluginMarker).toBe(42);
});
