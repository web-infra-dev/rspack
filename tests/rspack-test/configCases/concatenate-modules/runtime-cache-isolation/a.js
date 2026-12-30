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
  // The shared module still needs the standalone leaf in runtime b.
  const leaf = __STATS__.modules.find(module => module.name.endsWith("leaf.js"));
  expect(leaf).toBeDefined();
  expect(shared.modules).toBeUndefined();
});
