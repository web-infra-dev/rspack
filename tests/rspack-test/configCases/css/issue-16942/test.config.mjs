import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

export default {
  findBundle(i) {
    return i === 0
      ? ['verify.js', 'cjs-css.js', 'eval-css.js']
      : ['verify-exports-only.js'];
  },
  afterExecute(options) {
    const linkOutputPath = options[0].output.path;
    expect(existsSync(join(linkOutputPath, 'main.js'))).toBe(false);

    const mainCss = readFileSync(join(linkOutputPath, 'main.css'), 'utf8');
    expect(mainCss).toContain('background-color: blue');
    expect(mainCss).toContain('color: red');
    expect(mainCss.indexOf('background-color: blue')).toBeLessThan(
      mainCss.indexOf('color: red'),
    );

    const entryModuleCss = readFileSync(
      join(linkOutputPath, 'entry-module.css'),
      'utf8',
    );
    expect(entryModuleCss).toContain('background-color: blue');
    expect(entryModuleCss).toContain('color: red');
    expect(entryModuleCss.indexOf('background-color: blue')).toBeLessThan(
      entryModuleCss.indexOf('color: red'),
    );

    const cjsCss = readFileSync(join(linkOutputPath, 'cjs-css.css'), 'utf8');
    expect(cjsCss).toContain('color: green');
    expect(cjsCss).toContain('color: orange');
    expect(cjsCss.indexOf('color: green')).toBeLessThan(
      cjsCss.indexOf('color: orange'),
    );

    const evalCss = readFileSync(join(linkOutputPath, 'eval-css.css'), 'utf8');
    expect(evalCss).toContain('background-color: blue');
    expect(evalCss).toContain('color: purple');
    expect(evalCss.indexOf('background-color: blue')).toBeLessThan(
      evalCss.indexOf('color: purple'),
    );

    const exportsOnlyOutputPath = options[1].output.path;
    expect(existsSync(join(exportsOnlyOutputPath, 'exports-only.css'))).toBe(
      false,
    );
  },
};
