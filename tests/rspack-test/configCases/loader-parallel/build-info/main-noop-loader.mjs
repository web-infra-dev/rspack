export default function (content) {
	// Intentionally skip reading or writing `this._module.buildInfo`.
	this.getOptions().onMain?.();
	return content;
}
