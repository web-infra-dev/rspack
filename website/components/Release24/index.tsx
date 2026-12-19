import { useFrontmatter, useHead, useLang } from '@rspress/core/runtime';
import { useEffect, useRef } from 'react';
import { barrels, type IconName } from './example';
import { animate, duration } from './scene';
import styles from './style.module.scss';

// Keep the source as text, including the spans that the camera tracks.
function Entry() {
  return (
    <pre>
      <code>
        <span data-prefix>
          <b>import</b> * <b>as</b> Icons <b>from</b>{' '}
        </span>
        <i data-import>'./icons'</i>
        {'\n'}
        <span data-binding>
          <b>const</b> key ={' '}
          <i>
            '<strong data-bolt>Bolt</strong>'
          </i>
        </span>
        {'\n'}
        <span data-call>
          <em>render</em>(
          <span data-read>
            Icons[<em>key</em>]
          </span>
          )
        </span>
      </code>
    </pre>
  );
}

function reexport(name: Exclude<IconName, 'Bolt'>) {
  return (
    <span key={name} data-export>
      {'\n'}
      <span data-line>
        <b>export</b> {'{ '}
        <span data-name>{name}</span>
        {' }'} <b>from</b> <i>{`'./${name.toLowerCase()}'`}</i>
      </span>
      <span data-comparison={`'${name}'`} aria-hidden="true" />
    </span>
  );
}

function Barrel({ file }: { file: (typeof barrels)[number] }) {
  return (
    <pre>
      <code>
        <span data-filename>{`// ${file.name}.ts`}</span>
        {file.before.map(reexport)}
        {'\n'}
        <span data-wildcard>
          <b>export</b> <strong data-star>*</strong> <b>from</b>{' '}
          <i data-path>{`'./${file.target}'`}</i>
        </span>
        {file.after.map(reexport)}
      </code>
    </pre>
  );
}

function Definition() {
  return (
    <pre>
      <code>
        <b>export const</b> <strong data-bolt>Bolt</strong> = () <b>=&gt;</b> (
        {'\n  '}&lt;<em>svg</em> viewBox=<i>"0 0 24 24"</i>&gt;
        {'\n    '}&lt;<em>path</em> d=<i>"M14 2 4 14h7l-1 8 10-12h-7Z"</i> /&gt;
        {'\n  '}&lt;/<em>svg</em>&gt;
        {'\n'})
      </code>
    </pre>
  );
}

function CompactIds() {
  const zh = useLang() === 'zh';
  return (
    <section className={styles.compact}>
      <h2 lang="en">Compact IDs</h2>
      {zh ? (
        <p>
          Rspack 2.4.0 将生产构建的默认 ID 策略从 <code>deterministic</code>{' '}
          改为 <code>compact-hashed</code>。模块和 Chunk 的 ID
          更短，产物也更小。
        </p>
      ) : (
        <p>
          Rspack 2.4.0 switches the default ID strategy for production builds
          from <code>deterministic</code> to <code>compact-hashed</code>.
          Shorter module and chunk IDs make bundles smaller.
        </p>
      )}
    </section>
  );
}

export function Release24() {
  const { frontmatter } = useFrontmatter();
  useHead({ title: frontmatter.title });
  const stage = useRef<HTMLDivElement>(null);
  useEffect(() => animate(stage.current!), []);

  return (
    <main
      className={styles.tour}
      style={{ height: `${(duration + 1) * 100}svh` }}
      aria-label={frontmatter.title}
    >
      <div className="rp-doc" ref={stage} id="release-2-4">
        <canvas aria-hidden="true" />
        <h1 lang="en">Only parse and build the modules you use.</h1>
        <Entry />
        {barrels.map((file) => (
          <Barrel key={file.name} file={file} />
        ))}
        <Definition />
        <CompactIds />
      </div>
    </main>
  );
}
