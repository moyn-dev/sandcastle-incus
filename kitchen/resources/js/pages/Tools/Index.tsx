import AppLayout from '@/layouts/AppLayout';
import type { ToolsOverview } from '@/types/tools';

/** The Tools page (#576). A first table of the overview; the full page comes with the frontend. */
export default function ToolsIndex({ tools }: ToolsOverview) {
    return (
        <AppLayout>
            <h1 className="text-xl font-semibold">Tools</h1>
            <table className="mt-4 text-sm">
                <tbody>
                    {tools.map((tool) => (
                        <tr key={tool.key}>
                            <td className="pr-4">{tool.label}</td>
                            <td className="pr-4">{tool.newest.version ?? tool.newest.unknown_why}</td>
                            <td>{tool.counts.behind + tool.counts.last_known_behind} behind</td>
                        </tr>
                    ))}
                </tbody>
            </table>
        </AppLayout>
    );
}
