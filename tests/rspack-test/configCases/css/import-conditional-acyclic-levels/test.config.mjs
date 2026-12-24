// The root and two stylesheets on each of 10 levels: every path to a sheet
// has the same chain of conditions, so each is built once.
const CSS_MODULES = 21;

export default {
	findBundle(i) {
		return [`bundle${i}-main.js`];
	},
	validate(stats) {
		for (const child of stats.stats) {
			const cssModules = Array.from(child.compilation.modules).filter(
				module => module.type && module.type.startsWith("css")
			);
			expect(cssModules).toHaveLength(CSS_MODULES);
			for (const module of cssModules) {
				expect(module.identifier()).not.toContain("|target=");
			}
		}
	}
};
