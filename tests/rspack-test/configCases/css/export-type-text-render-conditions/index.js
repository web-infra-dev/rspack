import entryCss from "./entry.css";

function getCssText(value) {
  if (EXPORT_TYPE === "css-style-sheet") {
    expect(value).toBeInstanceOf(CSSStyleSheet);
    return value._cssText;
  }
  expect(typeof value).toBe("string");
  return value;
}

it("should preserve own render_conditions for leaf modules without @import", () => {
  expect(getCssText(entryCss)).toMatchFileSnapshotSync(
    `${__SNAPSHOT__}/entry.txt`
  );

  const leafId = Object.keys(__webpack_modules__).find(id =>
    id.includes("leaf.css")
  );
  const anonId = Object.keys(__webpack_modules__).find(id =>
    id.includes("anon.css")
  );
  expect(leafId).toBeDefined();
  expect(anonId).toBeDefined();

  expect(getCssText(__webpack_require__(leafId).default)).toMatchFileSnapshotSync(
    `${__SNAPSHOT__}/leaf.txt`
  );
  expect(getCssText(__webpack_require__(anonId).default)).toMatchFileSnapshotSync(
    `${__SNAPSHOT__}/anon.txt`
  );
});
