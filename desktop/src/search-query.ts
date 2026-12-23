// The desktop search field accepts ordinary text, not SQLite's FTS grammar.
// Quote each whitespace-delimited term; punctuation within a term remains a
// phrase after tokenization. Keep the core/CLI's existing query API unchanged.
export function literalSearchQuery(input: string): string {
  const query = input
    .replaceAll("\0", " ")
    .trim()
    .split(/\s+/u)
    .filter(Boolean)
    .map((term) => `"${term.replaceAll('"', '""')}"`)
    .join(" AND ");
  // This is the core's UTF-8 byte limit, including the generated FTS syntax.
  if (new TextEncoder().encode(query).length > 256) {
    throw new Error("搜索内容过长，请缩短后重试。");
  }
  return query;
}
