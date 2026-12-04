// Renders invisible and control characters visibly (plan §12.1 #3/#4): Unicode tag
// characters, zero-width and bidi controls are how instructions get smuggled past a
// human reviewer. Every text view goes through this.

export interface Segment {
  text: string;
  invisible: boolean;
}

/** True for a code point that must not be rendered as-is. */
export function isInvisible(cp: number): boolean {
  return (
    (cp >= 0xe0000 && cp <= 0xe007f) || // tag characters
    (cp >= 0x200b && cp <= 0x200f) || // zero-width, LRM/RLM
    (cp >= 0x2060 && cp <= 0x2064) || // word joiner, invisible operators
    cp === 0xfeff || // BOM / zero-width no-break space
    (cp >= 0x202a && cp <= 0x202e) || // bidi embeddings and overrides
    (cp >= 0x2066 && cp <= 0x2069) || // bidi isolates
    ((cp <= 0x1f || (cp >= 0x7f && cp <= 0x9f)) && cp !== 0x0a && cp !== 0x09) // C0/C1
  );
}

/** `⟦U+E0041⟧` */
export function marker(cp: number): string {
  return `⟦U+${cp.toString(16).toUpperCase().padStart(4, '0')}⟧`;
}

/** Splits `text` into visible runs and one marker segment per invisible character. */
export function revealInvisible(text: string): Segment[] {
  const segments: Segment[] = [];
  let run = '';
  for (const char of text) {
    const cp = char.codePointAt(0) ?? 0;
    if (isInvisible(cp)) {
      if (run) segments.push({ text: run, invisible: false });
      run = '';
      segments.push({ text: marker(cp), invisible: true });
    } else {
      run += char;
    }
  }
  if (run) segments.push({ text: run, invisible: false });
  return segments;
}

/** The revealed text as one string. */
export function revealString(text: string): string {
  return revealInvisible(text)
    .map((s) => s.text)
    .join('');
}

/** How many invisible characters `text` holds. */
export function countInvisible(text: string): number {
  let n = 0;
  for (const char of text) if (isInvisible(char.codePointAt(0) ?? 0)) n += 1;
  return n;
}
