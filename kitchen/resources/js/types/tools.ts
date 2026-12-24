import type { ChangePreview, Knowledge } from './changes';
import type { ListedBox, OlderAgent, T3Versions } from './lists';

/** `GET /tools`, `/api/cli/tools` and MCP's `tool_versions` (#576): one shape for all three. */
export interface ToolsOverview {
    scope: 'mine' | 'others';
    /** The tools of the Box image's mise.toml, then the skill packs, in that order. */
    tools: ToolRow[];
    /** The person's own, then others' (with `others`), each in the Dashboard's order; each Box's `cells` follow the order of `tools`. */
    boxes: BoxTools[];
    /** Every model a shown Box's T3 says waits for a newer agent CLI. */
    waiting: WaitingModel[];
    /** The tools each shown Box's newest Launch tried to move and that stayed at their old version. */
    failed_updates: FailedUpdate[];
    image: BoxImage;
    /** Each build of the Box image and of the shown Boxes' Repository images, newest first. */
    image_history: ImageHistory;
    /** As the relaunch preview says it. */
    upstream: ChangePreview['upstream'];
    /** Every lookup whose last ask failed, each named by its source. */
    failures: LookupState[];
    /** When `sc ls` last answered: the Boxes' states are as of then. */
    states_as_of: string | null;
    sandcastle_error: string | null;
    /** Others' Boxes in repositories GitHub did not answer for are not shown. */
    github_error: string | null;
}

export type ToolKind = 'tool' | 'pack';

export interface ToolRow {
    /** mise's name for a tool, `pack:<name>` for a pack. */
    key: string;
    kind: ToolKind;
    label: string;
    /** What mise.toml asks for (`latest`, `24`); `null` for a pack. */
    spec: string | null;
    newest: NewestRelease;
    /** `null` for a tool this Kitchen knows nowhere to look up. */
    lookup: LookupState | null;
    image: ImageVersion;
    /** Over the Boxes shown: the person's own, and with `others` the others' too. */
    counts: Counts;
}

export interface NewestRelease {
    /** The newest stable release, or a skill set's branch head (short). */
    version: string | null;
    date: string | null;
    /** `released`: the publisher's date; `found`: when the Kitchen first found it listed. */
    date_kind: 'released' | 'found' | null;
    url: string | null;
    unknown_why: string | null;
}

export interface ImageVersion {
    version: string | null;
    /** Why `version` is `null`. */
    note: string | null;
}

export interface Counts {
    behind: number;
    up_to_date: number;
    /** Behind in the state a stopped, silent or unread Box last said. */
    last_known_behind: number;
    /** The newest is installed, but the running T3 still uses an older one: a T3 restart is enough. */
    restart_t3: number;
    /** The same in the state a stopped, silent or unread Box last said. */
    last_known_restart_t3: number;
    /** Not on the Box, and a relaunch would install it. */
    not_installed: number;
    last_known_not_installed: number;
    /** A pack the Box or its repository turned off. */
    off: number;
    unknown: number;
    /** A pack for no agent CLI the Box has. */
    absent: number;
}

/** A Box's Dashboard row, so the page can show its buttons and the relaunch sheet, with its tools. */
export interface BoxTools extends ListedBox {
    /** `owner/name`. */
    repository: string;
    known: Knowledge;
    can_reach: boolean;
    /** As the Dashboard's relaunch sheet reads it; `null` when the Box never said. */
    t3: (T3Versions & { agents: OlderAgent[] }) | null;
    cells: Cell[];
    /** How many tools and packs are behind: a relaunch installs them. */
    behind: number;
    /** How many tools are installed at the newest, but the running T3 still uses an older one. */
    restart_t3: number;
    /** How many tools and packs are missing that a relaunch would install. */
    not_installed: number;
    /** `null`: the Box's state is from before the Kitchen asked. */
    waiting_models: WaitingProvider[] | null;
}

/**
 * `behind`: a relaunch installs the newest; `restart_t3`: it is installed, the running T3 still uses an older one;
 * `not_installed`: missing, and a relaunch installs it; `off`: a pack turned off; `absent`: a pack for no agent CLI here.
 */
export type CellStatus = 'up_to_date' | 'behind' | 'restart_t3' | 'not_installed' | 'off' | 'unknown' | 'absent';

export interface Cell {
    key: string;
    version: string | null;
    status: CellStatus;
    /** The older version the running T3 still uses: T3 itself, or the agent CLI it keeps. */
    runs: string | null;
}

export interface WaitingProvider {
    /** The T3 cache file's name, such as `codex`. */
    provider: string;
    version: string | null;
    /** When T3 last checked: it writes the file when it starts or on Refresh. */
    checked_at: string | null;
    models: { slug: string; name: string; min_version: string }[];
}

export interface WaitingModel {
    box_id: string;
    machine: string;
    provider: string;
    slug: string;
    model: string;
    needs: string;
    /** The version T3 found when it last checked. */
    has: string | null;
    /** The version mise has installed now. */
    installed: string | null;
    checked_at: string | null;
    /** The installed version would do: T3 only has to start again or Refresh. */
    installed_suffices: boolean;
}

/** A tool a Box's newest Launch tried to move that stayed where it was, from the Launch's `!!` lines (#576). */
export interface FailedUpdate {
    box_id: string;
    machine: string;
    label: string;
    /** mise's name. */
    tool: string;
    /** `null`: no release was known. */
    wanted: string | null;
    /** `box.sh`'s words. */
    why: string;
    /** `null`: the tool is not on the Box. */
    keeps: string | null;
    job: number;
    ended_at: string;
}

export interface BoxImage {
    /** `KITCHEN_BOX_IMAGE`, such as `kitchen-box-latest`. */
    alias: string;
    /** The build it names: `kitchen-box-<UTC time>`. */
    build: string | null;
    fingerprint: string | null;
    built_at: string | null;
    /** By mise name; `null`: not recorded for this build. */
    tools: Record<string, string> | null;
    read_at: string | null;
    failed_at: string | null;
    error: string | null;
}

/** One lookup of the background refresh: its source, when it was last asked and last answered, and why its last ask failed. */
export interface LookupState {
    /** Such as `GitHub releases of openai/codex`, `npm registry (t3)`, `Node's release index`. */
    source: string;
    checked_at: string | null;
    /** `null` when it never answered, or last answered before the Kitchen noted it. */
    answered_at: string | null;
    error: string | null;
}

/** The image history (#576, part 4). */
export interface ImageHistory {
    box_image: ImageBuild[];
    repositories: { repository: string; builds: ImageBuild[] }[];
    read_at: string | null;
}

export interface ImageBuild {
    alias: string;
    fingerprint: string;
    built_at: string;
    /** A Launch creates a new Box from this build now. */
    in_use: boolean;
    gone_at: string | null;
    /** Whether its tool versions were recorded: a build from before #576 has none. */
    recorded: boolean;
    /** What moved since `since`, old to new; empty when either build is unrecorded. */
    moves: ImageMove[];
    since: string | null;
}

export interface ImageMove {
    key: string;
    label: string;
    from: string | null;
    to: string | null;
    /** Newest first, at most five. */
    releases: { version: string; url: string; published_at: string | null; notes: string }[];
    releases_total: number;
}
