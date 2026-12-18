import { useFrontmatter, useHead, useLang } from '@rspress/core/runtime';
import { Link } from '@rspress/core/theme-original';
import { useEffect, useRef, useState } from 'react';
import { chapters, lastScene, number, stops } from './chapters';
import { animate } from './scene';
import styles from './style.module.scss';

function ExternalArrow() {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
    >
      <path d="M3 13 13 3M4 3h9v9" stroke="currentColor" strokeWidth="1.5" />
    </svg>
  );
}

function Source() {
  return (
    <pre className={styles.source} dir="ltr">
      <code>
        <span>
          <b>import</b> * <b>as</b> Icons <b>from</b> <i>'./icons'</i>
        </span>
        {'\n'}
        <span>
          <b>const</b> key = <strong>'Bolt'</strong>
        </span>
        {'\n'}
        <span>
          <em>render</em>(Icons[<strong>key</strong>])
          <u />
        </span>
      </code>
    </pre>
  );
}

function Arrow({ up = false }: { up?: boolean }) {
  return (
    <svg
      viewBox="0 0 24 24"
      width="20"
      height="20"
      aria-hidden="true"
      style={{ transform: up ? 'rotate(180deg)' : undefined }}
    >
      <path
        d="M12 3v17m-7-7 7 7 7-7"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.6"
      />
    </svg>
  );
}

function chime(audio: AudioContext, index: number) {
  const oscillator = audio.createOscillator();
  const volume = audio.createGain();
  const now = audio.currentTime;
  oscillator.frequency.value = [220, 277, 330, 415, 440][index % 5];
  volume.gain.setValueAtTime(0, now);
  volume.gain.linearRampToValueAtTime(0.06, now + 0.025);
  volume.gain.exponentialRampToValueAtTime(0.0001, now + 0.75);
  oscillator.connect(volume).connect(audio.destination);
  oscillator.start();
  oscillator.stop(now + 0.8);
}

export function Release24() {
  const zh = useLang() === 'zh';
  const pages = chapters(zh);
  const { frontmatter } = useFrontmatter();
  useHead({ title: frontmatter.title });
  const [chapter, setChapter] = useState(0);
  const [sound, setSound] = useState(false);
  const audio = useRef<AudioContext | null>(null);
  const notes = useRef<HTMLDialogElement>(null);
  const scroll = useRef<HTMLDivElement>(null);
  const copy = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const particles = useRef<HTMLCanvasElement>(null);
  const intro = chapter === 0;
  const end = chapter === lastScene;
  const releaseNotes = zh ? '发布说明' : 'Release notes';
  const site = zh ? '/zh/' : '/';

  useEffect(() => {
    const dispose = animate(
      scroll.current!,
      copy.current!,
      canvas.current!,
      particles.current!,
      (index) => {
        setChapter(index);
        if (audio.current) chime(audio.current, index);
      },
    );
    return () => {
      dispose();
      void audio.current?.close();
      audio.current = null;
    };
  }, []);

  function toggleSound() {
    if (audio.current) {
      void audio.current.close();
      audio.current = null;
    } else if (window.AudioContext) {
      audio.current = new AudioContext();
      chime(audio.current, chapter);
    }
    setSound(Boolean(audio.current));
  }

  function go(index: number) {
    notes.current?.close();
    const view = scroll.current!;
    view.scrollTo({
      top: ((view.scrollHeight - view.clientHeight) * stops[index]) / lastScene,
      behavior: matchMedia('(prefers-reduced-motion: reduce)').matches
        ? 'instant'
        : 'smooth',
    });
  }

  const step = end
    ? pages[lastScene].title
    : intro
      ? zh
        ? '向下滚动探索'
        : 'Scroll to explore'
      : zh
        ? '下一章'
        : 'Next chapter';

  return (
    <main className={styles.release24} lang={zh ? 'zh-CN' : 'en'}>
      <div
        className={styles.journey}
        ref={scroll}
        tabIndex={0}
        aria-label={pages[0].title}
        onKeyDown={(event) => {
          if (event.key === 'ArrowRight' || event.key === 'ArrowLeft') {
            go(
              Math.min(
                lastScene,
                Math.max(0, chapter + (event.key === 'ArrowRight' ? 1 : -1)),
              ),
            );
          }
        }}
      >
        <div className={styles.stage}>
          <canvas ref={particles} aria-hidden="true" />
          <canvas ref={canvas} aria-hidden="true" />
          <header>
            <a href={site} className={styles.wordmark}>
              <span className={styles.logo}>
                <svg
                  viewBox="0 0 36 36"
                  width="36"
                  height="36"
                  aria-hidden="true"
                >
                  <path fill="#ff7026" d="M18 2 2 21h12L9 34l25-22H21l8-10Z" />
                </svg>
                <img
                  src="https://assets.rspack.rs/rspack/rspack-logo.svg"
                  alt=""
                  width="38"
                  height="38"
                  ref={(image) => {
                    // An SSR image can fail before React attaches onError.
                    if (image?.complete) image.hidden = !image.naturalWidth;
                  }}
                  onError={(event) => {
                    event.currentTarget.hidden = true;
                  }}
                />
              </span>
              Rspack
            </a>
            <div className={styles.tools}>
              <button
                type="button"
                className={styles.wave}
                onClick={toggleSound}
                aria-pressed={sound}
                aria-label={zh ? '音效' : 'Sound'}
              >
                <svg
                  width="22"
                  height="20"
                  viewBox="0 0 22 20"
                  stroke="currentColor"
                  strokeWidth="1.6"
                  strokeLinecap="round"
                  aria-hidden="true"
                >
                  <path d="M2 8v4m4.5-7v10M11 2v16M15.5 6v8M20 8v4" />
                </svg>
                <span>
                  {zh
                    ? sound
                      ? '音效开'
                      : '音效关'
                    : sound
                      ? 'Sound on'
                      : 'Sound off'}
                </span>
              </button>
              <Link
                className={styles.language}
                href={zh ? '/release/2-4' : '/zh/release/2-4'}
                onClick={(event) => {
                  try {
                    localStorage.setItem(
                      'rspress-locale:/',
                      event.currentTarget.hreflang,
                    );
                  } catch {
                    /* Storage may be disabled. */
                  }
                }}
                hrefLang={zh ? 'en' : 'zh'}
              >
                {zh ? 'EN' : '中文'}
              </Link>
              <button
                type="button"
                className={styles.notes}
                aria-haspopup="dialog"
                onClick={() => notes.current?.showModal()}
              >
                {releaseNotes}
                <svg
                  width="16"
                  height="16"
                  viewBox="0 0 16 16"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="1.4"
                  aria-hidden="true"
                >
                  <path d="M1 5h14M1 11h14" />
                </svg>
              </button>
            </div>
          </header>

          <div ref={copy} className={styles.copy} aria-live="polite">
            <div className={styles.kicker}>
              <span aria-hidden="true" />
              {intro || end
                ? pages[0].title
                : `${zh ? '章节' : 'Chapter'} ${number(chapter)}`}
            </div>
            {intro || end ? (
              <>
                <h1>
                  Rspack <span>2.4</span>
                </h1>
                {intro ? (
                  <Source />
                ) : (
                  <a
                    className={styles.notes}
                    href={site + 'guide/start/quick-start'}
                  >
                    {zh ? '开始使用' : 'Get started'} <ExternalArrow />
                  </a>
                )}
              </>
            ) : (
              <>
                <h2>{pages[chapter].title}</h2>
                <p>{pages[chapter].text}</p>
                {chapter === 2 && (
                  <a
                    className={styles.benchmark}
                    href="https://github.com/web-infra-dev/rspack/pull/17069"
                    target="_blank"
                    rel="noreferrer"
                  >
                    1,697 → 39{' '}
                    {zh
                      ? '个模块 · 双图标测试'
                      : 'modules · two-icon benchmark'}{' '}
                    <ExternalArrow />
                  </a>
                )}
              </>
            )}
          </div>

          <footer>
            <button
              type="button"
              className={styles.next}
              onClick={() => go(end ? 0 : chapter + 1)}
            >
              <span>
                <Arrow up={end} />
              </span>
              {step}
            </button>
            <nav aria-label={zh ? '章节导航' : 'Chapters'}>
              <output>{number(chapter)}</output>
              {pages.map((page, index) => (
                <button
                  type="button"
                  key={page.title}
                  onClick={() => go(index)}
                  aria-label={
                    index === lastScene ? (zh ? '结尾' : 'Finale') : page.title
                  }
                  aria-current={chapter === index ? 'step' : undefined}
                >
                  <span />
                </button>
              ))}
              <span>{lastScene}</span>
            </nav>
          </footer>
        </div>
        <div aria-hidden="true" style={{ height: `${lastScene * 115}%` }} />
      </div>
      <dialog
        ref={notes}
        aria-labelledby="notes-title"
        onClick={(event) => {
          if (event.target === notes.current) notes.current.close();
        }}
      >
        <article>
          <div className={styles.dialogHeading}>
            <h2 id="notes-title">
              Rspack 2.4 <span>{releaseNotes}</span>
            </h2>
            <button
              type="button"
              aria-label={zh ? '关闭' : 'Close'}
              onClick={() => notes.current?.close()}
            >
              ×
            </button>
          </div>
          {pages.slice(1, lastScene).map(({ title, text, pr }, index) => (
            <section key={title}>
              <button type="button" onClick={() => go(index + 1)}>
                <span>{number(index + 1)}</span>
                {title} <ExternalArrow />
              </button>
              <p>
                {text}{' '}
                {pr && (
                  <a
                    href={`https://github.com/web-infra-dev/rspack/pull/${pr}`}
                    target="_blank"
                    rel="noreferrer"
                  >
                    #{pr}
                  </a>
                )}
              </p>
            </section>
          ))}
          <section>
            <h3>module.rules[].as</h3>
            <p>
              {zh
                ? '改写后续规则的匹配路径，Loader 仍然读取原始文件。'
                : 'Change the path matched by later rules while loaders keep reading the original file.'}{' '}
              <a
                href="https://github.com/web-infra-dev/rspack/pull/15917"
                target="_blank"
                rel="noreferrer"
              >
                #15917
              </a>
            </p>
          </section>
        </article>
      </dialog>
    </main>
  );
}
