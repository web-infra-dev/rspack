import { value } from './value.ts';
const __swcNextPluginMarker: number = value;

it('runs the TypeScript transform after the Wasm plugin chain', () => {
	expect(__swcNextPluginMarker).toBe(42);
});
