// Sessions, kept current from `session_up` / `session_down`.
import type { ApiClient } from '../api/client';
import type { SessionDto, WsEvent } from '../api/types';

export class SessionList {
  sessions = $state<SessionDto[]>([]);
  error = $state<string | null>(null);

  async load(api: ApiClient): Promise<void> {
    try {
      this.sessions = await api.sessions();
      this.error = null;
    } catch (error) {
      this.error = error instanceof Error ? error.message : String(error);
    }
  }

  find(id: string | null): SessionDto | null {
    return this.sessions.find((s) => s.id === id) ?? null;
  }

  apply(event: WsEvent): void {
    if (event.type === 'session_up') {
      const index = this.sessions.findIndex((s) => s.id === event.session.id);
      if (index >= 0) this.sessions[index] = event.session;
      else this.sessions.unshift(event.session);
    } else if (event.type === 'session_down') {
      const session = this.sessions.find((s) => s.id === event.session_id);
      if (session) {
        session.live = false;
        session.replayable = false;
        session.ended_at = event.ended_at;
        session.exit_code = event.exit_code;
      }
    }
  }
}
