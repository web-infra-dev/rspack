module.exports = function (source) {
	const transformed = source.replace(/aaa|bbb/g, name => name === "aaa" ? "bbb" : "aaa");
	this.callback(null, transformed, {
		version: 3,
		sources: [this.resourcePath],
		sourcesContent: [source],
		names: [],
		mappings: "AAAA;AACA;AACA"
	});
};
