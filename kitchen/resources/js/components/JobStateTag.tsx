import type { JobState } from '@/types/boxes';

const WORDS: Record<JobState, string> = {
    queued: 'waiting',
    running: 'running',
    done: 'done',
    failed: 'failed',
};

const COLORS: Record<JobState, string> = {
    queued: 'text-muted',
    running: 'text-accent',
    done: 'text-ok',
    failed: 'text-bad',
};

export default function JobStateTag({ state }: { state: JobState }) {
    return <strong className={COLORS[state]}>{WORDS[state]}</strong>;
}
