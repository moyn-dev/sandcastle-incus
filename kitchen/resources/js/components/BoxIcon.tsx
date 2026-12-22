const icons = {
    issue: (
        <>
            <circle cx="12" cy="12" r="8.5" />
            <circle cx="12" cy="12" r="1.5" />
        </>
    ),
    pull: (
        <>
            <circle cx="6.5" cy="6" r="2.5" />
            <circle cx="6.5" cy="18" r="2.5" />
            <circle cx="17.5" cy="18" r="2.5" />
            <path d="M6.5 8.5v7M17.5 15.5V9a3 3 0 0 0-3-3H11" />
        </>
    ),
    check: <path d="m5 12.5 4.5 4.5L19 7.5" />,
    term: (
        <>
            <rect x="3" y="4" width="18" height="16" rx="2.5" />
            <path d="m7 9 3 3-3 3M12.5 15H17" />
        </>
    ),
    connect: (
        <>
            <rect x="4.5" y="4.5" width="15" height="11" rx="1.5" />
            <path d="M2.5 19.5h19M8.5 8l2 2-2 2M12.5 12H15" />
        </>
    ),
    herdr: (
        <>
            <rect x="3.5" y="3.5" width="13" height="13" rx="2" />
            <path d="M10 7v6M7 10h6M7.5 20.5h11a2 2 0 0 0 2-2v-11" />
        </>
    ),
    sess: (
        <>
            <path d="M4 5h16v11H9l-5 4z" />
            <path d="M8 9h8M8 12.5h5" />
        </>
    ),
    link: (
        <>
            <rect x="3.5" y="3.5" width="7" height="7" rx="1.2" />
            <rect x="13.5" y="3.5" width="7" height="7" rx="1.2" />
            <rect x="3.5" y="13.5" width="7" height="7" rx="1.2" />
            <path d="M14 14h2.5v2.5M20.5 14v.01M14 20.5h.01M17.5 18v2.5h3V17" />
        </>
    ),
    open: (
        <>
            <path d="M13.5 4.5h6v6M19.5 4.5 11 13" />
            <path d="M17 14v4.5a1.5 1.5 0 0 1-1.5 1.5h-10A1.5 1.5 0 0 1 4 18.5v-10A1.5 1.5 0 0 1 5.5 7H10" />
        </>
    ),
    stop: (
        <>
            <rect x="6" y="6" width="12" height="12" rx="2" />
        </>
    ),
    start: (
        <>
            <path d="M8 5.5v13l10.5-6.5z" />
        </>
    ),
    del: (
        <>
            <path d="M4 7h16M10 11v6M14 11v6M6 7l1 12.5A1.5 1.5 0 0 0 8.5 21h7a1.5 1.5 0 0 0 1.5-1.5L18 7M9 7V4.5h6V7" />
        </>
    ),
    phone: (
        <>
            <rect x="6.5" y="2.5" width="11" height="19" rx="2.5" />
            <path d="M11 18.5h2" />
        </>
    ),
    laptop: (
        <>
            <rect x="4.5" y="5" width="15" height="10.5" rx="1.5" />
            <path d="M2.5 19h19" />
        </>
    ),
    thread: (
        <>
            <circle cx="12" cy="12" r="8.5" />
            <path d="M12 7.5V12l3 2" />
        </>
    ),
    x: (
        <>
            <path d="M6 6l12 12M18 6 6 18" />
        </>
    ),
    devices: (
        <>
            <rect x="2.5" y="5" width="13" height="10" rx="1.5" />
            <rect x="16.5" y="9" width="5.5" height="10.5" rx="1.3" />
            <path d="M5 19h8" />
        </>
    ),
};

export default function BoxIcon({ name }: { name: keyof typeof icons }) {
    return (
        <svg
            aria-hidden="true"
            width="18"
            height="18"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.8"
            strokeLinecap="round"
            strokeLinejoin="round"
        >
            {icons[name]}
        </svg>
    );
}

export const iconButton =
    'relative inline-flex size-8 shrink-0 items-center justify-center rounded-lg border border-border bg-card p-0 text-fg no-underline hover:border-accent hover:text-accent focus-visible:outline-2 focus-visible:outline-accent disabled:cursor-not-allowed disabled:opacity-40';
