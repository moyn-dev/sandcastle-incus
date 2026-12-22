import type { Tested } from '@/types/insights';
import type { Agent } from '@/types/stats';

/** How far a task came. A later stage implies the ones before it. */
export type Stage = 'launched' | 'committed' | 'pull_opened' | 'checks_green' | 'merged';

export type TaskSize = 'small' | 'medium' | 'large';

/** What the modes can be compared by. */
export type Dimension = 'effort' | 'agent' | 'model' | 'plan' | 'permission' | 'via' | 'size';

/** The numbers of a set of tasks. `null` is not available, never zero; `*_known` is over how many tasks. */
export interface TaskNumbers {
    tasks: number;
    merged: number;
    /** Of `tested_known`: a test ran after the last edit, `tests_failed` of them failed. */
    tested: number;
    tests_failed: number;
    /** Of `tested`: the record does not show how the run ended. */
    tests_unproven: number;
    tested_known: number;
    /** The time of the tasks that were not merged included. */
    working_seconds_per_merged: number | null;
    working_known: number;
    waiting_seconds: number | null;
    waiting_seconds_per_task: number | null;
    waiting_known: number;
    /** As the working time, over the tasks with a price. */
    cost_usd_per_merged: number | null;
    priced: number;
    interruptions_per_task: number | null;
    interruptions_known: number;
}

export interface TaskGroup extends TaskNumbers {
    label: string;
    /** False for `mixed` and `unknown`. */
    is_value: boolean;
    few: boolean;
}

/** A session with the rules that flagged it. Its title is redacted. */
export interface Reading {
    id: number;
    href: string;
    title: string | null;
    agent: Agent;
    repository: string;
    target_kind: string;
    target_number: number | null;
    /** How far its task came. */
    stage: Stage;
    started_at: string | null;
    flags: (
        | { rule: 'loop'; times: number }
        | { rule: 'untested_finish'; tested: Exclude<Tested, 'passed' | 'ran'> }
        | { rule: 'cache_rebuild'; times: number }
    )[];
}

/** What works, as `task_view::TaskView` gives it. */
export interface TaskView {
    weeks: number;
    week_choices: number[];
    repository: string | null;
    agent: string | null;
    size: string | null;
    compare: Dimension;
    repositories: string[];
    agents: string[];
    sizes: string[];
    numbers: TaskNumbers;
    funnel: {
        stages: { stage: Stage; tasks: number }[];
        /** Tasks whose pull request GitHub told the Kitchen about. */
        from_github: number;
        /** Tasks with a pull request only their sessions tell about. */
        from_sessions: number;
        checks_unknown: number;
    };
    /** Oldest first; `from` is the start of seven days. */
    trend: { from: string; tasks: number; merged: number }[];
    comparison: TaskGroup[];
    /** The groups mix task sizes: the one to compare alone. */
    compare_size: TaskSize | null;
    few_tasks: number;
    small_lines: number;
    medium_lines: number;
    calls: { repository: string; name: string; calls: number; failures: number }[];
    reading: Reading[];
    /** Sessions of Boxes launched for a whole repository, in no number here. */
    repository_sessions: number;
    /** Archives the session index has not read yet, of `archives`. */
    unread: number;
    archives: number;
    /** The numbers, the funnel and the weeks also count tasks of Boxes this admin cannot see. */
    counts_others: boolean;
    /** GitHub did not answer, so some tasks count by their sessions' own record alone. */
    github_failed: boolean;
}
