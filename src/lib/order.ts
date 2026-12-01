/**
 * Move one group member from `from` to `to` (indices within the group) and
 * return the new full order. Group members refill the positions they held in
 * `all`, so items in other groups keep their places.
 */
export function moveWithinGroup(all: string[], group: string[], from: number, to: number): string[] {
  if (from === to || from < 0 || to < 0 || from >= group.length || to >= group.length) return all;
  const moved = [...group];
  const [item] = moved.splice(from, 1);
  moved.splice(to, 0, item);
  const members = new Set(group);
  let next = 0;
  return all.map((x) => (members.has(x) ? moved[next++] : x));
}

/** Sort by a saved order: listed names first, the rest after in their current order. */
export function sortByOrder<T>(list: T[], order: string[], key: (t: T) => string): T[] {
  const rank = new Map(order.map((name, i) => [name, i]));
  return [...list].sort((a, b) => (rank.get(key(a)) ?? rank.size) - (rank.get(key(b)) ?? rank.size));
}
