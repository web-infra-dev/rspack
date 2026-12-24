import path from "node:path";

export default {
  validate(stats) {
    for (const child of stats.stats) {
      const modules = Array.from(child.compilation.modules);
      const byBasename = name =>
        modules.filter(module => path.basename(module.resource ?? "") === name);

      const shared = byBasename("shared.module.css");
      expect(shared).toHaveLength(2);
      expect(
        shared.some(module =>
          module.identifier().includes("|css-render-conditions|conditions=1|0:|0:|5:print")
        )
      ).toBe(true);
      expect(
        shared.some(module =>
          module
            .identifier()
            .includes("|css-render-conditions|conditions=1|5:theme|13:display: grid|6:screen")
        )
      ).toBe(true);

      const nested = byBasename("nested.module.css");
      expect(nested).toHaveLength(2);

      const vars = byBasename("vars.module.css");
      expect(vars).toHaveLength(1);
      expect(vars[0].identifier()).toContain(
        "|css-render-conditions|conditions=1|0:|0:|5:print"
      );

      const tokens = byBasename("tokens.js");
      expect(tokens).toHaveLength(1);
      expect(tokens[0].identifier()).not.toContain("|css-render-conditions|");
      expect(tokens[0].identifier()).not.toContain("|css-export-type|");

      const cycleA = byBasename("cycle-a.module.css");
      expect(cycleA).toHaveLength(1);
      expect(cycleA[0].identifier()).not.toContain("|css-render-conditions|");

      const cycleB = byBasename("cycle-b.module.css");
      expect(cycleB).toHaveLength(1);
      expect(cycleB[0].identifier()).toContain(
        "|css-render-conditions|conditions=1|0:|0:|5:print"
      );

      const layerCycleA = byBasename("layer-cycle-a.module.css");
      expect(layerCycleA).toHaveLength(1);
      expect(layerCycleA[0].identifier()).toContain(
        "|css-render-conditions|conditions=1|0:|0:|6:screen"
      );

      const layerCycleB = byBasename("layer-cycle-b.module.css");
      expect(layerCycleB).toHaveLength(1);
      expect(layerCycleB[0].identifier()).toContain(
        "|css-render-conditions|conditions=2|0:|0:|6:screen|11:<anonymous>|0:|0:"
      );
    }
  }
};
