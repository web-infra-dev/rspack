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
    expect(emitted).toEqual([
      'Button.js',
      'button.module.js',
      'button_module.css',
      'reset.css',
    ]);

    const buttonJs = fs.readFileSync(path.join(dist, 'Button.js'), 'utf-8');
    const buttonModuleJs = fs.readFileSync(
      path.join(dist, 'button.module.js'),
      'utf-8',
    );
    const buttonModuleCss = fs.readFileSync(
      path.join(dist, 'button_module.css'),
      'utf-8',
    );

    expect(buttonJs).toContain('import "./reset.css";');
    expect(buttonJs).toContain('./button.module.js');
    expect(buttonJs).not.toContain('./button_module.css');
    expect(buttonJs).not.toContain('__webpack_require__');
    expect(buttonModuleJs).toContain('import "./button_module.css";');
    expect(buttonModuleJs).toContain('export default ');
    expect(buttonModuleJs).not.toContain('__webpack_require__');

    const context = vm.createContext({});
    const evaluatedCss = [];
    const cache = new Map();

    const loadModule = async (filePath) => {
      if (cache.has(filePath)) {
        return cache.get(filePath);
      }
      if (filePath.endsWith('.css')) {
        const mod = new vm.SyntheticModule(
          [],
          () => {
            evaluatedCss.push(path.relative(dist, filePath).replaceAll('\\', '/'));
          },
          { context },
        );
        cache.set(filePath, mod);
        return mod;
      }
      const code = fs.readFileSync(filePath, 'utf-8');
      const mod = new vm.SourceTextModule(code, {
        identifier: filePath,
        url: pathToFileURL(filePath).href,
        context,
      });
      cache.set(filePath, mod);
      return mod;
    };

    const entryMod = await loadModule(path.join(dist, 'Button.js'));
    await entryMod.link(async (specifier, referencingModule) => {
      const target = path.resolve(
        path.dirname(referencingModule.identifier),
        specifier,
      );
      return loadModule(target);
    });
    await entryMod.evaluate();

    expect(evaluatedCss).toEqual(['reset.css', 'button_module.css']);
    const classNames = entryMod.namespace.Button().split(' ');
    expect(classNames).toHaveLength(2);
    expect(buttonModuleCss).toContain(`.${classNames[0]}`);
    expect(buttonModuleCss).toContain(`.${classNames[1]}`);
  },
};
