import { useFrontmatter, useHead, useLang } from '@rspress/core/runtime';
import { useEffect, useRef } from 'react';
import { useI18nUrl } from '../../theme/i18n';
import { Caption } from './captions';
import { barrels, type IconName } from './example';
import { mount } from './mount';
import styles from './style.module.scss';
import { duration, tourChapters } from './timeline';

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
    <pre data-through={file.name === 'paths' || undefined}>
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

function Demo({ id }: { id: 'disk' | 'loader' }) {
  return (
    <div className={styles.track} data-demo={id}>
      <div className={styles.stage}>
        <Caption id={id} />
        <canvas aria-hidden="true" />
      </div>
    </div>
  );
}

export function Release24() {
  const url = useI18nUrl();
  const zh = useLang() === 'zh';
  const { frontmatter } = useFrontmatter();
  useHead({ title: frontmatter.title });
  const stage = useRef<HTMLDivElement>(null);
  useEffect(() => mount(stage.current!), []);

  return (
    <main className={styles.tour} aria-label={frontmatter.title}>
      <div className="rp-doc" ref={stage} id="release-2-4">
        <nav
          className={styles.controls}
          aria-label={zh ? '阅读选项' : 'Reading options'}
        >
          <a
            data-locale
            href={zh ? '/release/2-4' : '/zh/release/2-4'}
            lang={zh ? 'en' : 'zh'}
          >
            <svg viewBox="0 0 24 24" aria-hidden="true">
              <circle cx="12" cy="12" r="9" />
              <ellipse cx="12" cy="12" rx="4" ry="9" />
              <path d="M3 12h18" />
            </svg>
            {zh ? 'English' : '中文'}
          </a>
          <a data-read-mode href="?view=static">
            <svg viewBox="0 0 24 24" aria-hidden="true">
              <path d="M4 5h16M4 12h16M4 19h10" />
            </svg>
            {zh ? '静态版' : 'Static view'}
          </a>
          <a data-play-mode href="?view=animated">
            <svg viewBox="0 0 24 24" aria-hidden="true">
              <path d="M6 4l13 8-13 8z" />
            </svg>
            {zh ? '动画版' : 'Animated view'}
          </a>
        </nav>
        <div
          className={styles.track}
          style={{ ['--travel' as string]: `${duration * 100}svh` }}
        >
          <div className={styles.stage} data-tour>
            <div className={styles.visual}>
              <canvas aria-hidden="true" />
              <h1 lang="en">
                {/* Rspack logo, CC BY-NC-SA 4.0, via github.com/rstackjs/rstack-design-resources */}
                <img src="/rspack-logo.svg" width="578" height="449" alt="" />
                Rspack V2.4.0
                <svg
                  aria-hidden="true"
                  viewBox="0 0 48 48"
                  className={styles.scrollCue}
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2.4"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                >
                  <path d="m13 12 11 10 11-10" />
                  <path d="m13 24 11 10 11-10" />
                </svg>
              </h1>
              <Entry />
              {barrels.map((file) => (
                <Barrel key={file.name} file={file} />
              ))}
              <Definition />
            </div>
            {tourChapters.map((id) => (
              <Caption key={id} id={id} />
            ))}
          </div>
        </div>
        <Demo id="disk" />
        <Caption id="cache" />
        <Demo id="loader" />
        <Caption id="as" />
        <Caption id="hmr" />
        <footer className={styles.ending} id="end">
          <div className={styles.stage} data-ending>
            <canvas aria-hidden="true" />
          </div>
          <div className={styles.links}>
            <a href={url('/blog/announcing-2-4')}>
              {zh ? '阅读完整发布公告' : 'Read the release notes'}
              <span aria-hidden="true">→</span>
            </a>
            <a href={url('/guide/start/quick-start')}>
              {zh ? '开始使用 Rspack' : 'Get started with Rspack'}
              <span aria-hidden="true">→</span>
            </a>
          </div>
        </footer>
      </div>
    </main>
  );
}
