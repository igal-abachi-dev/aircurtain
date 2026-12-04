import { render, screen } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { describe, expect, it } from 'vitest';
import { SessionList } from '../stores/sessions.svelte';
import { session } from '../test-data';
import SessionsSidebar from './SessionsSidebar.svelte';

describe('SessionsSidebar', () => {
  it('renders_mode_badge_per_session', () => {
    const sessions = ['dev', 'policy', 'locked', 'monitor'].map((mode, i) =>
      session({ id: `s${i}`, name: `server-${mode}`, policy_mode: mode }),
    );
    const { container } = render(SessionsSidebar, {
      props: { sessions, selected: 's1', dropped: 3 },
    });
    const badges = [...container.querySelectorAll<HTMLElement>('.mode-badge')];
    expect(badges.map((b) => b.dataset.mode)).toEqual(['dev', 'policy', 'locked', 'monitor']);
    expect(badges[0]?.className).toContain('amber');
    expect(badges[1]?.className).not.toContain('amber');
    expect(screen.getByText('server-policy').closest('a')?.getAttribute('aria-current')).toBe(
      'page',
    );
    expect(screen.getByText('server-dev').closest('a')?.getAttribute('href')).toBe('#/sessions/s0');
    expect(container.querySelector('.dropped-count')?.textContent).toBe('3');
    expect(container.textContent).toContain('stdio → stdio · legacy 2025-11-25');
  });

  it('live_dot_updates_on_session_down', () => {
    const list = new SessionList();
    list.sessions = [session({ id: 'a' })];
    const { container } = render(SessionsSidebar, { props: { sessions: list.sessions } });
    const dot = () => container.querySelector('.live-dot')?.getAttribute('aria-label');
    expect(dot()).toBe('live');
    list.apply({ type: 'session_down', session_id: 'a', ended_at: 5, exit_code: 0 });
    flushSync();
    expect(dot()).toBe('ended');
  });

  it('shows invisible characters in names', () => {
    render(SessionsSidebar, { props: { sessions: [session({ name: 'git​hub' })] } });
    expect(screen.getByText('⟦U+200B⟧')).toBeTruthy();
  });
});
