export default function (content) {
	this._module.buildInfo.trail = ["main"];
	this._module.buildInfo.nested = { items: ["main"] };
	return content;
};
