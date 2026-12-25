/** One piece of a sentence: plain text, or a URL it names. */
export type Piece = { text: string } | { url: string };

/** A sentence as text and the https URLs in it. A period or comma right after a URL ends the sentence, not the URL. */
export function pieces(sentence: string): Piece[] {
    const found: Piece[] = [];
    let at = 0;
    for (const match of sentence.matchAll(/https:\/\/\S+?(?=[.,;:)]?(?:\s|$))/g)) {
        if (match.index > at) found.push({ text: sentence.slice(at, match.index) });
        found.push({ url: match[0] });
        at = match.index + match[0].length;
    }
    if (at < sentence.length) found.push({ text: sentence.slice(at) });

    return found;
}
