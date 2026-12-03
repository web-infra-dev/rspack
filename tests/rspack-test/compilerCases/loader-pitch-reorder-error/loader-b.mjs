import path from 'node:path';

export default function () {
	return 'module.exports = "normal-by-B";';
}

export function pitch() {
	if (this.resourcePath.endsWith('first.js')) {
		this.addDependency(path.join(import.meta.dirname, 'watched.txt'));
		this.loaders.reverse();
		throw new Error('pitch failure from B');
	}
	if (this.resourcePath.endsWith('reorder-ok.js')) {
		this.loaders.reverse();
		return 'module.exports = "reordered-ok";';
	}
	if (this.resourcePath.endsWith('second.js')) {
		return 'module.exports = "pitched-by-B";';
	}
}
