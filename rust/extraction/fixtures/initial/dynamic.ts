export function dispatch(table: Record<string, () => void>, key: string) {
  table[key]();
}
