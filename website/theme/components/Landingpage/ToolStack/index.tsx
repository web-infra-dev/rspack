import { useLang } from '@rspress/core/runtime';
import { containerStyle } from '@rstackjs/doc-ui/section-style';
import { ToolStack as BaseToolStack } from '@rstackjs/doc-ui/tool-stack';
import type React from 'react';
import { memo } from 'react';

const ToolStack: React.FC = memo(() => {
  const lang = useLang();

  return (
    <section className={containerStyle}>
      <BaseToolStack lang={lang} current="rspack" />
    </section>
  );
});

export default ToolStack;
