export function pitch(remainingRequest, previousRequest, data) {
	const { name, pitchReturn } = this.getOptions();
	data.pitch = {
		name,
		parallel: Boolean(this.parallel),
		remainingLen: remainingRequest ? remainingRequest.split('!').length : 0,
		previousLen: previousRequest ? previousRequest.split('!').length : 0,
	};
	if (pitchReturn !== undefined) {
		return JSON.stringify([
			{
				phase: 'pitch-return',
				name,
				parallel: Boolean(this.parallel),
			},
		]);
	}
}

export default function (source) {
	const { name, emitResult } = this.getOptions();
	const entries =
		source && source.trim().startsWith('[') ? JSON.parse(source) : [];
	entries.push({
		phase: 'normal',
		name,
		parallel: Boolean(this.parallel),
		pitchData: this.data?.pitch ?? null,
	});
	if (emitResult) {
		if (this.resourcePath.endsWith('mixed-1.js')) {
			return `module.exports = { entries: ${JSON.stringify(entries)}, loadSecond: () => import('./mixed-2.js') };`;
		}
		return `module.exports = ${JSON.stringify(entries)};`;
	}
	return JSON.stringify(entries);
}
