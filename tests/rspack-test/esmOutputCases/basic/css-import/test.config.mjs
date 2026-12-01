import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import vm from 'node:vm';

export default {
  findBundle: () => [],
  snapshotFileFilter(file) {
    return (
      (file.endsWith('.js') || file.endsWith('.mjs') || file.endsWith('.css')) &&
      !file.includes('runtime.js')
    );
  },
  async validate(_stats, _stderr, options) {
    const config = Array.isArray(options) ? options[0] : options;
    const dist = config.output.path;
    const emitted = fs.readdirSync(dist).sort();
    expect(emitted).toEqual(['main.css', 'main.mjs']);

    const mainMjs = fs.readFileSync(path.join(dist, 'main.mjs'), 'utf-8');
    const mainCss = fs.readFileSync(path.join(dist, 'main.css'), 'utf-8');

    expect(mainMjs).toContain('import "./main.css";');
    expect(mainMjs).not.toContain('__webpack_require__');
    expect(mainCss).toContain('.reset');

    const context = vm.createContext({});
    const evaluatedCss = [];
    const entryMod = new vm.SourceTextModule(mainMjs, {
      identifier: path.join(dist, 'main.mjs'),
      url: pathToFileURL(path.join(dist, 'main.mjs')).href,
      context,
    });

    await entryMod.link(async (specifier, referencingModule) => {
      const target = path.resolve(
        path.dirname(referencingModule.identifier),
        specifier,
      );
      if (target.endsWith('.css')) {
        return new vm.SyntheticModule(
          [],
          () => {
            evaluatedCss.push(path.relative(dist, target).replaceAll('\\', '/'));
          },
          { context },
        );
      }
      throw new Error(`Unexpected import: ${specifier}`);
    });
    await entryMod.evaluate();

    expect(evaluatedCss).toEqual(['main.css']);
    const classNames = entryMod.namespace.Button().split(' ');
    expect(classNames).toHaveLength(2);
    expect(mainCss).toContain(`.${classNames[0]}`);
    expect(mainCss).toContain(`.${classNames[1]}`);
  },
};
