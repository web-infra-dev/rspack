export function pitch(remainingRequest, previousRequest, data) {
  const { name, pitchReturn, unreachable } = this.getOptions();
  if (unreachable) {
    throw new Error(`${name} pitch stage should not run`);
  }
  data.pitch = {
    name,
    parallel: Boolean(this.parallel),
    remainingLen: remainingRequest ? remainingRequest.split('!').length : 0,
    previousLen: previousRequest ? previousRequest.split('!').length : 0,
  };
  if (pitchReturn !== undefined) {
    return JSON.stringify([
      {
        phase: 'pitch-return',
        name,
        parallel: Boolean(this.parallel),
      },
    ]);
  }
}

export default function (source) {
  const { name, emitResult, pitchReturn, unreachable } = this.getOptions();
  if (unreachable || pitchReturn !== undefined) {
    throw new Error(`${name} normal stage should not run`);
  }
  const entries =
    source && source.trim().startsWith('[') ? JSON.parse(source) : [];
  entries.push({
    phase: 'normal',
    name,
    parallel: Boolean(this.parallel),
    pitchData: this.data?.pitch ?? null,
  });
  if (emitResult) {
    if (this.resourceQuery === '?mixed-1') {
      return `module.exports = { entries: ${JSON.stringify(entries)}, loadSecond: () => import('./fixture?mixed-2') };`;
    }
    return `module.exports = ${JSON.stringify(entries)};`;
  }
  return JSON.stringify(entries);
}
