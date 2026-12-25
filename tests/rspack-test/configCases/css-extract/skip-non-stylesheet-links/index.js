it("should skip reading href attributes on non-stylesheet link tags", async () => {
	const preloadLink = document.createElement("link");
	preloadLink.rel = "preload";
	preloadLink.as = "style";
	preloadLink.setAttribute("href", "https://test.cases/path/a.css");

	let preloadAttrReads = 0;
	const origGetAttribute = preloadLink.getAttribute.bind(preloadLink);
	preloadLink.getAttribute = name => {
		preloadAttrReads++;
		return origGetAttribute(name);
	};
	document.head.appendChild(preloadLink);

	const mod = await import(/* webpackChunkName: "a" */ "./a");
	expect(mod.value).toBe("a");
	expect(preloadAttrReads).toBe(0);

	const stylesheets = Array.from(document.getElementsByTagName("link")).filter(
		link => link.rel === "stylesheet"
	);
	expect(stylesheets.length).toBe(1);
});
