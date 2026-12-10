export function normalizeSettingSearchLabel(value?: string): string {
    let stripped = value ?? "";
    let previous: string;

    // Repeat until stable, the accepted fix for incomplete multi-character sanitization, even though one pass suffices for this pattern.
    do {
        previous = stripped;
        stripped = stripped.replace(/<[^>]*>/g, "");
    } while (stripped !== previous);

    return stripped.replace(/\s+/g, " ").trim();
}

export function normalizeSettingSearchKeywords(value?: string[] | string): string {
    if (Array.isArray(value)) {
        return value.join("|");
    }

    return (value ?? "").trim().replace(/\s*\|\s*/g, "|");
}
