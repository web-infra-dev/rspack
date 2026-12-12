import "./style.css";

const getStyles = () =>
	Array.from(document.getElementsByTagName("style"), (s) => s.textContent);

it("should minify CSS injected by exportType style including @import and runtimePublicPath", () => {
	const styles = getStyles();
	const combined = styles.join("\n");

	expect(combined).toContain(
		".a{color:red;background:url(https://test.cases/runtime/assets/image.svg);margin:10px}"
	);
	expect(combined).toContain(
		".imported{background:url(https://test.cases/runtime/assets/image.svg);padding:4px}"
	);
	expect(combined).toContain(
		"@layer components{.conditional{color:#00f;background:url(https://test.cases/runtime/assets/image.svg)}}"
	);
	expect(combined).not.toContain(".empty");
	expect(combined).not.toContain("__RSPACK_PLUGIN_CSS_");
});
