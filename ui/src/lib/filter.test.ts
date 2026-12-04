import { describe, expect, it } from 'vitest';
import { parseFilter } from './filter';

describe('filter language', () => {
  it('parses_keys_and_quoted_text', () => {
    const parsed = parseFilter('method:tools/call tool:query status:denied "free text" more');
    expect(parsed.params).toEqual({
      method: 'tools/call',
      name: 'query',
      status: 'denied',
      q: 'free text more',
    });
    expect(parsed.chips).toEqual([
      { key: 'method', value: 'tools/call' },
      { key: 'name', value: 'query' },
      { key: 'status', value: 'denied' },
      { key: 'text', value: 'free text' },
      { key: 'text', value: 'more' },
    ]);
    expect(parseFilter('tool:"my tool"').params).toEqual({ name: 'my tool' });
  });

  it('unknown_key_becomes_text', () => {
    const parsed = parseFilter('color:blue method:ping');
    expect(parsed.params).toEqual({ method: 'ping', q: 'color:blue' });
    expect(parsed.chips[0]).toEqual({ key: 'text', value: 'color:blue' });
    expect(parseFilter('').params).toEqual({});
    expect(parseFilter('status:').params).toEqual({ q: 'status:' });
  });
});
