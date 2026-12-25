import { usePage } from '@inertiajs/react';

import type { SharedProps } from '@/types/shared';
import type { LinkChoiceWord } from '@/types/workstations';

/**
 * Link to (ADR-0009): Automatic (the person's rules decide), each of their Workstations by name,
 * or Don't link. `automatic` names what the rules give, when it is known: a name, or `null` for
 * Don't link.
 */
export default function LinkToSelect({
    value,
    onChange,
    automatic,
    name,
    className,
    disabled,
}: {
    value: LinkChoiceWord;
    onChange: (value: LinkChoiceWord) => void;
    automatic?: string | null;
    name?: string;
    className?: string;
    disabled?: boolean;
}) {
    const workstations = usePage<SharedProps>().props.workstations ?? [];
    const auto = automatic === undefined ? 'Automatic' : `Automatic: ${automatic === null ? "Don't link" : automatic}`;

    return (
        <select
            name={name}
            aria-label="Link to"
            title="Which of your Workstations links the Box"
            value={value}
            onChange={(event) => onChange(event.target.value as LinkChoiceWord)}
            className={className}
            disabled={disabled}
        >
            <option value="auto">{auto}</option>
            {workstations.map((workstation) => (
                <option key={workstation.id} value={workstation.id}>
                    {workstation.name}
                </option>
            ))}
            <option value="none">Don&rsquo;t link</option>
        </select>
    );
}
