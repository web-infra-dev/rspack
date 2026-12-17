import fs from 'node:fs';
import path from 'node:path';

export default function () {
  const directory = path.join(this.rootContext, 'watched');
  const missing = path.join(this.rootContext, 'optional.txt');
  fs.appendFileSync(path.join(this.rootContext, 'runs.txt'), 'x');
  this.addContextDependency(directory);
  this.addMissingDependency(missing);

  const files = fs
    .readdirSync(directory)
    .sort()
    .map(
      (name) =>
        name + ':' + fs.readFileSync(path.join(directory, name), 'utf8').trim(),
    );
  const optional = fs.existsSync(missing)
    ? fs.readFileSync(missing, 'utf8')
    : 'absent';
  return 'export default ' + JSON.stringify({ files, optional });
}
