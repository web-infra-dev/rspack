// Inspect SWC's sources before devtool rewrites them for the emitted map.
export default function (_code, map) {
	return "export default " + JSON.stringify({
		resource: this.resourcePath,
		sources: map.sources
	});
}
