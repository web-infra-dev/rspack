import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';

function executeCjsWithCssHook(entryFile, dist, requiredCss) {
  const cache = new Map();
  const loadModule = (filePath) => {
    const resolved = path.resolve(filePath);
    if (cache.has(resolved)) {
      return cache.get(resolved).exports;
    }
    if (resolved.endsWith('.css')) {
      requiredCss.push(path.relative(dist, resolved).replaceAll('\\', '/'));
      const mod = { exports: {} };
      cache.set(resolved, mod);
      return mod.exports;
    }
    const mod = { exports: {} };
    cache.set(resolved, mod);
    const code = fs.readFileSync(resolved, 'utf-8');
    const localRequire = (specifier) =>
      loadModule(path.resolve(path.dirname(resolved), specifier));
    const fn = vm.runInNewContext(
      `(function(exports, require, module, __filename, __dirname) {\n${code}\n})`,
      { console },
      { filename: resolved },
    );
    fn(mod.exports, localRequire, mod, resolved, path.dirname(resolved));
    return mod.exports;
  };
  return loadModule(entryFile);
}

export default {
  findBundle: () => [],
  validate(_stats, _stderr, options) {
    const config = Array.isArray(options) ? options[0] : options;
    const dist = config.output.path;
    const emitted = fs.readdirSync(dist).sort();
    expect(emitted).toEqual([
      'Button.cjs',
      'button.module.cjs',
      'button_module.css',
      'reset.css',
    ]);

    const buttonCjs = fs.readFileSync(path.join(dist, 'Button.cjs'), 'utf-8');
    const buttonModuleCjs = fs.readFileSync(
      path.join(dist, 'button.module.cjs'),
      'utf-8',
    );
    const buttonModuleCss = fs.readFileSync(
      path.join(dist, 'button_module.css'),
      'utf-8',
    );

    expect(buttonCjs).toContain('require("./reset.css")');
    expect(buttonCjs).toContain('require("./button.module.cjs")');
    expect(buttonCjs).not.toContain('./button_module.css');

    expect(buttonModuleCjs).toContain('require("./button_module.css");');

    const directStyles = executeCjsWithCssHook(
      path.join(dist, 'button.module.cjs'),
      dist,
      [],
    );
    expect(Object.keys(directStyles).sort()).toEqual(['button', 'primary']);

    const requiredCss = [];
    const entryExports = executeCjsWithCssHook(
      path.join(dist, 'Button.cjs'),
      dist,
      requiredCss,
    );

    expect(requiredCss).toEqual(['reset.css', 'button_module.css']);
    const classNames = entryExports.Button().split(' ');
    expect(classNames).toHaveLength(2);
    expect(buttonModuleCss).toContain(`.${classNames[0]}`);
    expect(buttonModuleCss).toContain(`.${classNames[1]}`);
  },
};
