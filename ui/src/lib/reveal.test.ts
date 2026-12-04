import { describe, expect, it } from 'vitest';
import { countInvisible, revealInvisible, revealString } from './reveal';

describe('revealInvisible', () => {
  it('reveal_invisible_marks_tag_chars', () => {
    const smuggled = 'ok\u{E0041}\u{E0042}!';
    expect(revealString(smuggled)).toBe('ok⟦U+E0041⟧⟦U+E0042⟧!');
    const segments = revealInvisible(smuggled);
    expect(segments.filter((s) => s.invisible)).toHaveLength(2);
    expect(revealString('a​b‮c﻿⁦d\u0007\u0085')).toBe(
      'a⟦U+200B⟧b⟦U+202E⟧c⟦U+FEFF⟧⟦U+2066⟧d⟦U+0007⟧⟦U+0085⟧',
    );
    expect(countInvisible('⁠x⁤')).toBe(2);
  });

  it('reveal_invisible_keeps_newlines', () => {
    expect(revealString('line 1\nline\t2')).toBe('line 1\nline\t2');
    expect(revealInvisible('plain')).toEqual([{ text: 'plain', invisible: false }]);
    expect(revealString('emoji 👍 and é')).toBe('emoji 👍 and é');
  });
});
