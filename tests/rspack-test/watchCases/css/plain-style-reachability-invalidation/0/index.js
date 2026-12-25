import "./parent.css";

const getStyles = () =>
  Array.from(document.getElementsByTagName("style")).map((s) => s.textContent);

it("should invalidate cached style reachability when CSS edges change across rebuilds", () => {
  const hasLeafStyle = getStyles().some(
    (css) => css.includes(".leaf-style") && css.includes("color: indigo"),
  );
  const hasParentJsModule = Object.keys(__webpack_modules__).some((id) =>
    id.includes("parent.css"),
  );

  if (WATCH_STEP === "1") {
    expect(hasLeafStyle).toBe(true);
    expect(hasParentJsModule).toBe(true);
  } else {
    expect(hasLeafStyle).toBe(false);
    expect(hasParentJsModule).toBe(false);
  }
});
