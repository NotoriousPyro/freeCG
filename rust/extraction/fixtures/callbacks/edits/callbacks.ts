export function onReady(): void {
  // top-level ready hook
}

export function useCallback(handler: () => void): void {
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
