import fs from 'node:fs';
import path from 'node:path';

export default {
  findBundle(index, options) {
    const { path: outputPath } = options.output;
    const bundles = fs
      .readdirSync(outputPath, { recursive: true, withFileTypes: true })
      .filter((entry) => entry.isFile())
      .map((entry) =>
        path
          .relative(outputPath, path.join(entry.parentPath, entry.name))
          .split(path.sep)
          .join('/'),
      )
      .filter((file) => file.startsWith(`bundle${index}.`) && file.endsWith('.js'));
    expect(bundles).toHaveLength(1);
    return `./${bundles[0]}`;
  },
};
