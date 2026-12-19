import { useFrontmatter, useHead } from '@rspress/core/runtime';
import { useEffect, useRef } from 'react';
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

function Barrel({ inner = false }: { inner?: boolean }) {
  return (
    <pre>
      <code>
        <span data-filename>{inner ? '// paths.ts' : '// icons.ts'}</span>
        {'\n'}
        <span>
          <b>export</b> {'{ '}
          {inner ? 'Star' : 'Cloud'}
          {' }'} <b>from</b> <i>{inner ? "'./star'" : "'./cloud'"}</i>
        </span>
        {'\n'}
        <b>export</b> <strong data-star>*</strong> <b>from</b>{' '}
        <i data-path>{inner ? "'./bolt'" : "'./paths'"}</i>
        {'\n'}
        <span>
          <b>export</b> {'{ '}
          {inner ? 'Heart' : 'Moon'}
          {' }'} <b>from</b> <i>{inner ? "'./heart'" : "'./moon'"}</i>
        </span>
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
      <div ref={stage}>
        <canvas aria-hidden="true" />
        <Entry />
        <Barrel />
        <Barrel inner />
        <Definition />
      </div>
    </main>
  );
}
