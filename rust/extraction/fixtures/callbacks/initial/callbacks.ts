export function onReady(): void {
  // top-level ready hook
}

export function useCallback(onReady: () => void): void {
  const outer = (): void => {
    const inner = (): void => {
      onReady();
    };
    inner();
  };
  outer();
}

export function direct(): void {
  onReady();
}
