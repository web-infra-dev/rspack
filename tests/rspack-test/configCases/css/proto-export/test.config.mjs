import fs from 'node:fs';
import path from 'node:path';

export default {
  afterExecute(options) {
    const configs = Array.isArray(options) ? options : [options];
    const withComputed = fs.readFileSync(
      path.join(configs[0].output.path, 'bundle0.js'),
      'utf-8',
    );
    expect(withComputed).toMatch(/\["__proto__"\]\s*:/);
    expect(withComputed).not.toMatch(/get\s+__proto__\s*\(\)/);

    const withoutComputed = fs.readFileSync(
      path.join(configs[1].output.path, 'bundle1.js'),
      'utf-8',
    );
    expect(withoutComputed).not.toMatch(/\["__proto__"\]\s*:/);
    expect(withoutComputed).not.toMatch(/get\s+__proto__\s*\(\)/);
    expect(withoutComputed).toContain('Object.defineProperty(');
  },
};
