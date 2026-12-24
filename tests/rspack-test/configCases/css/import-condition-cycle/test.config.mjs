import path from "node:path";

export default {
  validate(stats) {
    const children = stats.stats ?? [stats];
    for (const child of children) {
      const modules = Array.from(child.compilation.modules);
      const byBasename = name =>
        modules.filter(module => path.basename(module.resource ?? "") === name);

      const selfCycle = byBasename("self-cycle.css");
      expect(selfCycle).toHaveLength(1);
      expect(selfCycle[0].identifier()).not.toContain("|css-render-conditions|");

      const cycleA = byBasename("cycle-a.css");
      expect(cycleA).toHaveLength(1);
      expect(cycleA[0].identifier()).not.toContain("|css-render-conditions|");

      const cycleB = byBasename("cycle-b.css");
      expect(cycleB).toHaveLength(1);
      expect(cycleB[0].identifier()).toContain(
        "|css-render-conditions|conditions=1|0:|0:|5:print"
      );

      const nestedA = byBasename("nested-a.css");
      expect(nestedA).toHaveLength(1);
      expect(nestedA[0].identifier()).toContain(
        "|css-render-conditions|conditions=1|0:|0:|6:screen"
      );

      const nestedB = byBasename("nested-b.css");
      expect(nestedB).toHaveLength(1);
      expect(nestedB[0].identifier()).toContain(
        "|css-render-conditions|conditions=2|0:|0:|6:screen|11:<anonymous>|0:|0:"
      );

      const loaded = byBasename("loaded.css");
      expect(loaded).toHaveLength(2);
      expect(
        loaded.some(
          module =>
            module.identifier().includes("wrapper-loader.js") &&
            !module.identifier().includes("|css-render-conditions|")
        )
      ).toBe(true);
      expect(
        loaded.some(
          module =>
            !module.identifier().includes("wrapper-loader.js") &&
            module
              .identifier()
              .includes("|css-render-conditions|conditions=1|0:|0:|5:print")
        )
      ).toBe(true);

      const loop = byBasename("loop.css");
      expect(loop).toHaveLength(1);
      expect(loop[0].identifier()).toContain("loop-loader.js");
      expect(loop[0].identifier()).not.toContain("|css-render-conditions|");
    }
  }
};
