import fs from 'node:fs';
import path from 'node:path';

export default {
  findBundle: () => [],
  validate(_stats, _stderr, options) {
    const configs = Array.isArray(options) ? options : [options];
    const dist = configs[0].output.path;

    const rootCss = fs.readFileSync(path.join(dist, 'root.css'), 'utf-8');
    expect(rootCss).toContain('.auto {\n  background: url("./images/logo.svg");\n}');
    expect(rootCss).toContain(
      '.fixed {\n  background: url("https://cdn.example.com/images/logo.svg");\n}',
    );
    expect(rootCss).toContain(
      '.asset-auto {\n  background: url("./images/logo.svg");\n}',
    );
    expect(rootCss).toContain('.inline {\n  background: url("data:image/svg+xml;');

    const rootJs = fs.readFileSync(path.join(dist, 'root.mjs'), 'utf-8');
    expect(rootJs).toContain('import "./root.css";');
    expect(rootJs).toContain('url(\\"./images/logo.svg\\")');

    const nestedCss = fs.readFileSync(path.join(dist, 'css/nested.css'), 'utf-8');
    expect(nestedCss).toContain(
      '.auto {\n  background: url("../images/logo.svg");\n}',
    );
    expect(nestedCss).toContain(
      '.asset-auto {\n  background: url("../images/logo.svg");\n}',
    );

    const explicitCss = fs.readFileSync(
      path.join(dist, 'explicit.css'),
      'utf-8',
    );
    expect(explicitCss).toContain(
      '.auto {\n  background: url("/images/logo.svg");\n}',
    );
    expect(explicitCss).toContain(
      '.asset-auto {\n  background: url("./images/logo.svg");\n}',
    );
  },
};
