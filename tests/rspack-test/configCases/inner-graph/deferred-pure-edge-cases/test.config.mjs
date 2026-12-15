import fs from 'node:fs';
import path from 'node:path';

export default {
  validate({ stats: [stats] }) {
    const output = fs.readFileSync(
      path.join(stats.compilation.outputOptions.path, 'main.js'),
      'utf8',
    );

    expect(output).not.toContain('direct-simple-marker');
    expect(output).not.toContain('direct-alias-marker');
    expect(output).not.toContain('default-alias-marker');
    expect(output).not.toContain('reexport-alias-marker');
    expect(output).not.toContain('star-reexport-marker');
    expect(output).toContain('all-pure-a-marker');
    expect(output).toContain('all-pure-b-marker');
    expect(output).toContain('mixed-pure-a-marker');
    expect(output).toContain('mixed-impure-b-marker');
  },
};
