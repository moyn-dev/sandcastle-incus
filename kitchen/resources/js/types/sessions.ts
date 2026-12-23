/** The agents whose sessions a Box keeps in files (`agent_sessions/native.rs`). */
export type SessionAgent = 'claude' | 'codex' | 'agy';

export const SESSION_AGENTS: Record<SessionAgent, string> = { claude: 'Claude Code', codex: 'Codex', agy: 'agy' };

/** A session's page: Claude Code's without `?agent=`, as before other agents were listed. */
export function sessionHref(base: string, agent: SessionAgent, id: string): string {
    return agent === 'claude' ? `${base}/${id}` : `${base}/${id}?agent=${agent}`;
}

/** One step of a transcript, as `src/actions/transcript.rs` and the other agents' readers give it, redacted. */
export interface TranscriptEntry {
    kind: 'prompt' | 'reply' | 'thinking' | 'tool' | 'result' | 'pull_request' | 'title' | 'cost';
    at: string;
    text: string;
    /** A tool call's tool. */
    name: string;
    /** Pairs a tool call with its result. */
    ref: string;
    error: boolean;
}

/** A session on a Box, as the list shows it. */
export interface ListedSession {
    agent: SessionAgent;
    id: string;
    path: string;
    bytes: number;
    /** Seconds since the epoch. */
    modified: number;
    parent: string | null;
    subagent: boolean;
}

/** One read of a transcript: the entries of the whole records from `from` to `to`. */
export interface Chunk {
    from: number;
    to: number;
    /** The transcript's size when it was read. */
    size: number;
    entries: TranscriptEntry[];
    /** Records too long to show that the read passed over. */
    passed_over: number;
}

/** What Sandcastle says of a Box's Machine. Sessions are read from a running Box only. */
export type BoxState = 'running' | 'stopped' | 'absent' | 'unknown';

export const WHY_NOT_RUNNING: Record<Exclude<BoxState, 'running'>, string> = {
    stopped: 'The Box is stopped. Its sessions are read from a running Box.',
    absent: 'The Box is not on Sandcastle.',
    unknown: 'Sandcastle did not answer, so the Kitchen cannot tell whether the Box runs.',
};

/** One part of an archived transcript: bytes of the file for Claude Code and Codex, steps for agy, entries for T3. */
export interface TranscriptPart extends Chunk {
    /** The transcript ends with this part. */
    done: boolean;
}

/** A moment of a session to show in its transcript, and what of that moment is meant. */
export interface Moment {
    at: string;
    kind?: 'prompt' | 'reply' | 'tool';
}
