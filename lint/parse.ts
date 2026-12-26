export function takeValue(args: Iterator<string>, flag: string): string {
  const next = args.next();
  if (next.done === true) throw new Error(`${flag} needs a value`);
  return next.value;
}

export function capture(match: readonly (string | undefined)[], group: number): string {
  const value = match[group];
  if (value === undefined) throw new Error(`missing capture group ${String(group)}`);
  return value;
}
