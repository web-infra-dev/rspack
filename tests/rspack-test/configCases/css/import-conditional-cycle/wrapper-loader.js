module.exports = function wrapperLoader(source) {
	return `@import "./loaded-loop.css" screen;\n.wrapped { color: lime; }\n`;
};
