import { getValue as getRootAValue } from "./root-a";
import { stable } from "./root-shared";

it("should keep runtime-specific concatenation results isolated", () => {
  expect(getRootAValue()).toBe(42);
  expect(stable).toBe(1);

  const rootAGroup = __STATS__.modules.find(module =>
    module.modules?.some(nested => nested.name.endsWith("root-a.js"))
  );
  expect(rootAGroup).toBeDefined();

  const shared = __STATS__.modules.find(module => module.name.endsWith("root-shared.js"));
  expect(shared).toBeDefined();
  // The explanation must describe leaf.js before concatenation changes its chunks.
  const expectedBailout = globalThis.__RSPACK_TEST_RUNTIME_MODE_RSPACK
    ? "Module ./leaf.js is runtime-dependent referenced by these modules: ./root-shared.js"
    : "Module ./leaf.js is not in the same chunk(s) (expected in chunk(s) shared, module is in chunk(s) unnamed chunk(s))";
  expect(shared.optimizationBailout).toEqual(
    expect.arrayContaining([expect.stringContaining(expectedBailout)])
  );
});
